use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use anyhow::anyhow;
use async_trait::async_trait;
use common::v1::types::{ChannelSeq, ChannelVerId, preferences::PreferencesGlobal};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{Notify, mpsc},
    task::JoinHandle,
};
use twilight_model::{
    id::Id,
    user::User as DiscordUser,
    util::{ImageHash, Timestamp},
};
use url::Url;
use uuid::Uuid;

use super::*;
use crate::bridge_old::PortalEventEnvelope;
use crate::bridge_old::{
    Message as BridgeMessage, MessageData, MessageId as BridgeMessageId, PORTAL_CHANNEL_CAPACITY,
    PortalDiscord, PortalLamprey, RealmMember, User as BridgeUser,
};
use crate::database::{Database, SqliteDatabase};

#[derive(Debug)]
struct LampreyTestDb {
    inner: Arc<SqliteDatabase>,
    fail_once_lookup: Option<(Arc<AtomicUsize>, Arc<Notify>, Arc<Notify>)>,
    gate_discord_msg: Option<(discord::MessageId, Arc<Notify>, Arc<Notify>)>,
}

#[async_trait]
impl Database for LampreyTestDb {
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
        self.inner
            .portal_get_by_discord_channel(discord_channel_id)
            .await
    }
    async fn portal_get_by_lamprey_channel(
        &self,
        lamprey_channel_id: String,
    ) -> Result<Option<Portal>> {
        if let Some((attempts, first_failed, retried)) = &self.fail_once_lookup {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                first_failed.notify_one();
                return Err(anyhow!("transient lamprey lookup failure before fetching"));
            }
            retried.notify_one();
        }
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
        self.inner
            .message_get_by_lamprey_id(portal_id, lamprey_message_id)
            .await
    }
    async fn message_get_by_discord_id(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<Option<BridgeMessage>> {
        if let Some((target_id, entered, release)) = &self.gate_discord_msg {
            if discord_message_id == *target_id {
                entered.notify_one();
                release.notified().await;
                // pretend already bridged so handle_event exits without calling lamprey http
                return Ok(Some(BridgeMessage {
                    id: BridgeMessageId::new(),
                    portal_id,
                    source_platform: Platform::Discord,
                    lamprey_message_id: Some(MessageId::from(Uuid::now_v7())),
                    discord_message_id: Some(discord_message_id),
                    attachments: vec![],
                }));
            }
        }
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
async fn lamprey_transient_backfill_error_before_fetching_retries_after_delay() {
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
    let inner = Arc::new(SqliteDatabase::new(pool));

    let attempts = Arc::new(AtomicUsize::new(0));
    let first_failed = Arc::new(Notify::new());
    let retried = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(LampreyTestDb {
        inner: inner.clone(),
        fail_once_lookup: Some((attempts.clone(), first_failed.clone(), retried.clone())),
        gate_discord_msg: None,
    });

    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db, cmd_tx);
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: RoomId::from(Uuid::now_v7()),
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id: Id::new(10_000),
            parent_id: None,
            channel_id: Id::new(50_001),
            webhook_url: "https://discord.com/api/webhooks/60001/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_001)),
            last_id: discord::MIN_MESSAGE_ID,
        }),
    };
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal.id);
    let _peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url("http://127.0.0.1:1".parse().unwrap())
        .cdn_url("http://127.0.0.1:1".parse().unwrap())
        .build_unauthenticated()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn_with_retry_delay(
        portal.id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
        Duration::from_millis(25),
    ));

    tokio::time::timeout(Duration::from_secs(2), first_failed.notified())
        .await
        .expect("initial lamprey backfill attempt should run and fail");

    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Lamprey),
            None,
        )))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), retried.notified())
        .await
        .expect("lamprey backfill must retry after transient error before fetching");

    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    task.abort();
}

#[allow(deprecated)]
fn discord_message_event(
    channel_id: discord::ChannelId,
    guild_id: discord::GuildId,
    msg_id: discord::MessageId,
    webhook_id: Option<discord::WebhookId>,
) -> PortalEvent {
    PortalEvent::MessageCreate(MessageData::Discord {
        message: Box::new(discord::Message {
            activity: None,
            application: None,
            application_id: None,
            attachments: vec![],
            author: DiscordUser {
                accent_color: None,
                avatar: None,
                avatar_decoration: None,
                avatar_decoration_data: None,
                banner: None,
                bot: webhook_id.is_some(),
                discriminator: 0,
                email: None,
                flags: None,
                global_name: None,
                id: Id::new(888),
                locale: None,
                mfa_enabled: None,
                name: "lamprey-webhook".to_owned(),
                premium_type: None,
                primary_guild: None,
                public_flags: None,
                system: None,
                verified: None,
            },
            call: None,
            channel_id,
            components: vec![],
            content: "echoed from lamprey".to_owned(),
            edited_timestamp: None,
            embeds: vec![],
            flags: None,
            guild_id: Some(guild_id),
            id: msg_id,
            interaction: None,
            interaction_metadata: None,
            kind: discord::MessageType::Regular,
            member: None,
            mention_channels: vec![],
            mention_everyone: false,
            mention_roles: vec![],
            mentions: vec![],
            message_snapshots: vec![],
            pinned: false,
            poll: None,
            reactions: vec![],
            reference: None,
            referenced_message: None,
            role_subscription_data: None,
            sticker_items: vec![],
            timestamp: Timestamp::from_secs(1_700_000_000).unwrap(),
            thread: None,
            tts: false,
            webhook_id,
        }),
    })
}

async fn spawn_mock_lamprey_http(
    body: &'static str,
) -> (
    std::net::SocketAddr,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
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

#[tokio::test]
async fn lamprey_portal_skips_own_webhook_messages_and_advances_cursor() {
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
    let db: Arc<dyn Database> = Arc::new(SqliteDatabase::new(pool));

    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db.clone(), cmd_tx);
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let (addr, requests, server) =
        spawn_mock_lamprey_http(r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#).await;
    let base_url: url::Url = format!("http://{addr}").parse().unwrap();

    // verify both stored webhook_id and webhook_url fallback when webhook_id is None
    for (idx, stored_webhook_id) in [(1u64, Some(Id::new(60_001))), (2u64, None)] {
        let webhook_id = Id::new(60_000 + idx);
        let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
        let discord_channel_id = Id::new(50_100 + idx);
        let guild_id = Id::new(10_000);
        let portal = Portal {
            id: PortalId::new(),
            realm_id: None,
            lamprey: Some(PortalLamprey {
                channel_id: lamprey_channel_id,
                room_id: RoomId::from(Uuid::now_v7()),
                last_id: MessageId::from(Uuid::nil()),
            }),
            discord: Some(PortalDiscord {
                guild_id,
                parent_id: None,
                channel_id: discord_channel_id,
                webhook_url: format!("https://discord.com/api/webhooks/{}/tok", webhook_id.get())
                    .parse()
                    .unwrap(),
                webhook_id: stored_webhook_id,
                last_id: discord::MIN_MESSAGE_ID,
            }),
        };
        let portal_id = portal.id;
        db.portal_create(portal.clone()).await.unwrap();

        let handle = bridge.create_portal_handle(portal_id);
        assert!(handle.complete_backfill(Platform::Discord, 1));
        let mut peer_rx = handle.subscribe();
        let http = sdk::http::Http::builder()
            .api_url(base_url.clone())
            .cdn_url(base_url.clone())
            .build_unauthenticated()
            .unwrap();
        let task = tokio::spawn(LampreyPortal::spawn(
            portal_id,
            portal,
            handle.clone(),
            http,
            lamprey_channel_id,
        ));

        tokio::time::timeout(Duration::from_secs(2), async {
            while handle.receiver_count() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let d_backfill_webhook = Id::new(9_000 + idx * 10);
        let d_live_webhook = Id::new(9_001 + idx * 10);
        for (envelope, expected_id) in [
            (
                PortalEventEnvelope::backfill(discord_message_event(
                    discord_channel_id,
                    guild_id,
                    d_backfill_webhook,
                    Some(webhook_id),
                )),
                d_backfill_webhook,
            ),
            (
                PortalEventEnvelope::live(
                    discord_message_event(
                        discord_channel_id,
                        guild_id,
                        d_live_webhook,
                        Some(webhook_id),
                    ),
                    None,
                ),
                d_live_webhook,
            ),
        ] {
            handle.send(Arc::new(envelope)).unwrap();
            peer_rx.recv().await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let last_id = db
                        .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                        .await
                        .unwrap()
                        .unwrap()
                        .discord
                        .unwrap()
                        .last_id;
                    if last_id == expected_id {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("discord cursor should advance past skipped own-webhook message");

            assert!(
                db.message_get_by_discord_id(portal_id, expected_id)
                    .await
                    .unwrap()
                    .is_none()
            );
        }

        task.abort();
    }

    assert_eq!(requests.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test]
async fn lamprey_portal_lag_past_backfill_trigger_recovers_and_completes() {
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
    let inner = Arc::new(SqliteDatabase::new(pool));

    let blocked_msg_id = Id::new(55_555);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(LampreyTestDb {
        inner: inner.clone(),
        fail_once_lookup: None,
        gate_discord_msg: Some((blocked_msg_id, entered.clone(), release.clone())),
    });

    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db, cmd_tx);
    let (addr, requests, server) =
        spawn_mock_lamprey_http(r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#).await;
    let base_url: url::Url = format!("http://{addr}").parse().unwrap();

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let discord_channel_id = Id::new(50_202);
    let guild_id = Id::new(10_000);
    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: RoomId::from(Uuid::now_v7()),
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id,
            parent_id: None,
            channel_id: discord_channel_id,
            webhook_url: "https://discord.com/api/webhooks/60202/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_202)),
            last_id: discord::MIN_MESSAGE_ID,
        }),
    };
    let portal_id = portal.id;
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url(base_url.clone())
        .cdn_url(base_url)
        .build_unauthenticated()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
    ));

    // wait for startup backfill epoch 1 to finish and runner to become idle
    let env = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        env.event,
        PortalEvent::BackfillComplete(Platform::Lamprey, 1)
    ));
    assert!(handle.complete_backfill(Platform::Lamprey, 1));
    assert!(!handle.is_backfill_active(Platform::Lamprey));
    assert!(!handle.has_unproduced_backfill(Platform::Lamprey));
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

    // suspend LampreyPortal inside handle_event so its receiver lags across Backfill(Lamprey)
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            discord_message_event(discord_channel_id, guild_id, blocked_msg_id, None),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("LampreyPortal should enter handle_event and block on db lookup");

    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Lamprey),
            None,
        )))
        .unwrap();
    assert!(handle.has_unproduced_backfill(Platform::Lamprey));
    assert!(handle.is_backfill_active(Platform::Lamprey));
    peer_rx.recv().await.unwrap();

    // flood with self-platform BackfillComplete no-ops so LampreyPortal lags without http calls
    let flood_count = PORTAL_CHANNEL_CAPACITY + 10;
    for _ in 0..flood_count {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::BackfillComplete(Platform::Lamprey, 0),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    // release handle_event; LampreyPortal lags, detects unproduced epoch 2, and runs backfill
    release.notify_one();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let env = peer_rx.recv().await.unwrap();
            if matches!(
                env.event,
                PortalEvent::BackfillComplete(Platform::Lamprey, 2)
            ) {
                break;
            }
        }
    })
    .await
    .expect("lagged reconnect Backfill(Lamprey) must still run and emit BackfillComplete(2)");

    assert!(handle.complete_backfill(Platform::Lamprey, 2));
    assert!(!handle.is_backfill_active(Platform::Lamprey));
    assert!(!handle.has_unproduced_backfill(Platform::Lamprey));
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    task.abort();
    server.abort();
}

async fn spawn_mock_lamprey_http_handler(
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

fn dummy_lamprey_channel(id: ChannelId, room_id: RoomId) -> Channel {
    Channel {
        id,
        room_id: Some(room_id),
        creator_id: UserId::from(Uuid::from_u128(1)),
        owner_id: None,
        version_id: ChannelVerId::from(Uuid::from_u128(1)),
        name: Some("general".to_owned()),
        description: None,
        auto_name: None,
        auto_description: None,
        url: None,
        ty: ChannelType::Text,
        member_count: 1,
        online_count: 1,
        tag_count: 0,
        tags: None,
        deleted_at: None,
        archived_at: None,
        locked: None,
        parent_id: None,
        position: None,
        permission_overwrites: vec![],
        nsfw: false,
        latest_seq: ChannelSeq::default(),
        last_version_id: None,
        last_message_id: None,
        message_count: None,
        root_message_count: None,
        last_pin_timestamp: None,
        pinned_thread_ids: vec![],
        bitrate: None,
        user_limit: None,
        is_unread: None,
        last_read_id: None,
        mention_count: None,
        pins_read_at: None,
        hidden: None,
        preferences: None,
        document: None,
        wiki: None,
        calendar: None,
        recipients: vec![],
        icon: None,
        invitable: false,
        thread_member: None,
        auto_archive_duration: None,
        default_auto_archive_duration: None,
        slowmode_thread: None,
        slowmode_message: None,
        default_slowmode_message: None,
        slowmode_thread_expire_at: None,
        slowmode_message_expire_at: None,
        remote: None,
    }
}

fn lamprey_message_json(
    channel_id: ChannelId,
    room_id: RoomId,
    msg_id: MessageId,
    author_id: UserId,
    content: &str,
) -> String {
    let ver_id = Uuid::from_u128(1);
    format!(
        r#"{{"id":"{msg_id}","channel_id":"{channel_id}","room_id":"{room_id}","latest_version":{{"version_id":"{ver_id}","author_id":"{author_id}","type":"DefaultMarkdown","content":"{content}","attachments":[],"embeds":[],"components":[],"created_at":"2026-01-01T00:00:00Z"}},"created_at":"2026-01-01T00:00:00Z","author_id":"{author_id}"}}"#
    )
}

fn lamprey_user_json(user_id: UserId) -> String {
    let ver_id = Uuid::from_u128(1);
    format!(
        r#"{{"id":"{user_id}","version_id":"{ver_id}","name":"alice","description":null,"avatar":null,"banner":null,"bot":false,"system":false,"presence":{{"status":"Offline","activities":[]}},"relationship":{{"relation":null}}}}"#
    )
}

async fn test_lamprey(base_url: Url) -> (Lamprey, BridgeHandle) {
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
    let db: Arc<dyn Database> = Arc::new(SqliteDatabase::new(pool));
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db, cmd_tx);

    let client = sdk::Client::builder()
        .api_url(base_url.clone())
        .sync_url(base_url.clone())
        .cdn_url(base_url)
        .token("test-token".to_owned().into())
        .without_cache()
        .build()
        .await
        .unwrap();
    let (presence_tx, _presence_rx) = mpsc::unbounded_channel();
    let lamprey = Lamprey {
        bridge: bridge.clone(),
        client,
        portal_tasks: JoinSet::new(),
        realm_tasks: JoinSet::new(),
        portal_aborts: HashMap::new(),
        realm_aborts: HashMap::new(),
        presence_tx,
        portal_handles: HashMap::new(),
        portal_lookup: HashMap::new(),
        portal_data: HashMap::new(),
        realm_handles: HashMap::new(),
        realm_lookup: HashMap::new(),
        realm_data: HashMap::new(),
        thread_parents: HashMap::new(),
    };
    (lamprey, bridge)
}

#[tokio::test]
async fn initial_ambient_coalesces_when_parked_and_catches_up_startup_gap() {
    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let lamprey_room_id = RoomId::from(Uuid::now_v7());
    let author_id = UserId::from(Uuid::from_u128(77));
    let gap_msg_id = MessageId::from(Uuid::from_u128(200));

    // part 1: when initial backfill is still parked, first Ambient coalesces into one fetch
    let (addr1, requests1, server1) =
        spawn_mock_lamprey_http(r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#).await;
    let base_url1: Url = format!("http://{addr1}").parse().unwrap();
    let (mut lamprey1, bridge1) = test_lamprey(base_url1).await;

    let portal1 = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: lamprey_room_id,
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id: Id::new(10_000),
            parent_id: None,
            channel_id: Id::new(50_301),
            webhook_url: "https://discord.com/api/webhooks/60301/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_301)),
            last_id: discord::MIN_MESSAGE_ID,
        }),
    };
    let portal1_id = portal1.id;
    bridge1.db.portal_create(portal1).await.unwrap();

    let total_permits = bridge1.backfill_semaphore.available_permits();
    let held = bridge1
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let init1 = bridge1.load_initial_state().await.unwrap();
    lamprey1.init_state(init1);
    let handle1 = bridge1.create_portal_handle(portal1_id);
    let mut rx1 = handle1.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle1.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let ambient = SyncerEvent::Sync(Arc::new(MessageSync::Ambient {
        user_id: author_id,
        rooms: vec![],
        roles: vec![],
        channels: vec![dummy_lamprey_channel(lamprey_channel_id, lamprey_room_id)],
        threads: vec![],
        room_members: vec![],
        config: PreferencesGlobal::default(),
    }));
    lamprey1.handle_syncer_event(&ambient).await.unwrap();
    let trig = tokio::time::timeout(Duration::from_secs(2), rx1.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        trig.event,
        PortalEvent::Backfill(Platform::Lamprey)
    ));
    assert_eq!(handle1.backfill_epoch(Platform::Lamprey), 2);

    drop(held);
    let done1 = tokio::time::timeout(Duration::from_secs(2), rx1.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        done1.event,
        PortalEvent::BackfillComplete(Platform::Lamprey, 2)
    ));
    assert_eq!(requests1.load(Ordering::SeqCst), 1);
    server1.abort();

    // part 2: startup backfill finishes empty before first Ambient; first Ambient catches gap message
    let message_fetches = Arc::new(AtomicUsize::new(0));
    let message_fetches_bg = message_fetches.clone();
    let (addr2, _requests2, server2) = spawn_mock_lamprey_http_handler(move |_idx, req| {
        if req.contains("/user/") {
            return (200, lamprey_user_json(author_id));
        }
        match message_fetches_bg.fetch_add(1, Ordering::SeqCst) {
            0 => (
                200,
                r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#.to_owned(),
            ),
            1 => (
                200,
                format!(
                    r#"{{"items":[{}],"total":1,"has_more":false,"cursor":null}}"#,
                    lamprey_message_json(
                        lamprey_channel_id,
                        lamprey_room_id,
                        gap_msg_id,
                        author_id,
                        "startup gap"
                    )
                ),
            ),
            _ => (
                200,
                r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#.to_owned(),
            ),
        }
    })
    .await;
    let base_url2: Url = format!("http://{addr2}").parse().unwrap();
    let (mut lamprey2, bridge2) = test_lamprey(base_url2).await;

    let portal2 = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: lamprey_room_id,
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id: Id::new(10_000),
            parent_id: None,
            channel_id: Id::new(50_302),
            webhook_url: "https://discord.com/api/webhooks/60302/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_302)),
            last_id: discord::MIN_MESSAGE_ID,
        }),
    };
    let portal2_id = portal2.id;
    bridge2.db.portal_create(portal2).await.unwrap();

    let init2 = bridge2.load_initial_state().await.unwrap();
    lamprey2.init_state(init2);
    let handle2 = bridge2.create_portal_handle(portal2_id);
    let mut peer_rx = handle2.subscribe();

    // initial backfill finishes before Ambient arrives
    let first_done = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        first_done.event,
        PortalEvent::BackfillComplete(Platform::Lamprey, 1)
    ));

    // first Ambient arrives and must catch up the gap message
    lamprey2.handle_syncer_event(&ambient).await.unwrap();
    let mut saw_gap_message = false;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let env = peer_rx.recv().await.unwrap();
            match &env.event {
                PortalEvent::MessageCreate(MessageData::Lamprey { message, .. })
                    if message.id == gap_msg_id =>
                {
                    saw_gap_message = true;
                }
                PortalEvent::BackfillComplete(Platform::Lamprey, 2) => break,
                _ => {}
            }
        }
    })
    .await
    .expect("first Ambient must catch up messages sent after startup backfill");

    assert!(saw_gap_message);
    server2.abort();
}

#[tokio::test]
async fn lamprey_portal_lag_evicting_backfill_payload_holds_cursor_and_recovers() {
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
    let inner = Arc::new(SqliteDatabase::new(pool));

    let d_100 = Id::new(100);
    let d_101 = Id::new(101);
    let d_102 = Id::new(102);
    let d_103 = Id::new(103);
    let d_200 = Id::new(200);
    let webhook_id = Id::new(60_401);

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let db: Arc<dyn Database> = Arc::new(LampreyTestDb {
        inner: inner.clone(),
        fail_once_lookup: None,
        gate_discord_msg: Some((d_100, entered.clone(), release.clone())),
    });

    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db, cmd_tx);
    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let discord_channel_id = Id::new(50_401);
    let guild_id = Id::new(10_000);
    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: RoomId::from(Uuid::now_v7()),
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id,
            parent_id: None,
            channel_id: discord_channel_id,
            webhook_url: format!("https://discord.com/api/webhooks/{}/tok", webhook_id.get())
                .parse()
                .unwrap(),
            webhook_id: Some(webhook_id),
            last_id: d_100,
        }),
    };
    let portal_id = portal.id;
    inner.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url("http://127.0.0.1:1".parse().unwrap())
        .cdn_url("http://127.0.0.1:1".parse().unwrap())
        .build_unauthenticated()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // pause LampreyPortal inside handle_event on message 100
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            discord_message_event(discord_channel_id, guild_id, d_100, None),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();

    // Discord producer finishes epoch 1 into the broadcast ring while LampreyPortal is paused
    for msg_id in [d_101, d_102, d_103] {
        handle
            .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
                discord_message_event(discord_channel_id, guild_id, msg_id, Some(webhook_id)),
                1,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle.mark_backfill_produced(Platform::Discord, 1);
    handle
        .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
            PortalEvent::BackfillComplete(Platform::Discord, 1),
            1,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    // burst of live events evicts backfill(101) while 102, 103, BackfillComplete(1), and live(200) survive
    let filler = PORTAL_CHANNEL_CAPACITY - 4;
    for _ in 0..filler {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::BackfillComplete(Platform::Lamprey, 0),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            discord_message_event(discord_channel_id, guild_id, d_200, Some(webhook_id)),
            None,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    // unblock LampreyPortal; it lags past 101 and must NOT advance cursor to 102/103/200
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !handle.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::BackfillComplete(Platform::Lamprey, 0),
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
        .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .discord
        .unwrap()
        .last_id;
    assert_eq!(cursor_after_lag, d_100);
    assert!(handle.has_unproduced_backfill(Platform::Discord));
    assert!(handle.is_backfill_active(Platform::Discord));
    tokio::time::timeout(
        Duration::from_secs(2),
        handle.wait_for_backfill_request(Platform::Discord),
    )
    .await
    .expect("consumer lag must wake waiting Discord backfill producer");

    // recovery epoch 2 re-delivers 101..=103 and 200 and advances cursor to 200
    for msg_id in [d_101, d_102, d_103, d_200] {
        handle
            .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
                discord_message_event(discord_channel_id, guild_id, msg_id, Some(webhook_id)),
                2,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    handle.mark_backfill_produced(Platform::Discord, 2);
    handle
        .send(Arc::new(PortalEventEnvelope::backfill_for_epoch(
            PortalEvent::BackfillComplete(Platform::Discord, 2),
            2,
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = inner
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if last_id == d_200 && !handle.is_backfill_active(Platform::Discord) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("recovery epoch 2 must advance discord cursor to 200");
    task.abort();
}

#[tokio::test]
async fn lamprey_portal_producer_restarts_from_consumed_cursor_after_consumer_lag() {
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
    let db: Arc<dyn Database> = Arc::new(SqliteDatabase::new(pool));
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db.clone(), cmd_tx);

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let lamprey_room_id = RoomId::from(Uuid::now_v7());
    let author_id = UserId::from(Uuid::from_u128(77));
    let l_100 = MessageId::from(Uuid::from_u128(100));
    let l_101 = MessageId::from(Uuid::from_u128(101));
    let l_102 = MessageId::from(Uuid::from_u128(102));
    let l_103 = MessageId::from(Uuid::from_u128(103));
    let l_100_str = l_100.to_string();

    let seen_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_requests_bg = seen_requests.clone();
    let l_100_match = l_100_str.clone();
    let (addr, _requests, server) = spawn_mock_lamprey_http_handler(move |_idx, req| {
        if req.contains("/user/") {
            return (200, lamprey_user_json(author_id));
        }
        seen_requests_bg.lock().unwrap().push(req.to_owned());
        if req.contains(&format!("from={l_100_match}")) {
            let body = format!(
                r#"{{"items":[{},{},{}],"total":3,"has_more":false,"cursor":null}}"#,
                lamprey_message_json(
                    lamprey_channel_id,
                    lamprey_room_id,
                    l_101,
                    author_id,
                    "m101"
                ),
                lamprey_message_json(
                    lamprey_channel_id,
                    lamprey_room_id,
                    l_102,
                    author_id,
                    "m102"
                ),
                lamprey_message_json(
                    lamprey_channel_id,
                    lamprey_room_id,
                    l_103,
                    author_id,
                    "m103"
                ),
            );
            (200, body)
        } else {
            (
                200,
                r#"{"items":[],"total":0,"has_more":false,"cursor":null}"#.to_owned(),
            )
        }
    })
    .await;
    let base_url: Url = format!("http://{addr}").parse().unwrap();

    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: lamprey_room_id,
            last_id: l_100,
        }),
        discord: Some(PortalDiscord {
            guild_id: Id::new(10_000),
            parent_id: None,
            channel_id: Id::new(50_402),
            webhook_url: "https://discord.com/api/webhooks/60402/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_402)),
            last_id: discord::MIN_MESSAGE_ID,
        }),
    };
    let portal_id = portal.id;
    db.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    let mut peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url(base_url.clone())
        .cdn_url(base_url)
        .build_unauthenticated()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn(
        portal_id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
    ));

    // wait for LampreyPortal to finish producing epoch 1 while peer_rx has not consumed anything
    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.has_unproduced_backfill(Platform::Lamprey) || handle.len() < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // burst of live events evicts backfill(l_101) from peer_rx's broadcast ring
    let filler = PORTAL_CHANNEL_CAPACITY - 3;
    for _ in 0..filler {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                PortalEvent::BackfillComplete(Platform::Lamprey, 0),
                None,
            )))
            .unwrap();
    }

    let lag = tokio::time::timeout(Duration::from_secs(2), peer_rx.recv())
        .await
        .unwrap();
    assert!(matches!(lag, Err(RecvError::Lagged(1))));
    let recovery_epoch = handle.invalidate_backfill_on_lag(Platform::Lamprey);
    assert_eq!(recovery_epoch, 2);

    let mut epoch2_ids = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match peer_rx.recv().await {
                Ok(env) => match &env.event {
                    PortalEvent::MessageCreate(MessageData::Lamprey { message, .. })
                        if env.backfill_epoch() == Some(2) =>
                    {
                        epoch2_ids.push(message.id);
                    }
                    PortalEvent::BackfillComplete(Platform::Lamprey, 2) => break,
                    _ => {}
                },
                Err(RecvError::Lagged(_)) => panic!("must not lag again during recovery"),
                Err(RecvError::Closed) => panic!("channel closed"),
            }
        }
    })
    .await
    .expect("lamprey producer must restart from consumed cursor and emit epoch 2 payloads");

    assert_eq!(epoch2_ids, vec![l_101, l_102, l_103]);
    let reqs = seen_requests.lock().unwrap();
    let from_100_count = reqs
        .iter()
        .filter(|r| r.contains(&format!("from={l_100_str}")))
        .count();
    assert_eq!(
        from_100_count, 2,
        "both initial and lag-recovery passes must query from={l_100_str}, got: {reqs:?}"
    );
    task.abort();
    server.abort();
}

fn discord_message_event_with_content(
    channel_id: discord::ChannelId,
    guild_id: discord::GuildId,
    msg_id: discord::MessageId,
    content: &str,
) -> PortalEvent {
    let mut ev = discord_message_event(channel_id, guild_id, msg_id, None);
    if let PortalEvent::MessageCreate(MessageData::Discord { ref mut message }) = ev {
        message.content = content.to_owned();
    }
    ev
}

fn lamprey_bare_user_json(user_id: UserId) -> String {
    let ver_id = Uuid::from_u128(1);
    format!(
        r#"{{"id":"{user_id}","version_id":"{ver_id}","name":"alice","description":null,"avatar":null,"banner":null,"bot":false,"system":false,"presence":{{"status":"Offline","activities":[]}}}}"#
    )
}

fn lamprey_room_member_json(room_id: RoomId, user_id: UserId) -> String {
    format!(
        r#"{{"user_id":"{user_id}","room_id":"{room_id}","joined_at":"2026-01-01T00:00:00Z","override_name":null,"override_description":null,"roles":[],"origin":null,"mute":false,"deaf":false,"timeout_until":null,"quarantined":false}}"#
    )
}

#[tokio::test]
async fn lamprey_portal_holds_cursor_behind_transient_delivery_failure_and_skips_permanent() {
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
    let db: Arc<dyn Database> = Arc::new(SqliteDatabase::new(pool));
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db.clone(), cmd_tx);

    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let lamprey_room_id = RoomId::from(Uuid::now_v7());
    let puppet_id = UserId::from(Uuid::from_u128(888));
    let discord_channel_id = Id::new(50_501);
    let guild_id = Id::new(10_000);
    let d_100 = Id::new(100);
    let d_101 = Id::new(101);
    let d_102 = Id::new(102);
    let d_103 = Id::new(103);
    let d_104 = Id::new(104);

    let m101_attempts = Arc::new(AtomicUsize::new(0));
    let m101_attempts_bg = m101_attempts.clone();
    let m103_attempts = Arc::new(AtomicUsize::new(0));
    let m103_attempts_bg = m103_attempts.clone();

    let (addr, _requests, server) = spawn_mock_lamprey_http_handler(move |_idx, req| {
        if req.contains("/puppet/") {
            return (200, lamprey_bare_user_json(puppet_id));
        }
        if req.contains("/member/") {
            return (200, lamprey_room_member_json(lamprey_room_id, puppet_id));
        }
        if req.contains("msg-101") {
            let attempt = m101_attempts_bg.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return (503, r#"{"error":"unavailable"}"#.to_owned());
            }
            return (
                200,
                lamprey_message_json(
                    lamprey_channel_id,
                    lamprey_room_id,
                    MessageId::from(Uuid::from_u128(9101)),
                    puppet_id,
                    "msg-101",
                ),
            );
        }
        if req.contains("bad-400") {
            m103_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (400, r#"{"error":"invalid message"}"#.to_owned());
        }
        let sent_id = if req.contains("msg-102") {
            MessageId::from(Uuid::from_u128(9102))
        } else {
            MessageId::from(Uuid::from_u128(9104))
        };
        (
            200,
            lamprey_message_json(
                lamprey_channel_id,
                lamprey_room_id,
                sent_id,
                puppet_id,
                "ok",
            ),
        )
    })
    .await;
    let base_url: Url = format!("http://{addr}").parse().unwrap();

    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: lamprey_room_id,
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id,
            parent_id: None,
            channel_id: discord_channel_id,
            webhook_url: "https://discord.com/api/webhooks/60501/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_501)),
            last_id: d_100,
        }),
    };
    let portal_id = portal.id;
    db.portal_create(portal.clone()).await.unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Discord, 1));
    let mut peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url(base_url.clone())
        .cdn_url(base_url)
        .token("test-token".to_owned().into())
        .build()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
        Duration::from_millis(80),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 101 fails transiently (503), 102 succeeds -> cursor must stay at 100
    for (msg_id, body) in [(d_101, "msg-101"), (d_102, "msg-102")] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                discord_message_event_with_content(discord_channel_id, guild_id, msg_id, body),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        while db
            .message_get_by_discord_id(portal_id, d_102)
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let cursor_while_failed = db
        .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .discord
        .unwrap()
        .last_id;
    assert_eq!(
        cursor_while_failed, d_100,
        "cursor must stay behind failed discord message 101"
    );

    // retry fires -> 101 succeeds and flushes cursor to 102
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m101 = db
                .message_get_by_discord_id(portal_id, d_101)
                .await
                .unwrap();
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if m101.is_some() && last_id == d_102 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("transiently failed discord message 101 must retry and flush cursor to 102");
    assert_eq!(m101_attempts.load(Ordering::SeqCst), 2);

    // 103 fails permanently (400), 104 succeeds -> 103 skipped without retry, cursor advances to 104
    for (msg_id, body) in [(d_103, "bad-400"), (d_104, "msg-104")] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(
                discord_message_event_with_content(discord_channel_id, guild_id, msg_id, body),
                None,
            )))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if last_id == d_104 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("permanently rejected discord message 103 must be skipped so cursor advances to 104");

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        m103_attempts.load(Ordering::SeqCst),
        1,
        "permanently rejected message must not be retried"
    );
    assert!(
        db.message_get_by_discord_id(portal_id, d_103)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db.message_get_by_discord_id(portal_id, d_104)
            .await
            .unwrap()
            .is_some()
    );
    task.abort();
    server.abort();
}

#[tokio::test]
async fn lamprey_portal_skips_route_macro_4xx_and_thread_404_and_degrades_profile_media() {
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
    let db: Arc<dyn Database> = Arc::new(SqliteDatabase::new(pool));
    let (cmd_tx, _cmd_rx) = mpsc::channel(16);
    let bridge = BridgeHandle::new(db.clone(), cmd_tx);

    let total_permits = bridge.backfill_semaphore.available_permits();
    let _held = bridge
        .backfill_semaphore
        .acquire_many(total_permits as u32)
        .await
        .unwrap();

    let lamprey_channel_id = ChannelId::from(Uuid::now_v7());
    let lamprey_room_id = RoomId::from(Uuid::now_v7());
    let puppet_id = UserId::from(Uuid::from_u128(888));
    let discord_channel_id = Id::new(50_601);
    let guild_id = Id::new(10_000);
    let d_100 = Id::new(100);
    let d_101 = Id::new(101);
    let d_102 = Id::new(102);
    let d_103 = Id::new(103);
    let d_104 = Id::new(104);
    let d_105 = Id::new(105);
    let d_106 = Id::new(106);
    let d_107 = Id::new(107);
    let thread_starter_discord = Id::new(500);
    let thread_starter_lamprey = MessageId::from(Uuid::from_u128(500));

    let bad_puppet_attempts = Arc::new(AtomicUsize::new(0));
    let bad_puppet_attempts_bg = bad_puppet_attempts.clone();
    let media_import_attempts = Arc::new(AtomicUsize::new(0));
    let media_import_attempts_bg = media_import_attempts.clone();
    let thread_404_attempts = Arc::new(AtomicUsize::new(0));
    let thread_404_attempts_bg = thread_404_attempts.clone();
    let top_level_404_attempts = Arc::new(AtomicUsize::new(0));
    let top_level_404_attempts_bg = top_level_404_attempts.clone();

    let (addr, _requests, server) = spawn_mock_lamprey_http_handler(move |_idx, req| {
        if req.contains("/puppet/999101") {
            bad_puppet_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (400, r#"{"error":"invalid puppet name"}"#.to_owned());
        }
        if req.contains("/puppet/") {
            return (200, lamprey_bare_user_json(puppet_id));
        }
        if req.contains("/media") {
            media_import_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (413, r#"{"error":"avatar too large"}"#.to_owned());
        }
        if req.contains("/member/") {
            return (200, lamprey_room_member_json(lamprey_room_id, puppet_id));
        }
        if req.contains("thread-404") {
            thread_404_attempts_bg.fetch_add(1, Ordering::SeqCst);
            return (404, r#"{"error":"unknown thread"}"#.to_owned());
        }
        if req.contains("top-404") {
            let attempt = top_level_404_attempts_bg.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return (404, r#"{"error":"transient channel 404"}"#.to_owned());
            }
            return (
                200,
                lamprey_message_json(
                    lamprey_channel_id,
                    lamprey_room_id,
                    MessageId::from(Uuid::from_u128(9106)),
                    puppet_id,
                    "top-404",
                ),
            );
        }
        (
            200,
            lamprey_message_json(
                lamprey_channel_id,
                lamprey_room_id,
                MessageId::from(Uuid::now_v7()),
                puppet_id,
                "ok",
            ),
        )
    })
    .await;
    let base_url: Url = format!("http://{addr}").parse().unwrap();

    let portal = Portal {
        id: PortalId::new(),
        realm_id: None,
        lamprey: Some(PortalLamprey {
            channel_id: lamprey_channel_id,
            room_id: lamprey_room_id,
            last_id: MessageId::from(Uuid::nil()),
        }),
        discord: Some(PortalDiscord {
            guild_id,
            parent_id: None,
            channel_id: discord_channel_id,
            webhook_url: "https://discord.com/api/webhooks/60601/tok"
                .parse()
                .unwrap(),
            webhook_id: Some(Id::new(60_601)),
            last_id: d_100,
        }),
    };
    let portal_id = portal.id;
    db.portal_create(portal.clone()).await.unwrap();
    db.message_create(
        portal_id,
        BridgeMessage {
            id: BridgeMessageId::new(),
            portal_id,
            source_platform: Platform::Discord,
            lamprey_message_id: Some(thread_starter_lamprey),
            discord_message_id: Some(thread_starter_discord),
            attachments: vec![],
        },
    )
    .await
    .unwrap();

    let handle = bridge.create_portal_handle(portal_id);
    assert!(handle.complete_backfill(Platform::Discord, 1));
    let mut peer_rx = handle.subscribe();
    let http = sdk::http::Http::builder()
        .api_url(base_url.clone())
        .cdn_url(base_url)
        .token("test-token".to_owned().into())
        .build()
        .unwrap();
    let task = tokio::spawn(LampreyPortal::spawn_with_retry_delay(
        portal_id,
        portal,
        handle.clone(),
        http,
        lamprey_channel_id,
        Duration::from_millis(60),
    ));

    tokio::time::timeout(Duration::from_secs(2), async {
        while handle.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // 1: route! macro 400 from puppet_ensure must be skipped (not retried) so 102 advances cursor
    let mut ev_101 =
        discord_message_event_with_content(discord_channel_id, guild_id, d_101, "m101");
    if let PortalEvent::MessageCreate(MessageData::Discord { ref mut message }) = ev_101 {
        message.author.id = Id::new(999_101);
    }
    let ev_102 = discord_message_event_with_content(discord_channel_id, guild_id, d_102, "m102");
    for ev in [ev_101, ev_102] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(ev, None)))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if last_id == d_102 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("route! 400 rejection from puppet_ensure must be skipped without wedging cursor");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(bad_puppet_attempts.load(Ordering::SeqCst), 1);

    // 2: avatar/banner import_url 413 must degrade gracefully and still deliver message 103
    let mut ev_103 =
        discord_message_event_with_content(discord_channel_id, guild_id, d_103, "m103");
    if let PortalEvent::MessageCreate(MessageData::Discord { ref mut message }) = ev_103 {
        let hash = ImageHash::parse(b"0123456789abcdef0123456789abcdef").unwrap();
        message.author.avatar = Some(hash);
        message.author.banner = Some(hash);
    }
    handle
        .send(Arc::new(PortalEventEnvelope::live(ev_103, None)))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m103 = db
                .message_get_by_discord_id(portal_id, d_103)
                .await
                .unwrap();
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if m103.is_some() && last_id == d_103 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("avatar/banner import failure must degrade gracefully and deliver message 103");
    assert!(media_import_attempts.load(Ordering::SeqCst) >= 2);

    // 3: deleted thread 404 (envelope.thread.is_some()) must skip without wedging parent cursor
    let ev_104 =
        discord_message_event_with_content(discord_channel_id, guild_id, d_104, "thread-404");
    let ev_105 = discord_message_event_with_content(discord_channel_id, guild_id, d_105, "m105");
    handle
        .send(Arc::new(PortalEventEnvelope::live(
            ev_104,
            Some(ThreadId::Discord(Id::new(thread_starter_discord.get()))),
        )))
        .unwrap();
    peer_rx.recv().await.unwrap();
    handle
        .send(Arc::new(PortalEventEnvelope::live(ev_105, None)))
        .unwrap();
    peer_rx.recv().await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if last_id == d_105 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("deleted-thread 404 must be skipped so parent cursor advances to 105");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(thread_404_attempts.load(Ordering::SeqCst), 1);

    // 4: top-level 404 (envelope.thread.is_none()) must STILL hold cursor and retry
    let ev_106 = discord_message_event_with_content(discord_channel_id, guild_id, d_106, "top-404");
    let ev_107 = discord_message_event_with_content(discord_channel_id, guild_id, d_107, "m107");
    for ev in [ev_106, ev_107] {
        handle
            .send(Arc::new(PortalEventEnvelope::live(ev, None)))
            .unwrap();
        peer_rx.recv().await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while db
            .message_get_by_discord_id(portal_id, d_107)
            .await
            .unwrap()
            .is_none()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let cursor_during_top_404 = db
        .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .discord
        .unwrap()
        .last_id;
    assert_eq!(
        cursor_during_top_404, d_105,
        "top-level portal 404 must still hold cursor behind 106"
    );

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let m106 = db
                .message_get_by_discord_id(portal_id, d_106)
                .await
                .unwrap();
            let last_id = db
                .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                .await
                .unwrap()
                .unwrap()
                .discord
                .unwrap()
                .last_id;
            if m106.is_some() && last_id == d_107 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("top-level 404 must retry and flush cursor to 107");
    assert_eq!(top_level_404_attempts.load(Ordering::SeqCst), 2);

    task.abort();
    server.abort();
}
