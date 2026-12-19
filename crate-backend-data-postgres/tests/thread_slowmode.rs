use common::v1::types::{ChannelId, UserId};
use lamprey_backend_data_postgres::data::DataChannel;
use lamprey_backend_data_postgres::{Data, Postgres};
use sqlx::PgPool;

#[tokio::test]
async fn thread_cooldowns_are_private_to_the_user_and_parent()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    let mut tx = pool.begin().await?;
    let user = UserId::new();
    let forum = ChannelId::new();
    let other = ChannelId::new();
    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled)
        VALUES ($1, $1, 'tester', false, false)",
    )
    .bind(*user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO channel (id, version_id, creator_id, type, locked, nsfw, invitable)
        SELECT id, id, $2, 'Forum2', false, false, false FROM unnest($1::uuid[]) AS c(id)",
    )
    .bind(&[*forum, *other])
    .bind(*user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO channel_slowmode_thread (channel_id, user_id, expires_at)
        VALUES ($1, $3, now() + interval '1 minute'), ($2, $3, now() - interval '1 minute')",
    )
    .bind(*forum)
    .bind(*other)
    .bind(*user)
    .execute(&mut *tx)
    .await?;
    let mut db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    let rows = db.channel_get_private_many(user, &[forum, other]).await?;
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.slowmode_thread_expire_at.is_some(), row.id == forum);
    }
    let row = db.channel_get_private(forum, user).await?;
    assert!(row.slowmode_thread_expire_at.is_some());
    let rows = db.channel_get_private_many(UserId::new(), &[forum]).await?;
    assert!(rows[0].slowmode_thread_expire_at.is_none());
    Box::new(db).rollback().await?;
    Ok(())
}
