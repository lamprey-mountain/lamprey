use std::collections::HashSet;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tokio::sync::broadcast::error::TryRecvError;
use twilight_model::id::Id;

use super::*;
use crate::bridge_old::BridgeHandle;
use crate::database::SqliteDatabase;

async fn counts(pool: &SqlitePool) -> Result<(i64, i64, i64, i64, i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM realm), (SELECT COUNT(*) FROM realm_member),
                (SELECT COUNT(*) FROM portal), (SELECT COUNT(*) FROM message),
                (SELECT COUNT(*) FROM message_attachment), (SELECT COUNT(*) FROM reaction)",
    )
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn realm_unlink_notifies_only_after_the_whole_transaction_commits() -> Result<()> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    let db = Arc::new(SqliteDatabase::new(pool.clone()));
    let (tx, rx) = mpsc::channel(1);
    let bridge = BridgeHandle::new(db.clone(), tx);
    let mut events = bridge.events.subscribe();
    let mut actor = BridgeActor::new(rx, bridge.events.clone(), db, bridge);
    let unlink = BridgeCommand::RealmUnlink {
        discord_guild_id: Id::new(1),
    };
    let realm = RealmId::new();
    let children = [PortalId::new(), PortalId::new()];
    let unrelated = PortalId::new();
    sqlx::query("INSERT INTO realm (id, discord_guild_id) VALUES (?, '1')")
        .bind(realm.to_string())
        .execute(&pool)
        .await?;
    for id in children {
        sqlx::query("INSERT INTO portal (id, realm_id) VALUES (?, ?)")
            .bind(id.to_string())
            .bind(realm.to_string())
            .execute(&pool)
            .await?;
    }
    sqlx::query("INSERT INTO portal (id) VALUES (?)")
        .bind(unrelated.to_string())
        .execute(&pool)
        .await?;
    sqlx::raw_sql(
        "INSERT INTO user (source_platform, lamprey_id, discord_id) VALUES ('discord', 'u', '1');
         INSERT INTO realm_member (realm_id, lamprey_id) SELECT id, 'u' FROM realm;
         INSERT INTO message (id, portal_id, source_platform) SELECT 'm-' || id, id, 'discord' FROM portal;
         INSERT INTO message_attachment SELECT id, 'a', '2' FROM message;
         INSERT INTO reaction (portal_id, source_platform, lamprey_user_id, discord_user_id)
             SELECT id, 'discord', 'u', '1' FROM portal;",
    ).execute(&pool).await?;

    // No ordering assumptions about SQLite's DELETE: fail on the last child,
    // then fail on the parent after every child has been removed.
    for trigger in [
        "CREATE TRIGGER stop BEFORE DELETE ON portal
         WHEN (SELECT COUNT(*) FROM portal WHERE realm_id = OLD.realm_id) = 1
         BEGIN SELECT RAISE(ABORT, 'last child'); END;",
        "CREATE TRIGGER stop BEFORE DELETE ON realm BEGIN SELECT RAISE(ABORT, 'parent'); END;",
    ] {
        sqlx::query(trigger).execute(&pool).await?;
        actor.handle_command(unlink.clone()).await;
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(counts(&pool).await?, (1, 1, 3, 3, 3, 3));
        sqlx::query("DROP TRIGGER stop").execute(&pool).await?;
    }

    actor.handle_command(unlink).await;
    let mut deleted = HashSet::new();
    for _ in children {
        let event = events.try_recv()?;
        let BridgeEvent::PortalDeleted(id) = *event else {
            panic!("expected a child first, got {event:?}")
        };
        deleted.insert(id);
    }
    assert_eq!(deleted, HashSet::from(children));
    assert!(matches!(*events.try_recv()?, BridgeEvent::RealmDeleted(id) if id == realm));
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    assert_eq!(counts(&pool).await?, (0, 0, 1, 1, 1, 1));
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT id FROM portal")
            .fetch_one(&pool)
            .await?,
        unrelated.to_string()
    );
    Ok(())
}

#[tokio::test]
async fn malformed_returned_portal_id_rolls_back_the_unlink() -> Result<()> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    let db = SqliteDatabase::new(pool.clone());
    let realm = RealmId::new();
    sqlx::query("INSERT INTO realm (id) VALUES (?)")
        .bind(realm.to_string())
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO portal (id, realm_id) VALUES ('invalid', ?)")
        .bind(realm.to_string())
        .execute(&pool)
        .await?;
    assert!(db.realm_delete_with_portals(realm).await.is_err());
    assert_eq!(counts(&pool).await?, (1, 0, 1, 0, 0, 0));
    Ok(())
}
