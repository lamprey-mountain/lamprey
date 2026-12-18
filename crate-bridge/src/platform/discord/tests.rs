use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use uuid::Uuid;

use super::*;
use crate::bridge_old::{PortalDiscord, PortalLamprey};
use crate::database::SqliteDatabase;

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

#[tokio::test]
async fn init_state_installs_1000_portals_without_broadcasting() {
    let (mut discord, bridge) = test_discord().await;
    for i in 1..=1000u64 {
        bridge.db.portal_create(make_portal(i)).await.unwrap();
    }

    let mut events = bridge.events.subscribe();
    let init = bridge.load_initial_state().await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    discord.init_state(init);

    assert_eq!(discord.portal_data.len(), 1000);
    assert_eq!(discord.portal_handles.len(), 1000);
    assert_eq!(discord.portal_lookup.len(), 1000);
    for (id, handle) in &discord.portal_handles {
        assert_eq!(handle.id, *id);
        let channel = discord.portal_data[id].discord.as_ref().unwrap().channel_id;
        assert_eq!(discord.portal_lookup[&channel], *id);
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
