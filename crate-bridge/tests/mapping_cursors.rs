use lamprey_bridge::{
    bridge_old::{Message, MessageId, Platform, PortalId},
    database::{Database, SqliteDatabase},
    platform::lamprey,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use twilight_model::id::Id;
use uuid::Uuid;

#[tokio::test]
async fn recording_either_mapping_leaves_both_cursors_to_the_consumers() -> anyhow::Result<()> {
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
    let id = PortalId::new();
    sqlx::query("INSERT INTO portal (id) VALUES (?)")
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    let before = lamprey::MessageId::from(Uuid::from_u128(100));
    db.portal_update_lamprey_last_id(id, before).await?;
    db.portal_update_discord_last_id(id, Id::new(100)).await?;

    for (source_platform, discord_id) in [(Platform::Discord, 200), (Platform::Lamprey, 300)] {
        let message_id = MessageId::new();
        db.message_create(
            id,
            Message {
                id: message_id,
                portal_id: id,
                source_platform,
                lamprey_message_id: Some(lamprey::MessageId::from(Uuid::now_v7())),
                discord_message_id: Some(Id::new(discord_id)),
                attachments: vec![],
            },
        )
        .await?;
        assert!(db.message_get(message_id).await?.is_some());
        let cursors: (String, String) =
            sqlx::query_as("SELECT lamprey_last_id, discord_last_id FROM portal WHERE id = ?")
                .bind(id.to_string())
                .fetch_one(&pool)
                .await?;
        assert_eq!(cursors, (before.to_string(), "100".to_owned()));
    }
    Ok(())
}
