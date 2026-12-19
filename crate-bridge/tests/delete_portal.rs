use lamprey_bridge::database::{Database, SqliteDatabase};
use lamprey_bridge::types::PortalId;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn portal_delete_is_atomic_and_scoped_to_one_portal() -> anyhow::Result<()> {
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
    let target = PortalId::new();
    let other = PortalId::new();
    sqlx::raw_sql(
        "INSERT INTO user (source_platform, lamprey_id, discord_id) VALUES ('discord', 'u', '1');
         CREATE TRIGGER stop_delete BEFORE DELETE ON portal BEGIN SELECT RAISE(ABORT, 'stop'); END;",
    )
    .execute(&pool)
    .await?;
    for id in [target, other] {
        sqlx::query("INSERT INTO portal (id) VALUES (?)")
            .bind(id.to_string())
            .execute(&pool)
            .await?;
    }
    sqlx::raw_sql(
        "INSERT INTO message (id, portal_id, source_platform) SELECT 'm-' || id, id, 'discord' FROM portal;
         INSERT INTO message_attachment SELECT id, 'a', '2' FROM message;
         INSERT INTO reaction (portal_id, source_platform, lamprey_user_id, discord_user_id)
             SELECT id, 'discord', 'u', '1' FROM portal;",
    )
    .execute(&pool)
    .await?;

    // Failing the last DELETE must restore the children already deleted.
    let history = "SELECT portal.id FROM portal
        JOIN message ON message.portal_id = portal.id
        JOIN message_attachment ON message_attachment.message_id = message.id
        JOIN reaction ON reaction.portal_id = portal.id";
    assert!(db.portal_delete(target).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>(history)
            .fetch_all(&pool)
            .await?
            .len(),
        2
    );
    sqlx::query("DROP TRIGGER stop_delete")
        .execute(&pool)
        .await?;
    db.portal_delete(target).await?;
    let remaining: Vec<String> = sqlx::query_scalar(history).fetch_all(&pool).await?;
    assert_eq!(remaining, [other.to_string()]);
    Ok(())
}
