use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::anyhow;
use async_trait::async_trait;
use common::v1::types::{
    MessageDefaultMarkdown, MessageVerId, UserVerId,
    misc::Time,
    presence::{Presence, Status},
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
    task::JoinHandle,
};
use twilight_model::guild::UnavailableGuild;
use uuid::Uuid;

use super::*;
use crate::bridge_old::PortalEventEnvelope;
use crate::bridge_old::{
    LampreyInfo, Message as BridgeMessage, MessageId as BridgeMessageId, PORTAL_CHANNEL_CAPACITY,
    PortalDiscord, PortalLamprey, RealmMember, User as BridgeUser,
};
use crate::database::{Database, SqliteDatabase};

async fn test_discord() -> (Discord, BridgeHandle) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let options = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let db = Arc::new(SqliteDatabase::new(pool));
    test_discord_with_db(db).await
}

async fn test_discord_with_db(db: Arc<dyn Database>) -> (Discord, BridgeHandle) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db, cmd_tx);

    let (_gw_tx, rx) = mpsc::channel(16);
    let (updates_tx, updates_rx) = mpsc::unbounded_channel();
    let discord = Discord {
        bridge: bridge.clone(),
        disable_slash_command_permission_checks: false,
        rx,
        updates_rx,
        updates_tx,
        pending_updates: HashMap::new(),
        update_generation: 0,
        portal_tasks: JoinSet::new(),
        realm_tasks: JoinSet::new(),
        portal_aborts: HashMap::new(),
        realm_aborts: HashMap::new(),
        portal_handles: HashMap::new(),
        portal_lookup: HashMap::new(),
        portal_data: HashMap::new(),
        realm_handles: HashMap::new(),
        realm_lookup: HashMap::new(),
        realm_data: HashMap::new(),
        webhook_lookup: HashMap::new(),
        http: Arc::new(HttpClient::new("test-token".to_owned())),
        reqwest: reqwest::Client::new(),
        cache: Arc::new(
            InMemoryCache::builder()
                .resource_types(ResourceType::CHANNEL)
                .build(),
        ),
        pending_threads: HashMap::new(),
        thread_parents: HashMap::new(),
        channels_creating: Arc::new(Mutex::new(HashSet::new())),
    };
    (discord, bridge)
}

#[test]
fn webhook_avatar_is_a_sized_cdn_thumbnail() {
    let id = lamprey::MediaId::from(Uuid::now_v7());
    let base = "https://cdn.example.org/".parse().unwrap();
    let url = portal::avatar_url(&base, id).unwrap();
    assert_eq!(url.as_str(), format!("https://cdn.example.org/thumb/{id}?size=256"));
}

#[tokio::test]
async fn standalone_channel_links_receive_nickname_removals() {
    let (mut discord, bridge) = test_discord().await;
    let portal = make_portal(1);
    let guild_id = portal.discord.as_ref().unwrap().guild_id;
    let id = portal.id;
    let handle = bridge.create_portal_handle(id);
    let mut rx = handle.subscribe();
    discord.portal_handles.insert(id, handle);
    discord.portal_data.insert(id, portal);
    let puppet_id = lamprey::UserId::from(Uuid::now_v7());
    discord.route_nickname(Id::new(42), puppet_id, Some("wrong guild")).await;
    discord.route_nickname(guild_id, puppet_id, None).await;
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        &event.event,
        PortalEvent::DiscordNickname { puppet_id: id, nickname: None } if *id == puppet_id
    ));
}

fn make_portal(idx: u64) -> Portal {
    Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey::ChannelId::from(Uuid::now_v7()),
            room_id: lamprey::RoomId::from(Uuid::now_v7()),
            last_id: lamprey::MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id: Id::new(10_000),
            parent_id: None,
            channel_id: Id::new(50_000 + idx),
            webhook_url: format!("https://discord.com/api/webhooks/{}/tok", 60_000 + idx)
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_000 + idx)),
            last_id: MIN_MESSAGE_ID,
        }),
    }
}

fn dummy_channel(id: ChannelId, guild_id: GuildId) -> Channel {
    Channel {
        application_id: None,
        applied_tags: None,
        available_tags: None,
        bitrate: None,
        default_auto_archive_duration: None,
        default_forum_layout: None,
        default_reaction_emoji: None,
        default_sort_order: None,
        default_thread_rate_limit_per_user: None,
        flags: None,
        guild_id: Some(guild_id),
        icon: None,
        id,
        invitable: None,
        kind: ChannelType::GuildText,
        last_message_id: None,
        last_pin_timestamp: None,
        managed: None,
        member: None,
        member_count: None,
        message_count: None,
        name: Some("general".to_owned()),
        newly_created: None,
        nsfw: None,
        owner_id: None,
        parent_id: None,
        permission_overwrites: None,
        position: None,
        rate_limit_per_user: None,
        recipients: None,
        rtc_region: None,
        thread_metadata: None,
        topic: None,
        total_message_sent: None,
        user_limit: None,
        video_quality_mode: None,
    }
}

fn lamprey_message_event_with(
    channel_id: lamprey::ChannelId,
    room_id: lamprey::RoomId,
    msg_id: lamprey::MessageId,
    author_id: lamprey::UserId,
    message_type: common::v1::types::MessageType,
) -> PortalEvent {
    let now = Time::now_utc();
    PortalEvent::MessageCreate(MessageData::Lamprey {
        message: Box::new(lamprey::Message {
            id: msg_id,
            channel_id,
            room_id: Some(room_id),
            latest_version: common::v1::types::MessageVersion {
                version_id: MessageVerId::from(Uuid::from_u128(1)),
                author_id: Some(author_id),
                message_type,
                mentions: Default::default(),
                created_at: now,
                deleted_at: None,
            },
            pinned: None,
            reactions: Default::default(),
            deleted_at: None,
            removed_at: None,
            created_at: now,
            author_id,
            thread: None,
            flume: None,
            interaction: None,
            ephemeral: false,
        }),
        user: Box::new(lamprey::User {
            id: author_id,
            version_id: UserVerId::from(Uuid::from_u128(1)),
            parent_id: None,
            name: "alice".to_owned(),
            description: None,
            avatar: None,
            banner: None,
            color: None,
            bot: false,
            system: false,
            puppet: None,
            webhook: None,
            suspended: None,
            presence: Presence {
                status: Status::Online,
                activities: vec![],
            },
            registered_at: None,
            deleted_at: None,
            emails: None,
            preferences: None,
            has_mfa: None,
            remote: None,
        }),
        room_member: None,
        info: Box::new(LampreyInfo {
            cdn_url: "https://cdn.example.com".parse().unwrap(),
        }),
    })
}

fn lamprey_message_event(
    channel_id: lamprey::ChannelId,
    room_id: lamprey::RoomId,
    msg_id: lamprey::MessageId,
) -> PortalEvent {
    lamprey_message_event_with(
        channel_id,
        room_id,
        msg_id,
        lamprey::UserId::from(Uuid::from_u128(1)),
        common::v1::types::MessageType::MemberJoin,
    )
}

#[derive(Debug)]
struct DiscordTestDb {
    inner: Arc<SqliteDatabase>,
    fail_once_lookup: Option<(Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>)>,
    gate_lamprey_msg: Option<(lamprey::MessageId, Arc<Notify>, Arc<Notify>)>,
}

#[async_trait]
impl Database for DiscordTestDb {
    async fn realm_create(&self, realm: Realm) -> Result<()> {
        self.inner.realm_create(realm).await
    }
    async fn realm_update(&self, realm: Realm) -> Result<()> {
        self.inner.realm_update(realm).await
    }
    async fn realm_delete(&self, id: RealmId) -> Result<()> {
        self.inner.realm_delete(id).await
    }
    async fn realm_delete_with_portals(&self, id: RealmId) -> Result<Vec<PortalId>> {
        self.inner.realm_delete_with_portals(id).await
    }
    async fn realm_delete_by_guild(&self, discord_guild_id: discord::GuildId) -> Result<()> {
        self.inner.realm_delete_by_guild(discord_guild_id).await
    }
    async fn realm_list(&self) -> Result<Vec<Realm>> {
        self.inner.realm_list().await
    }
    async fn realm_member_upsert(&self, member: RealmMember) -> Result<()> {
        self.inner.realm_member_upsert(member).await
    }
    async fn realm_member_get(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<Option<RealmMember>> {
        self.inner.realm_member_get(realm_id, lamprey_id).await
    }
    async fn realm_member_delete(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<()> {
        self.inner.realm_member_delete(realm_id, lamprey_id).await
    }
    async fn portal_create(&self, portal: Portal) -> Result<()> {
        self.inner.portal_create(portal).await
    }
    async fn portal_update(&self, portal: Portal) -> Result<()> {
        self.inner.portal_update(portal).await
    }
    async fn portal_update_lamprey_last_id(
        &self,
        id: PortalId,
        last_id: lamprey::MessageId,
    ) -> Result<()> {
        self.inner.portal_update_lamprey_last_id(id, last_id).await
    }
    async fn portal_update_discord_last_id(
        &self,
        id: PortalId,
        last_id: discord::MessageId,
    ) -> Result<()> {
        self.inner.portal_update_discord_last_id(id, last_id).await
    }
    async fn portal_delete(&self, id: PortalId) -> Result<()> {
        self.inner.portal_delete(id).await
    }
    async fn portal_list(&self) -> Result<Vec<Portal>> {
        self.inner.portal_list().await
    }
    async fn portal_get_by_discord_channel(
        &self,
        discord_channel_id: String,
    ) -> Result<Option<Portal>> {
        if let Some((attempts, first_failed, retried)) = &self.fail_once_lookup {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                first_failed.notify_one();
                return Err(anyhow!("transient lookup failure before fetching"));
            }
            retried.notify_one();
        }
        self.inner
            .portal_get_by_discord_channel(discord_channel_id)
            .await
    }
    async fn portal_get_by_lamprey_channel(
        &self,
        lamprey_channel_id: String,
    ) -> Result<Option<Portal>> {
        self.inner
            .portal_get_by_lamprey_channel(lamprey_channel_id)
            .await
    }
    async fn message_create(&self, portal_id: PortalId, message: BridgeMessage) -> Result<()> {
        self.inner.message_create(portal_id, message).await
    }
    async fn message_update(&self, portal_id: PortalId, message: BridgeMessage) -> Result<()> {
        self.inner.message_update(portal_id, message).await
    }
    async fn message_get(&self, message_id: BridgeMessageId) -> Result<Option<BridgeMessage>> {
        self.inner.message_get(message_id).await
    }
    async fn message_delete_by_discord(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<()> {
        self.inner
            .message_delete_by_discord(portal_id, discord_message_id)
            .await
    }
    async fn message_delete_by_lamprey(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<()> {
        self.inner
            .message_delete_by_lamprey(portal_id, lamprey_message_id)
            .await
    }
    async fn message_get_by_lamprey_id(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<Option<BridgeMessage>> {
        if let Some((target_id, entered, release)) = &self.gate_lamprey_msg {
            if lamprey_message_id == *target_id {
                entered.notify_one();
                release.notified().await;
            }
        }
        self.inner
            .message_get_by_lamprey_id(portal_id, lamprey_message_id)
            .await
    }
    async fn message_get_by_discord_id(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<Option<BridgeMessage>> {
        self.inner
            .message_get_by_discord_id(portal_id, discord_message_id)
            .await
    }
    async fn puppet_create(&self, puppet: BridgeUser) -> Result<()> {
        self.inner.puppet_create(puppet).await
    }
    async fn puppet_get_by_lamprey_id(&self, lamprey_id: String) -> Result<Option<BridgeUser>> {
        self.inner.puppet_get_by_lamprey_id(lamprey_id).await
    }
    async fn puppet_get_by_discord_id(&self, discord_id: String) -> Result<Option<BridgeUser>> {
        self.inner.puppet_get_by_discord_id(discord_id).await
    }
    async fn puppet_delete(&self, lamprey_id: String) -> Result<()> {
        self.inner.puppet_delete(lamprey_id).await
    }
}

#[tokio::test]
async fn init_state_initializes_1000_portals_with_shared_handles() {
    let (mut discord, bridge) = test_discord().await;
    for i in 1..=1000u64 {
        bridge.db.portal_create(make_portal(i)).await.unwrap();
    }

    let init = bridge.load_initial_state().await.unwrap();
    discord.init_state(init);

    assert_eq!(discord.portal_data.len(), 1000);
    assert_eq!(discord.portal_handles.len(), 1000);
    assert_eq!(discord.portal_lookup.len(), 1000);
    for (id, handle) in &discord.portal_handles {
        assert!(handle.same_channel(&bridge.create_portal_handle(*id)));
    }
}

#[tokio::test]
async fn run_loop_handles_lagged_and_closed_bridge_events() {
    let (mut discord, bridge) = test_discord().await;
    let (tx, rx) = broadcast::channel(4);

    // overflow the small broadcast channel so the first recv returns Err(Lagged)
    for _ in 0..10 {
        let _ = tx.send(Arc::new(BridgeEvent::PortalDeleted(PortalId::new())));
    }

    let portal = make_portal(42);
    let portal_id = portal.id;
    let handle = bridge.create_portal_handle(portal_id);
    tx.send(Arc::new(BridgeEvent::PortalInit(portal, handle)))
        .unwrap();
    drop(tx);

    tokio::time::timeout(Duration::from_secs(2), discord.run_loop(rx))
        .await
        .expect("run_loop should recover from Lagged and exit cleanly on Closed");

    assert!(
        discord.portal_data.contains_key(&portal_id),
        "portal event after Lagged must still be processed"
    );
}

#[tokio::test]
async fn initial_guild_create_coalesces_when_parked_and_backfills_on_reconnect() {
    let (mut discord, bridge) = test_discord().await;
    let (addr, requests, server) = spawn_mock_discord_http("[]").await;
    discord.http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );
    let portal = make_portal(7);
    let portal_id = portal.id;
    let guild_id = portal.discord.as_ref().unwrap().guild_id;
    let channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal).await.unwrap();

    // saturate backfill permits so DiscordPortal stays parked before fetching
    let total_permits = bridge.backfill_semaphore.available_permits();
    let held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let init = bridge.load_initial_state().await.unwrap();
    discord.init_state(init);

    let handle = bridge.create_portal_handle(portal_id);
    let mut rx = handle.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let chan = dummy_channel(channel_id, guild_id);

    // first guild snapshot must trigger catch-up so startup gaps are closed
    discord
        .handle_guild_channels(guild_id, &[chan.clone()], &[])
        .await;
    let env = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        env.event,
        PortalEvent::Backfill(Platform::Discord)
    ));
    assert_eq!(handle.backfill_epoch(Platform::Discord), 2);

    // releasing permits coalesces the parked initial pass and first snapshot into one fetch
    drop(held);
    let done = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        done.event,
        PortalEvent::BackfillComplete(Platform::Discord, 2)
    ));
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // reconnect guild snapshot must emit another discord-targeted backfill event
    discord.handle_guild_channels(guild_id, &[chan], &[]).await;
    let env = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        env.event,
        PortalEvent::Backfill(Platform::Discord)
    ));
    let done = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        done.event,
        PortalEvent::BackfillComplete(Platform::Discord, 3)
    ));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn initial_guild_create_catches_up_messages_sent_after_early_startup_backfill() {
    let (mut discord, bridge) = test_discord().await;
    let portal = make_portal(9);
    let portal_id = portal.id;
    let guild_id = portal.discord.as_ref().unwrap().guild_id;
    let channel_id = portal.discord.as_ref().unwrap().channel_id;
    let gap_msg_id = Id::new(200);
    bridge.db.portal_create(portal).await.unwrap();

    let (addr, requests, server) = spawn_mock_discord_http_handler(move |idx, _req| match idx {
        // pass 1 (startup backfill before gateway connects): empty
        0 => (200, "[]".to_owned()),
        // pass 2 (first GUILD_CREATE catch-up): returns message sent during the startup gap
        1 => (
            200,
            format!("[{}]", discord_message_json(channel_id, gap_msg_id, "gap")),
        ),
        _ => (200, "[]".to_owned()),
    })
    .await;
    discord.http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let init = bridge.load_initial_state().await.unwrap();
    discord.init_state(init);

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();

    // startup backfill finishes before the first GUILD_CREATE arrives
    let first_done = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        first_done.event,
        PortalEvent::BackfillComplete(Platform::Discord, 1)
    ));
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // first GUILD_CREATE arrives after startup backfill finished
    let chan = dummy_channel(channel_id, guild_id);
    discord.handle_guild_channels(guild_id, &[chan], &[]).await;

    let mut saw_gap_message = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let env = peer_rx.recv().await.unwrap();
            match &env.event {
                PortalEvent::MessageCreate(MessageData::Discord { message })
                    if message.id == gap_msg_id =>
                {
                    saw_gap_message = true;
                }
                PortalEvent::BackfillComplete(Platform::Discord, 2) => break,
                _ => {}
            }
        }
    })
    .await
    .expect("first GUILD_CREATE must catch up messages sent after startup backfill");

    assert!(saw_gap_message);
    server.abort();
}

#[tokio::test]
async fn backfill_does_not_block_live_events_and_aborts_on_drop() {
    let (_discord, bridge) = test_discord().await;

    // saturate all backfill permits to simulate slow backfills on other channels
    let total_permits = bridge.backfill_semaphore.available_permits();
    let held_permits = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let portal = make_portal(99);
    let portal_id = portal.id;
    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        Arc::new(HttpClient::new("test-token".to_owned())),
        reqwest::Client::new(),
    ));

    // wait for DiscordPortal to subscribe
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("DiscordPortal should subscribe without blocking on backfill");

    // send a Backfill trigger plus >PORTAL_CHANNEL_CAPACITY live events while all permits are held
    let live_count = PORTAL_CHANNEL_CAPACITY + 50;
    let send_handle = handle.clone();
    let peer_drain = tokio::spawn(async move {
        for _ in 0..=live_count {
            peer_rx.recv().await.unwrap();
        }
    });

    send_handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Discord),
            None,
        )))
        .unwrap();

    for i in 1..=(live_count as u64) {
        let user = BridgeUser {
            source_platform: Platform::Lamprey,
            lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
            discord_id: Id::new(i),
            discord_avatar_url: None,
            discord_banner_url: None,
        };
        send_handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::Typing(user),
                None,
            )))
            .unwrap();
        if i % 32 == 0 {
            tokio::task::yield_now().await;
        }
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        peer_drain.await.unwrap();
        while !handle.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("live events must drain even while backfill is waiting for semaphore");

    // aborting the portal must abort its queued backfill task so permits aren't held
    task.abort();
    let _ = task.await;
    drop(held_permits);
    tokio::task::yield_now().await;
    assert_eq!(bridge.backfill_semaphore.available_permits(), total_permits);
}

#[tokio::test]
async fn live_lamprey_messages_do_not_advance_cursor_during_backfill() {
    let (_discord, bridge) = test_discord().await;

    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held_permits = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let l_initial = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_backfill = lamprey::MessageId::from(Uuid::from_u128(200));
    let l_live_early = lamprey::MessageId::from(Uuid::from_u128(500));
    let l_live_tail = lamprey::MessageId::from(Uuid::from_u128(600));
    let l_live_idle = lamprey::MessageId::from(Uuid::from_u128(700));
    let l_live_reconnect = lamprey::MessageId::from(Uuid::from_u128(800));

    let mut portal = make_portal(123);
    portal.lamprey.as_mut().unwrap().last_id = l_initial;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        Arc::new(HttpClient::new("test-token".to_owned())),
        reqwest::Client::new(),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    async fn drain_and_read_cursor(
        handle: &PortalHandle,
        peer_rx: &mut crate::bridge_old::PortalEventReceiver,
        db: &Arc<dyn Database>,
        discord_channel_id: ChannelId,
        expected: usize,
    ) -> lamprey::MessageId {
        // send a trailing no-op sentinel: DiscordPortal processes events sequentially,
        // so popping this sentinel proves preceding handle_event db writes completed
        let sentinel = BridgeUser {
            source_platform: Platform::Lamprey,
            lamprey_id: lamprey::UserId::from(Uuid::nil()),
            discord_id: Id::new(1),
            discord_avatar_url: None,
            discord_banner_url: None,
        };
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::Typing(sentinel),
                None,
            )))
            .unwrap();
        for _ in 0..=expected {
            peer_rx.recv().await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while !handle.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        db.portal_get_by_discord_channel(discord_channel_id.to_string())
            .await
            .unwrap()
            .unwrap()
            .lamprey
            .unwrap()
            .last_id
    }

    // live message arriving while lamprey startup backfill is still pending must
    // not jump the persisted lamprey cursor past offline backlog
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_live_early),
            None,
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_initial,
    );

    // contiguous backfill message advances persisted cursor only to itself
    handle
        .send(Arc::new(PortalEventEnvelope::backfill(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_backfill),
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_backfill,
    );

    // another live message arriving near the end of backfill stays deferred
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_live_tail),
            None,
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_backfill,
    );

    // completing lamprey epoch 1 flushes the deferred live cursor
    handle
        .send(Arc::new(PortalEventEnvelope::backfill(
            PortalEvent::BackfillComplete(Platform::Lamprey, 1),
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_live_tail,
    );

    // once idle, live messages advance the cursor directly
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_live_idle),
            None,
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_live_idle,
    );

    // reconnect backfill trigger suppresses live cursor updates again until complete
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Lamprey),
            None,
        )))
        .unwrap();
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_live_reconnect),
            None,
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 2).await,
        l_live_idle,
    );

    handle
        .send(Arc::new(PortalEventEnvelope::backfill(
            PortalEvent::BackfillComplete(Platform::Lamprey, 2),
        )))
        .unwrap();
    assert_eq!(
        drain_and_read_cursor(&handle, &mut peer_rx, &bridge.db, discord_channel_id, 1).await,
        l_live_reconnect,
    );

    task.abort();
}

#[tokio::test]
async fn transient_backfill_error_before_fetching_retries_after_delay() {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let inner = Arc::new(SqliteDatabase::new(pool));

    let attempts = Arc::new(AtomicUsize::new(0));
    let first_failed = Arc::new(Notify::new());
    let retried = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(DiscordTestDb {
        inner: inner.clone(),
        fail_once_lookup: Some((attempts.clone(), first_failed.clone(), retried.clone())),
        gate_lamprey_msg: None,
    });

    let (_discord, bridge) = test_discord_with_db(db).await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let portal = make_portal(321);
    let portal_id = portal.id;
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let _peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        Arc::new(HttpClient::new("test-token".to_owned())),
        reqwest::Client::new(),
        Duration::from_millis(25),
    ));

    // first attempt fails before wait_for_peer/fetching.store(true)
    tokio::time::timeout(Duration::from_secs(2), first_failed.notified())
        .await
        .expect("initial backfill attempt should run and fail");

    // a reconnect trigger during retry backoff must not spawn a duplicate task
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Discord),
            None,
        )))
        .unwrap();

    // retry timer fires after 25ms and runs the second attempt
    tokio::time::timeout(Duration::from_secs(2), retried.notified())
        .await
        .expect("backfill must retry after transient error before fetching");

    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    task.abort();
}

fn lamprey_markdown_message_event(
    channel_id: lamprey::ChannelId,
    room_id: lamprey::RoomId,
    msg_id: lamprey::MessageId,
    author_id: lamprey::UserId,
    content: &str,
) -> PortalEvent {
    lamprey_message_event_with(
        channel_id,
        room_id,
        msg_id,
        author_id,
        common::v1::types::MessageType::DefaultMarkdown(MessageDefaultMarkdown {
            content: Some(content.to_owned()),
            attachments: vec![],
            metadata: None,
            reply_id: None,
            embeds: vec![],
            components: Default::default(),
        }),
    )
}

fn discord_message_json(channel_id: ChannelId, msg_id: MessageId, content: &str) -> String {
    format!(
        r#"{{"id":"{}","channel_id":"{}","author":{{"id":"111","username":"alice","discriminator":"0"}},"content":"{}","timestamp":"2026-01-01T00:00:00.000000+00:00","tts":false,"mention_everyone":false,"mentions":[],"mention_roles":[],"attachments":[],"embeds":[],"pinned":false,"type":0}}"#,
        msg_id.get(),
        channel_id.get(),
        content,
    )
}

async fn spawn_mock_discord_http_handler(
    handler: impl Fn(usize, &str) -> (u16, String) + Send + Sync + 'static,
) -> (SocketAddr, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_bg = requests.clone();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let mut read_buf = Vec::new();
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                match socket.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        read_buf.extend_from_slice(&buf[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = read_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let end = pos + 4;
                                header_end = Some(end);
                                let headers = String::from_utf8_lossy(&read_buf[..end]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if read_buf.len() >= end + content_len {
                                break;
                            }
                        }
                    }
                }
            }
            let req_text = String::from_utf8_lossy(&read_buf).into_owned();
            let idx = requests_bg.fetch_add(1, Ordering::SeqCst);
            let (status, body) = handler(idx, &req_text);
            let reason = match status {
                200 => "OK",
                400 => "Bad Request",
                404 => "Not Found",
                503 => "Service Unavailable",
                _ => "Error",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (addr, requests, task)
}

async fn spawn_mock_discord_http(
    body: &'static str,
) -> (SocketAddr, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_bg = requests.clone();
    let task = tokio::spawn(async move {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let mut read_buf = Vec::new();
            loop {
                match socket.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        read_buf.extend_from_slice(&buf[..n]);
                        if read_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            requests_bg.fetch_add(1, Ordering::SeqCst);
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (addr, requests, task)
}

#[test]
fn http_attachment_retains_spoiler_status() {
    let spoiler = portal::http_attachment("secret.png".to_owned(), vec![1, 2, 3], 0, true);
    assert_eq!(spoiler.filename, "secret.png");
    assert_eq!(spoiler.is_spoiler, Some(true));

    let regular = portal::http_attachment("normal.png".to_owned(), vec![1, 2, 3], 1, false);
    assert_eq!(regular.filename, "normal.png");
    assert_eq!(regular.is_spoiler, None);
}

#[tokio::test]
async fn guild_create_unavailable_then_available_triggers_reconnect_backfill() {
    let (mut discord, bridge) = test_discord().await;
    let portal = make_portal(8);
    let portal_id = portal.id;
    let guild_id = portal.discord.as_ref().unwrap().guild_id;
    let channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal).await.unwrap();

    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let init = bridge.load_initial_state().await.unwrap();
    discord.init_state(init);

    let handle = bridge.create_portal_handle(portal_id);
    let mut rx = handle.subscribe();
    let chan = dummy_channel(channel_id, guild_id);

    // outage at initial connect records the guild as seen without emitting backfill
    discord
        .handle_discord_event(GatewayEvent::GuildCreate(Box::new(
            GuildCreate::Unavailable(UnavailableGuild {
                id: guild_id,
                unavailable: true,
            }),
        )))
        .await;
    assert_eq!(handle.len(), 0);

    // when the guild becomes available, it must backfill the outage window
    discord.handle_guild_channels(guild_id, &[chan], &[]).await;
    let env = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        env.event,
        PortalEvent::Backfill(Platform::Discord)
    ));
}

#[tokio::test]
async fn discord_portal_skips_discord_puppet_messages_and_advances_cursor() {
    let (_discord, bridge) = test_discord().await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let (addr, requests, server) = spawn_mock_discord_http("[]").await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let l_initial = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_backfill_puppet = lamprey::MessageId::from(Uuid::from_u128(200));
    let l_live_puppet = lamprey::MessageId::from(Uuid::from_u128(300));
    let puppet_author_id = lamprey::UserId::from(Uuid::from_u128(999));

    let mut portal = make_portal(401);
    portal.lamprey.as_mut().unwrap().last_id = l_initial;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();
    bridge
        .db
        .puppet_create(BridgeUser {
            source_platform: Platform::Discord,
            lamprey_id: puppet_author_id,
            discord_id: Id::new(777),
            discord_avatar_url: None,
            discord_banner_url: None,
        })
        .await
        .unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Lamprey, 1));
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // backfill and live messages from a discord-sourced puppet are not in the message table yet,
    // simulating concurrent backfill racing with db.message_create
    for (envelope, expected_id) in [
        (
            PortalEventEnvelope::backfill(lamprey_markdown_message_event(
                lamprey_channel_id,
                lamprey_room_id,
                l_backfill_puppet,
                puppet_author_id,
                "echoed from discord during backfill",
            )),
            l_backfill_puppet,
        ),
        (
            PortalEventEnvelope::live(
                lamprey_markdown_message_event(
                    lamprey_channel_id,
                    lamprey_room_id,
                    l_live_puppet,
                    puppet_author_id,
                    "echoed from discord live",
                ),
                None,
            ),
            l_live_puppet,
        ),
    ] {
        handle.send(Arc::new(envelope)).unwrap();
        peer_rx.recv().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let last_id = bridge
                    .db
                    .portal_get_by_discord_channel(discord_channel_id.to_string())
                    .await
                    .unwrap()
                    .unwrap()
                    .lamprey
                    .unwrap()
                    .last_id;
                if last_id == expected_id {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("lamprey cursor should advance past skipped discord puppet message");

        assert!(
            bridge
                .db
                .message_get_by_lamprey_id(portal_id, expected_id)
                .await
                .unwrap()
                .is_none()
        );
    }

    assert_eq!(requests.load(Ordering::SeqCst), 0);
    task.abort();
    server.abort();
}

#[tokio::test]
async fn discord_portal_lag_past_backfill_trigger_recovers_and_completes() {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let inner = Arc::new(SqliteDatabase::new(pool));

    let blocked_msg_id = lamprey::MessageId::from(Uuid::from_u128(555));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(DiscordTestDb {
        inner: inner.clone(),
        fail_once_lookup: None,
        gate_lamprey_msg: Some((blocked_msg_id, entered.clone(), release.clone())),
    });

    let (_discord, bridge) = test_discord_with_db(db).await;
    let (addr, requests, server) = spawn_mock_discord_http("[]").await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let portal = make_portal(402);
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
    ));

    // wait for startup backfill epoch 1 to finish and runner to become idle
    let env = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        env.event,
        PortalEvent::BackfillComplete(Platform::Discord, 1)
    ));
    assert!(handle.complete_backfill(Platform::Discord, 1));
    assert!(!handle.is_backfill_active(Platform::Discord));
    assert!(!handle.has_unproduced_backfill(Platform::Discord));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !handle.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    // suspend DiscordPortal inside handle_event so its receiver lags across Backfill(Discord)
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, blocked_msg_id),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("DiscordPortal should enter handle_event and block on db lookup");

    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Discord),
            None,
        )))
        .unwrap();
    assert!(handle.has_unproduced_backfill(Platform::Discord));
    assert!(handle.is_backfill_active(Platform::Discord));
    peer_rx.recv().await.unwrap();

    let flood_count = PORTAL_CHANNEL_CAPACITY + 10;
    for i in 1..=(flood_count as u64) {
        let user = BridgeUser {
            source_platform: Platform::Lamprey,
            lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
            discord_id: Id::new(i),
            discord_avatar_url: None,
            discord_banner_url: None,
        };
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::Typing(user),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    // release handle_event; DiscordPortal lags, detects unproduced epoch 2, and runs backfill
    release.notify_one();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let env = peer_rx.recv().await.unwrap();
            if matches!(
                env.event,
                PortalEvent::BackfillComplete(Platform::Discord, 2)
            ) {
                break;
            }
        }
    })
    .await
    .expect("lagged reconnect Backfill(Discord) must still run and emit BackfillComplete(2)");

    assert!(handle.complete_backfill(Platform::Discord, 2));
    assert!(!handle.is_backfill_active(Platform::Discord));
    assert!(!handle.has_unproduced_backfill(Platform::Discord));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    task.abort();
    server.abort();
}

#[tokio::test]
async fn discord_portal_lag_evicting_backfill_payload_holds_cursor_and_requests_recovery() {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let inner = Arc::new(SqliteDatabase::new(pool));

    let l_100 = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_101 = lamprey::MessageId::from(Uuid::from_u128(101));
    let l_102 = lamprey::MessageId::from(Uuid::from_u128(102));
    let l_103 = lamprey::MessageId::from(Uuid::from_u128(103));
    let l_200 = lamprey::MessageId::from(Uuid::from_u128(200));

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(DiscordTestDb {
        inner: inner.clone(),
        fail_once_lookup: None,
        gate_lamprey_msg: Some((l_100, entered.clone(), release.clone())),
    });

    let (_discord, bridge) = test_discord_with_db(db).await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let mut portal = make_portal(403);
    portal.lamprey.as_mut().unwrap().last_id = l_100;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        Arc::new(HttpClient::new("test-token".to_owned())),
        reqwest::Client::new(),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // pause DiscordPortal inside handle_event on message 100
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_100),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();

    // Lamprey producer finishes epoch 1 into the broadcast ring while DiscordPortal is paused
    for msg_id in [l_101, l_102, l_103] {
        handle
            .send(Arc::new(PortalEventEnvelope::backfill(
                lamprey_message_event(lamprey_channel_id, lamprey_room_id, msg_id),
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle.mark_backfill_produced(Platform::Lamprey, 1);
    handle
        .send(Arc::new(PortalEventEnvelope::backfill(
            PortalEvent::BackfillComplete(Platform::Lamprey, 1),
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    // burst of live events evicts backfill(101) while 102, 103, BackfillComplete(1), and live(200) survive
    let filler = PORTAL_CHANNEL_CAPACITY - 4;
    for i in 1..=(filler as u64) {
        let user = BridgeUser {
            source_platform: Platform::Lamprey,
            lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
            discord_id: Id::new(i),
            discord_avatar_url: None,
            discord_banner_url: None,
        };
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::Typing(user),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_message_event(lamprey_channel_id, lamprey_room_id, l_200),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    // unblock DiscordPortal; it must lag past 101 without advancing cursor to 102/103/200
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !handle.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // wait for trailing live(200) to finish handle_event
    let sentinel = BridgeUser {
        source_platform: Platform::Lamprey,
        lamprey_id: lamprey::UserId::from(Uuid::nil()),
        discord_id: Id::new(9_999),
        discord_avatar_url: None,
        discord_banner_url: None,
    };
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Typing(sentinel),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !handle.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let cursor_after_lag = inner
        .portal_get_by_discord_channel(discord_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .lamprey
        .unwrap()
        .last_id;
    assert_eq!(
        cursor_after_lag, l_100,
        "cursor must stay at last consumed id (100) after evicting backfill payload 101"
    );
    assert!(
        handle.has_unproduced_backfill(Platform::Lamprey),
        "consumer lag must request a fresh recovery backfill epoch from Lamprey"
    );
    assert!(handle.is_backfill_active(Platform::Lamprey));
    tokio::time::timeout(
        Duration::from_secs(2),
        handle.wait_for_backfill_request(Platform::Lamprey),
    )
    .await
    .expect("consumer lag must wake waiting Lamprey backfill producer");

    // recovery epoch 2 re-delivers 101..=103 and 200 from the consumed cursor (100)
    for msg_id in [l_101, l_102, l_103, l_200] {
        handle
            .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
                lamprey_message_event(lamprey_channel_id, lamprey_room_id, msg_id),
                2,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle.mark_backfill_produced(Platform::Lamprey, 2);
    handle
        .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
            PortalEvent::BackfillComplete(Platform::Lamprey, 2),
            2,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = inner
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if last_id == l_200 && !handle.is_backfill_active(Platform::Lamprey) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("recovery epoch 2 must advance cursor to 200 and complete backfill");
    task.abort();
}

#[tokio::test]
async fn discord_portal_producer_restarts_from_consumed_cursor_after_consumer_lag() {
    let (_discord, bridge) = test_discord().await;

    let d_100 = Id::new(100);
    let d_101 = Id::new(101);
    let d_102 = Id::new(102);
    let d_103 = Id::new(103);

    let mut portal = make_portal(404);
    portal.discord.as_mut().unwrap().last_id = d_100;
    let portal_id = portal.id;
    let channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();

    let seen_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_requests_bg = seen_requests.clone();
    let (addr, _requests, server) = spawn_mock_discord_http_handler(move |_idx, req| {
        seen_requests_bg.lock().unwrap().push(req.to_owned());
        if req.contains("after=100") {
            // Discord API returns newest-first; portal reverses to oldest-first
            let body = format!(
                "[{},{},{}]",
                discord_message_json(channel_id, d_103, "m103"),
                discord_message_json(channel_id, d_102, "m102"),
                discord_message_json(channel_id, d_101, "m101"),
            );
            (200, body)
        } else {
            (200, "[]".to_owned())
        }
    })
    .await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
    ));

    // wait until DiscordPortal finishes producing epoch 1 (101, 102, 103, BackfillComplete(1))
    // while peer_rx has not consumed any of them yet (DB cursor stays at 100)
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.has_unproduced_backfill(Platform::Discord) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // wait for BackfillComplete(1) to enter the ring (total 4 events queued for peer_rx)
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.len() < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // burst of live events evicts backfill(101) from peer_rx's 256-slot broadcast ring
    let filler = PORTAL_CHANNEL_CAPACITY - 3;
    for i in 1..=(filler as u64) {
        let user = BridgeUser {
            source_platform: Platform::Lamprey,
            lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
            discord_id: Id::new(i),
            discord_avatar_url: None,
            discord_banner_url: None,
        };
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::Typing(user),
                None,
            )))
            .unwrap();
    }

    // consumer lags past backfill(101) and invalidates epoch 1 to request recovery
    let lag = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap();
    assert!(matches!(lag, Err(RecvError::Lagged(1))));
    let recovery_epoch = handle.invalidate_backfill_on_lag(Platform::Discord);
    assert_eq!(recovery_epoch, 2);

    // DiscordPortal must wake and re-fetch from DB's consumed cursor (100), emitting 101..=103 in epoch 2
    let mut epoch2_ids = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match peer_rx.recv().await {
                Ok(env) => match &env.event {
                    PortalEvent::MessageCreate(MessageData::Discord { message })
                        if env.backfill_epoch() == Some(2) =>
                    {
                        epoch2_ids.push(message.id);
                    }
                    PortalEvent::BackfillComplete(Platform::Discord, 2) => break,
                    _ => {}
                },
                Err(RecvError::Lagged(_)) => panic!("must not lag again during recovery"),
                Err(RecvError::Closed) => panic!("channel closed"),
            }
        }
    })
    .await
    .expect("producer must restart from consumed cursor and emit epoch 2 payloads");

    assert_eq!(epoch2_ids, vec![d_101, d_102, d_103]);
    let reqs = seen_requests.lock().unwrap();
    let after_100_count = reqs.iter().filter(|r| r.contains("after=100")).count();
    assert_eq!(
        after_100_count, 2,
        "both initial and lag-recovery passes must query after=100, got: {reqs:?}"
    );
    task.abort();
    server.abort();
}

#[tokio::test]
async fn discord_portal_holds_cursor_behind_transient_delivery_failure_until_retry_succeeds() {
    let (_discord, bridge) = test_discord().await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let l_100 = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_101 = lamprey::MessageId::from(Uuid::from_u128(101));
    let l_102 = lamprey::MessageId::from(Uuid::from_u128(102));
    let author_id = lamprey::UserId::from(Uuid::from_u128(42));

    let mut portal = make_portal(501);
    portal.lamprey.as_mut().unwrap().last_id = l_100;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();

    let m101_attempts = Arc::new(AtomicUsize::new(0));
    let m101_attempts_bg = m101_attempts.clone();
    let (addr, _requests, server) = spawn_mock_discord_http_handler(move |_idx, req| {
        if req.contains("msg-101") {
            let attempt = m101_attempts_bg.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return (503, r#"{"message":"temporarily unavailable"}"#.to_owned());
            }
            return (
                200,
                discord_message_json(discord_channel_id, Id::new(9_101), "msg-101"),
            );
        }
        (
            200,
            discord_message_json(discord_channel_id, Id::new(9_102), "msg-102"),
        )
    })
    .await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Lamprey, 1));
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
        Duration::from_millis(80),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // send 101 (transient 503) followed by 102 (succeeds immediately)
    for (msg_id, body) in [(l_101, "msg-101"), (l_102, "msg-102")] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                lamprey_markdown_message_event(
                    lamprey_channel_id,
                    lamprey_room_id,
                    msg_id,
                    author_id,
                    body,
                ),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    // wait until 102 is bridged in DB (before 101's retry timer fires)
    tokio::time::timeout(Duration::from_secs(2), async {
        while bridge
            .db
            .message_get_by_lamprey_id(portal_id, l_102)
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // cursor MUST remain at 100 while 101 is still un-forwarded
    let cursor_while_failed = bridge
        .db
        .portal_get_by_discord_channel(discord_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .lamprey
        .unwrap()
        .last_id;
    assert_eq!(
        cursor_while_failed, l_100,
        "cursor must not advance to 102 while 101 failed transiently"
    );

    // after retry delay, 101 must be retried, stored in DB, and cursor must advance to 102
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m101 = bridge
                .db
                .message_get_by_lamprey_id(portal_id, l_101)
                .await
                .unwrap();
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if m101.is_some() && last_id == l_102 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("transiently failed message 101 must retry and flush cursor to 102");

    assert_eq!(m101_attempts.load(Ordering::SeqCst), 2);
    task.abort();
    server.abort();
}

#[tokio::test]
async fn discord_portal_skips_permanent_delivery_rejection_and_advances_cursor() {
    let (_discord, bridge) = test_discord().await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let l_100 = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_101 = lamprey::MessageId::from(Uuid::from_u128(101));
    let l_102 = lamprey::MessageId::from(Uuid::from_u128(102));
    let l_103 = lamprey::MessageId::from(Uuid::from_u128(103));
    let author_id = lamprey::UserId::from(Uuid::from_u128(42));

    let mut portal = make_portal(502);
    portal.lamprey.as_mut().unwrap().last_id = l_100;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();

    let m101_attempts = Arc::new(AtomicUsize::new(0));
    let m101_attempts_bg = m101_attempts.clone();
    let (addr, _requests, server) = spawn_mock_discord_http_handler(move |_idx, req| {
        if req.contains("bad-400") {
            m101_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (
                400,
                r#"{"code":50035,"message":"Invalid Form Body"}"#.to_owned(),
            );
        }
        (
            200,
            discord_message_json(discord_channel_id, Id::new(9_103), "ok-103"),
        )
    })
    .await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Lamprey, 1));
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
        Duration::from_millis(20),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 101 fails with HTTP 400; 102 fails client-side Discord validation (>2000 chars); 103 succeeds
    let oversized = "x".repeat(2500);
    for (msg_id, body) in [
        (l_101, "bad-400"),
        (l_102, oversized.as_str()),
        (l_103, "ok-103"),
    ] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                lamprey_markdown_message_event(
                    lamprey_channel_id,
                    lamprey_room_id,
                    msg_id,
                    author_id,
                    body,
                ),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if last_id == l_103 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("permanent rejections must be skipped so cursor advances to 103");

    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        m101_attempts.load(Ordering::SeqCst),
        1,
        "permanently rejected message must not be retried"
    );
    assert!(
        bridge
            .db
            .message_get_by_lamprey_id(portal_id, l_101)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        bridge
            .db
            .message_get_by_lamprey_id(portal_id, l_102)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        bridge
            .db
            .message_get_by_lamprey_id(portal_id, l_103)
            .await
            .unwrap()
            .is_some()
    );
    task.abort();
    server.abort();
}

fn lamprey_reply_markdown_event(
    channel_id: lamprey::ChannelId,
    room_id: lamprey::RoomId,
    msg_id: lamprey::MessageId,
    author_id: lamprey::UserId,
    content: &str,
    reply_id: Option<lamprey::MessageId>,
) -> PortalEvent {
    lamprey_message_event_with(
        channel_id,
        room_id,
        msg_id,
        author_id,
        common::v1::types::MessageType::DefaultMarkdown(MessageDefaultMarkdown {
            content: Some(content.to_owned()),
            attachments: vec![],
            metadata: None,
            reply_id,
            embeds: vec![],
            components: Default::default(),
        }),
    )
}

#[tokio::test]
async fn discord_portal_degrades_missing_reply_target_and_skips_deleted_thread_404() {
    let (_discord, bridge) = test_discord().await;
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let l_50 = lamprey::MessageId::from(Uuid::from_u128(50));
    let l_60 = lamprey::MessageId::from(Uuid::from_u128(60));
    let l_100 = lamprey::MessageId::from(Uuid::from_u128(100));
    let l_101 = lamprey::MessageId::from(Uuid::from_u128(101));
    let l_102 = lamprey::MessageId::from(Uuid::from_u128(102));
    let l_103 = lamprey::MessageId::from(Uuid::from_u128(103));
    let l_104 = lamprey::MessageId::from(Uuid::from_u128(104));
    let l_105 = lamprey::MessageId::from(Uuid::from_u128(105));
    let l_106 = lamprey::MessageId::from(Uuid::from_u128(106));
    let author_id = lamprey::UserId::from(Uuid::from_u128(42));
    let d_50 = Id::new(50);
    let d_60 = Id::new(60);

    let mut portal = make_portal(503);
    portal.lamprey.as_mut().unwrap().last_id = l_100;
    let portal_id = portal.id;
    let lamprey_channel_id = portal.lamprey.as_ref().unwrap().channel_id;
    let lamprey_room_id = portal.lamprey.as_ref().unwrap().room_id;
    let discord_channel_id = portal.discord.as_ref().unwrap().channel_id;
    bridge.db.portal_create(portal.clone()).await.unwrap();
    for (l_id, d_id) in [(l_50, d_50), (l_60, d_60)] {
        bridge
            .db
            .message_create(
                portal_id,
                BridgeMessage {
                    id: BridgeMessageId::new(),
                    portal_id,
                    source_platform: Platform::Lamprey,
                    lamprey_message_id: Some(l_id),
                    discord_message_id: Some(d_id),
                    attachments: vec![],
                },
            )
            .await
            .unwrap();
    }

    let thread_404_attempts = Arc::new(AtomicUsize::new(0));
    let thread_404_attempts_bg = thread_404_attempts.clone();
    let top_404_attempts = Arc::new(AtomicUsize::new(0));
    let top_404_attempts_bg = top_404_attempts.clone();
    let parent_fallback_embeds = Arc::new(Mutex::new(Vec::<String>::new()));
    let parent_fallback_embeds_bg = parent_fallback_embeds.clone();

    let (addr, _requests, server) = spawn_mock_discord_http_handler(move |_idx, req| {
        let first_line = req.lines().next().unwrap_or_default();
        // deleted reply target in parent channel -> 404
        if first_line.starts_with("GET ") && first_line.contains("/messages/50") {
            return (
                404,
                r#"{"code":10008,"message":"Unknown Message"}"#.to_owned(),
            );
        }
        // thread starter message lives in parent channel, not thread channel 60
        if first_line.starts_with("GET ") && first_line.contains("/channels/60/messages/60") {
            return (
                404,
                r#"{"code":10008,"message":"Unknown Message"}"#.to_owned(),
            );
        }
        if first_line.starts_with("GET ")
            && first_line.contains(&format!(
                "/channels/{}/messages/60",
                discord_channel_id.get()
            ))
        {
            return (
                200,
                discord_message_json(discord_channel_id, d_60, "starter message"),
            );
        }
        if req.contains("thread-reply-102") {
            parent_fallback_embeds_bg
                .lock()
                .unwrap()
                .push(req.to_owned());
            return (
                200,
                discord_message_json(Id::new(60), Id::new(9_102), "thread-reply-102"),
            );
        }
        if req.contains("deleted-thread-103") {
            thread_404_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (
                404,
                r#"{"code":10003,"message":"Unknown Channel"}"#.to_owned(),
            );
        }
        if req.contains("top-level-404-105") {
            let attempt = top_404_attempts_bg.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return (
                    404,
                    r#"{"code":10015,"message":"Unknown Webhook"}"#.to_owned(),
                );
            }
            return (
                200,
                discord_message_json(discord_channel_id, Id::new(9_105), "top-level-404-105"),
            );
        }
        (
            200,
            discord_message_json(discord_channel_id, Id::new(9_999), "ok"),
        )
    })
    .await;
    let http = Arc::new(
        HttpClient::builder()
            .token("test-token".to_owned())
            .proxy(addr.to_string(), true)
            .ratelimiter(None)
            .build(),
    );

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Lamprey, 1));
    let mut peer_rx = handle.subscribe();
    let task = tokio::spawn(DiscordPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        http,
        reqwest::Client::new(),
        Duration::from_millis(60),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 1: reply to deleted discord message (404) must still deliver 101 and advance cursor
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_reply_markdown_event(
                lamprey_channel_id,
                lamprey_room_id,
                l_101,
                author_id,
                "reply-to-deleted-101",
                Some(l_50),
            ),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m101 = bridge
                .db
                .message_get_by_lamprey_id(portal_id, l_101)
                .await
                .unwrap();
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if m101.is_some() && last_id == l_101 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reply to deleted discord message must degrade gracefully and deliver 101");

    // 2: reply inside thread to starter message falls back to parent channel lookup
    let lamprey_thread = ThreadId::Lamprey(lamprey::ChannelId::from(l_60.into_inner()));
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_reply_markdown_event(
                lamprey_channel_id,
                lamprey_room_id,
                l_102,
                author_id,
                "thread-reply-102",
                Some(l_60),
            ),
            Some(lamprey_thread),
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if last_id == l_102 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("thread reply to starter message must deliver via parent fallback");
    {
        let payloads = parent_fallback_embeds.lock().unwrap();
        assert_eq!(payloads.len(), 1);
        assert!(
            payloads[0].contains("starter message")
                && payloads[0].contains(&format!("/{}/60", discord_channel_id.get())),
            "reply embed must quote parent starter message, got: {}",
            payloads[0]
        );
    }

    // 3: deleted thread 404 (envelope.thread.is_some()) must skip without wedging parent cursor
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_markdown_message_event(
                lamprey_channel_id,
                lamprey_room_id,
                l_103,
                author_id,
                "deleted-thread-103",
            ),
            Some(lamprey_thread),
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            lamprey_markdown_message_event(
                lamprey_channel_id,
                lamprey_room_id,
                l_104,
                author_id,
                "ok-104",
            ),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if last_id == l_104 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("deleted-thread 404 must be skipped so parent cursor advances to 104");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(thread_404_attempts.load(Ordering::SeqCst), 1);

    // 4: top-level portal 404 (envelope.thread.is_none()) must STILL hold cursor and retry
    for (msg_id, body) in [(l_105, "top-level-404-105"), (l_106, "ok-106")] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                lamprey_markdown_message_event(
                    lamprey_channel_id,
                    lamprey_room_id,
                    msg_id,
                    author_id,
                    body,
                ),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while bridge
            .db
            .message_get_by_lamprey_id(portal_id, l_106)
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let cursor_during_top_404 = bridge
        .db
        .portal_get_by_discord_channel(discord_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .lamprey
        .unwrap()
        .last_id;
    assert_eq!(
        cursor_during_top_404, l_104,
        "top-level portal 404 must hold cursor behind 105"
    );

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m105 = bridge
                .db
                .message_get_by_lamprey_id(portal_id, l_105)
                .await
                .unwrap();
            let last_id = bridge
                .db
                .portal_get_by_discord_channel(discord_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .lamprey
                .unwrap()
                .last_id;
            if m105.is_some() && last_id == l_106 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("top-level 404 must retry and flush cursor to 106");
    assert_eq!(top_404_attempts.load(Ordering::SeqCst), 2);

    task.abort();
    server.abort();
}
