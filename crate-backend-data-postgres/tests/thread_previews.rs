use common::v1::types::{ChannelId, MessageId, MessageType, PaginationQuery, UserId};
use lamprey_backend_data_postgres::{Data, DataMessage, DataThreadMember, Postgres};
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
async fn posts_and_activity_are_separate_and_previews_are_scoped()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    let mut tx = pool.begin().await?;
    let users: Vec<Uuid> = (0..11).map(|_| Uuid::now_v7()).collect();
    let thread = ChannelId::new();
    let other = ChannelId::new();
    let empty = ChannelId::new();
    let author: UserId = users[0].into();
    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled)
        SELECT id, id, 'tester', false, false FROM unnest($1::uuid[]) AS u(id)",
    )
    .bind(&users)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO channel (id, version_id, creator_id, type, locked, nsfw, invitable)
        SELECT id, id, $2, 'ThreadForum2', false, false, false FROM unnest($1::uuid[]) AS c(id)",
    )
    .bind(&[*thread, *other, *empty])
    .bind(*author)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO thread_member (channel_id, user_id, membership, joined_at)
        SELECT $1, id, 'Join', now() FROM unnest($2::uuid[]) AS u(id)",
    )
    .bind(*thread)
    .bind(&users[..10])
    .execute(&mut *tx)
    .await?;

    let mut last = MessageId::new();
    // Author 1 is the most active joined member. Author 10 left, but their
    // messages still count and their latest message is still visible.
    for (i, (kind, who)) in [
        ("ThreadInitial", 0),
        ("DefaultMarkdown", 1),
        ("DefaultMarkdown", 1),
        ("DefaultMarkdown", 2),
        ("DefaultMarkdown", 10),
        ("ChannelTagged", 0),
        ("DefaultMarkdown", 0),
        ("DefaultMarkdown", 0),
        ("DefaultMarkdown", 0),
        ("ChannelTagged", 0),
        ("ThreadInitial", 0),
        ("DefaultMarkdown", 1),
    ]
    .into_iter()
    .enumerate()
    {
        let id = match i {
            0 => *thread,
            10 => *other,
            _ => Uuid::now_v7(),
        };
        if i == 4 {
            last = id.into()
        }
        sqlx::query("INSERT INTO message (id, channel_id, author_id, latest_version_id, created_at, removed_at, deleted_at, ephemeral)
            VALUES ($1, $2, $3, $1, now(), CASE WHEN $4 THEN now() END, CASE WHEN $5 THEN now() END, $6)")
            .bind(id).bind(if i >= 10 { *other } else { *thread }).bind(users[who])
            .bind(i == 6 || i == 9 || i == 10).bind(i == 7).bind(i == 8).execute(&mut *tx).await?;
        sqlx::query(r#"INSERT INTO message_version (version_id, message_id, author_id, type, created_at, metadata)
            VALUES ($1, $1, $2, $3::text::message_type, now(), CASE WHEN $3 = 'ChannelTagged' THEN '{"tags_added":[],"tags_removed":[]}'::jsonb END)"#)
            .bind(id).bind(users[who]).bind(kind).execute(&mut *tx).await?;
    }
    let mut db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    let summaries = db.thread_info(&[thread, other, empty]).await?;
    let info = &summaries[&thread];
    assert_eq!(info.message_count, 5);
    assert_eq!(info.first_message_id, Some((*thread).into()));
    assert_eq!(info.last_message_id, Some(last));
    assert_eq!(info.preview_members.len(), 8);
    let participants: Vec<_> = info.preview_members.iter().map(|m| *m.user_id).collect();
    assert_eq!(&participants[..3], &[users[1], users[2], users[0]]);
    assert!(!participants.contains(&users[10]));
    assert_eq!(db.thread_joined_users(&[thread, other]).await?.len(), 10);
    assert_eq!(summaries[&empty].message_count, 0);
    assert!(summaries[&empty].first_message_id.is_none());
    assert_eq!(summaries[&other].message_count, 1);
    assert!(summaries[&other].first_message_id.is_none());
    assert!(summaries[&other].last_message_id.is_some());
    let previews = db
        .thread_messages(&[
            (other, last),
            (other, (*other).into()),
            (thread, (*thread).into()),
        ])
        .await?;
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].id, (*thread).into());
    let activity = db
        .message_list_activity(
            thread,
            author,
            PaginationQuery {
                from: None,
                to: None,
                dir: None,
                limit: Some(10),
            },
        )
        .await?;
    assert_eq!(activity.total, 1);
    assert_eq!(activity.items.len(), 1);
    assert!(matches!(
        activity.items[0].latest_version.message_type,
        MessageType::ChannelTagged(_)
    ));
    Box::new(db).rollback().await?;
    Ok(())
}
