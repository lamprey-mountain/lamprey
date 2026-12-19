use common::v1::types::{RoomFeature, RoomId};
use lamprey_backend_data_postgres::data::DataRoom;
use lamprey_backend_data_postgres::{Data, Postgres};
use sqlx::PgPool;

#[tokio::test]
async fn changing_another_feature_cannot_restore_revoked_trust()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    let mut tx = pool.begin().await?;
    let id = RoomId::new();
    sqlx::query(
        "INSERT INTO room (id, version_id, name, owner_id, public, type, security_require_mfa, security_require_sudo, afk_channel_timeout)
         VALUES ($1, $1, 'redex-test', NULL, false, 'Default', false, false, 300)",
    )
    .bind(*id)
    .execute(&mut *tx)
    .await?;
    let mut db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    let trust = RoomFeature::RedexTrusted;
    assert!(!db.room_get(id).await?.features.0.contains(&trust));
    assert!(db.room_set_feature(id, trust, true).await?);
    assert!(!db.room_set_feature(id, trust, true).await?);
    assert!(
        db.room_set_feature(id, RoomFeature::Documents, true)
            .await?
    );
    assert!(db.room_get(id).await?.features.0.contains(&trust));
    assert!(db.room_set_feature(id, trust, false).await?);
    assert!(!db.room_set_feature(id, trust, false).await?);
    assert!(db.room_set_feature(id, RoomFeature::Automod, true).await?);
    assert_eq!(
        db.room_get(id).await?.features.0,
        [RoomFeature::Documents, RoomFeature::Automod]
    );
    Box::new(db).rollback().await?;
    Ok(())
}
