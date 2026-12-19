use std::sync::Arc;
use std::time::Duration;

use lamprey_bridge::{
    actor::bridge::{BridgeActor, BridgeCommand},
    bridge_old::{
        BridgeEvent, BridgeHandle, Platform, PortalEvent, PortalEventEnvelope, PortalHandle,
        PortalId, RealmEvent, RealmHandle, RealmId, RealmMember, User,
    },
    database::SqliteDatabase,
    platform::lamprey,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::sync::mpsc;
use twilight_model::id::Id;
use uuid::Uuid;

fn test_bridge() -> (BridgeHandle, mpsc::Receiver<BridgeCommand>) {
    let (tx, rx) = mpsc::channel(16);
    let db = SqliteDatabase::new(
        SqlitePoolOptions::new().connect_lazy_with(SqliteConnectOptions::new().in_memory(true)),
    );
    (BridgeHandle::new(Arc::new(db), tx), rx)
}

fn dummy_user(id: u64) -> User {
    User {
        source_platform: Platform::Discord,
        lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
        discord_id: Id::new(id),
        discord_avatar_url: None,
        discord_banner_url: None,
    }
}

#[tokio::test]
async fn dropping_the_last_handle_releases_the_bridge() {
    let (bridge, mut cmd_rx) = test_bridge();
    bridge.create_portal_handle(PortalId::new());
    bridge.create_realm_handle(RealmId::new());
    drop(bridge);
    assert!(cmd_rx.is_closed());
}

#[tokio::test]
async fn create_portal_handle_returns_shared_canonical_handle() {
    let (bridge, _cmd_rx) = test_bridge();

    let portal_id = PortalId::new();
    let h1 = bridge.create_portal_handle(portal_id);
    let h2 = bridge.clone().create_portal_handle(portal_id);
    assert!(h1.same_channel(&PortalHandle::new(portal_id, bridge.clone())));
    assert!(!h1.same_channel(&bridge.create_portal_handle(PortalId::new())));

    assert!(
        h1.same_channel(&h2),
        "repeated create_portal_handle calls must share the same broadcast channel"
    );

    // formatting BridgeHandle / PortalHandle must not deadlock or recurse infinitely
    let bridge_dbg = format!("{bridge:?}");
    let handle_dbg = format!("{h1:?}");
    assert!(bridge_dbg.contains("portal_handles_len: Some(2)"));
    assert!(handle_dbg.contains("PortalHandle"));

    // events sent through one handle must be delivered to subscribers of the other
    let mut rx1 = h1.subscribe();
    assert_eq!(h2.receiver_count(), 1);
    assert!(h2.is_empty());

    let user = dummy_user(1);
    h2.send(Arc::new(PortalEventEnvelope::live(
        PortalEvent::Typing(user.clone()),
        None,
    )))
    .unwrap();
    assert_eq!(h1.len(), 1);

    let got = rx1.recv().await.unwrap();
    assert!(matches!(got.event, PortalEvent::Typing(ref u) if u.discord_id == user.discord_id));
    assert!(h1.is_empty());

    // removing the canonical entry lets a subsequent create allocate a fresh channel
    bridge.remove_portal_handle(portal_id);
    let h3 = bridge.create_portal_handle(portal_id);
    assert!(!h1.same_channel(&h3));
}

#[tokio::test]
async fn create_realm_handle_returns_shared_canonical_handle() {
    let (bridge, _cmd_rx) = test_bridge();

    let realm_id = RealmId::new();
    let h1 = bridge.create_realm_handle(realm_id);
    let h2 = bridge.clone().create_realm_handle(realm_id);
    assert!(
        h1.events
            .same_channel(&RealmHandle::new(realm_id, bridge.clone()).events)
    );

    assert!(
        h1.events.same_channel(&h2.events),
        "repeated create_realm_handle calls must share the same broadcast channel"
    );

    let bridge_dbg = format!("{bridge:?}");
    let handle_dbg = format!("{h1:?}");
    assert!(bridge_dbg.contains("realm_handles_len: Some(1)"));
    assert!(handle_dbg.contains("RealmHandle"));

    let mut rx1 = h1.events.subscribe();
    h2.events
        .send(Arc::new(RealmEvent::MemberUpdate(RealmMember {
            realm_id,
            user_lamprey_id: lamprey::UserId::from(Uuid::now_v7()),
            nickname: Some("alice".to_string()),
        })))
        .unwrap();
    let got = rx1.recv().await.unwrap();
    assert!(matches!(&*got, RealmEvent::MemberUpdate(m) if m.nickname.as_deref() == Some("alice")));

    bridge.remove_realm_handle(realm_id);
    let h3 = bridge.create_realm_handle(realm_id);
    assert!(!h1.events.same_channel(&h3.events));
}

#[tokio::test]
async fn failed_unlink_keeps_the_channel_until_a_successful_retry() -> anyhow::Result<()> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    let portal = PortalId::new();
    let realm = RealmId::new();
    sqlx::query("INSERT INTO realm (id, discord_guild_id) VALUES (?, '7')")
        .bind(realm.to_string())
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO portal (id, discord_guild_id, discord_channel_id, discord_last_id, discord_webhook_url) VALUES (?, '7', '11', '1', 'https://example.org/')")
        .bind(portal.to_string()).execute(&pool).await?;
    sqlx::query(
        "CREATE TRIGGER stop BEFORE DELETE ON portal BEGIN SELECT RAISE(ABORT, 'stop'); END;",
    )
    .execute(&pool)
    .await?;
    let (tx, rx) = mpsc::channel(4);
    let db = Arc::new(SqliteDatabase::new(pool.clone()));
    let bridge = BridgeHandle::new(db.clone(), tx.clone());
    let portal_handle = bridge.create_portal_handle(portal);
    let realm_handle = bridge.create_realm_handle(realm);
    let mut events = bridge.events.subscribe();
    let actor = BridgeActor::new(rx, bridge.events.clone(), db, bridge.clone());
    let task = tokio::spawn(actor.run());
    let unlink = BridgeCommand::PortalUnlink {
        discord_channel_id: Id::new(11),
    };
    tx.send(unlink.clone()).await?;
    // The independent realm delete also serves as a barrier after the failed unlink.
    tx.send(BridgeCommand::RealmUnlink {
        discord_guild_id: Id::new(7),
    })
    .await?;
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await??;
    assert!(matches!(*event, BridgeEvent::RealmDeleted(id) if id == realm));
    assert!(
        !realm_handle
            .events
            .same_channel(&bridge.create_realm_handle(realm).events)
    );
    assert!(portal_handle.same_channel(&bridge.create_portal_handle(portal)));
    sqlx::query("DROP TRIGGER stop").execute(&pool).await?;
    tx.send(unlink).await?;
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv()).await??;
    assert!(matches!(*event, BridgeEvent::PortalDeleted(id) if id == portal));
    assert!(!portal_handle.same_channel(&bridge.create_portal_handle(portal)));
    task.abort();
    Ok(())
}
