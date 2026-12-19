use common::v1::types::{ChannelId, UserId};
use lamprey_backend_data_postgres::{Data, DataDm, DataThreadMember, Postgres, data::DataChannel};
use sqlx::PgPool;

#[tokio::test]
async fn dm_search_requires_visibility_and_membership() -> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    let mut tx = pool.begin().await?;
    let user = UserId::new();
    let other = UserId::new();
    let dm = ChannelId::new();
    let group = ChannelId::new();
    let text = ChannelId::new();

    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled)
         VALUES ($1, $1, 'a', false, false), ($2, $2, 'b', false, false)",
    )
    .bind(*user)
    .bind(*other)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO channel (id, version_id, creator_id, type, locked, nsfw, invitable)
         VALUES ($1, $1, $4, 'Dm', false, false, false),
                ($2, $2, $4, 'Gdm', false, false, false),
                ($3, $3, $4, 'Text', false, false, false)",
    )
    .bind(*dm)
    .bind(*group)
    .bind(*text)
    .bind(*user)
    .execute(&mut *tx)
    .await?;
    let mut db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    db.dm_put(user, other, dm, user).await?;
    db.thread_member_put_bulk(dm, &[user, other]).await?;
    for id in [group, text] {
        db.thread_member_put(id, user, Default::default()).await?;
        db.dm_set_hidden(user, id, false).await?;
    }
    let mut ids = db.dm_list_visible_ids(user).await?;
    ids.sort();
    let mut expected = [dm, group];
    expected.sort();
    assert_eq!(ids, expected);

    // The other recipient has not opened the DM and isn't in the group.
    db.dm_set_hidden(other, group, false).await?;
    assert!(db.dm_list_visible_ids(other).await?.is_empty());
    db.dm_unhide(dm).await?;
    assert_eq!(db.dm_list_visible_ids(other).await?, [dm]);

    db.dm_set_hidden(user, dm, true).await?;
    assert_eq!(db.dm_list_visible_ids(user).await?, [group]);
    db.thread_member_leave(group, user).await?;
    assert!(db.dm_list_visible_ids(user).await?.is_empty());
    db.channel_delete(dm).await?;
    assert!(db.dm_list_visible_ids(other).await?.is_empty());
    Box::new(db).rollback().await?;
    Ok(())
}
