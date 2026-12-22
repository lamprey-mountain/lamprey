use common::v1::types::error::ErrorCode;
use common::v1::types::{ChannelId, ChannelPatch, RoomId, UserId};
use lamprey_backend_data_postgres::data::DataChannel;
use lamprey_backend_data_postgres::{
    Data, DbChannelCreate, DbChannelType, Error, MAX_CHANNEL_COUNT, MAX_THREAD_COUNT, Postgres,
};
use sqlx::PgPool;
use uuid::Uuid;

fn create(room: RoomId, user: UserId, ty: DbChannelType) -> DbChannelCreate {
    DbChannelCreate {
        room_id: Some(*room),
        creator_id: user,
        ty,
        name: Some("test".into()),
        owner_id: None,
        description: None,
        auto_name: None,
        auto_description: None,
        url: None,
        icon: None,
        nsfw: false,
        bitrate: None,
        user_limit: None,
        parent_id: None,
        invitable: false,
        auto_archive_duration: None,
        default_auto_archive_duration: None,
        slowmode_thread: None,
        slowmode_message: None,
        default_slowmode_message: None,
        locked: false,
        tags: None,
    }
}

async fn fixture(url: &str) -> Result<(Postgres, RoomId, UserId), sqlx::Error> {
    let pool = PgPool::connect(url).await?;
    let mut tx = pool.begin().await?;
    let user = UserId::new();
    let room = RoomId::new();
    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled)
         VALUES ($1, $1, 'tester', false, false)",
    )
    .bind(*user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO room (id, version_id, name, public, type, security_require_mfa,
                           security_require_sudo, afk_channel_timeout)
         VALUES ($1, $1, 'test', false, 'Default', false, false, 0)",
    )
    .bind(*room)
    .execute(&mut *tx)
    .await?;
    // Leave one regular channel slot and one thread slot. All thread variants
    // must share that slot; archived and deleted rows must not consume it.
    for (count, ty) in [
        (MAX_CHANNEL_COUNT - 1, DbChannelType::Text),
        (MAX_THREAD_COUNT - 4, DbChannelType::ThreadPublic),
        (1, DbChannelType::ThreadPrivate),
        (1, DbChannelType::ThreadForum2),
        (1, DbChannelType::DocumentComment),
    ] {
        let ids: Vec<_> = (0..count).map(|_| Uuid::now_v7()).collect();
        sqlx::query(
            "INSERT INTO channel (id, version_id, room_id, creator_id, type, locked, nsfw, invitable)
             SELECT id, id, $2, $3, $4, false, false, false FROM unnest($1::uuid[]) AS c(id)",
        )
        .bind(&ids)
        .bind(*room)
        .bind(*user)
        .bind(ty)
        .execute(&mut *tx)
        .await?;
    }
    let db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    Ok((db, room, user))
}

fn full(err: Error, code: ErrorCode) {
    let Error::ApiError(err) = err else {
        panic!("{err}")
    };
    assert_eq!(err.code, code);
    assert_eq!(err.code.status().as_u16(), 400);
    assert_eq!(err.message, format!("{code} (max 1024)"));
}

#[tokio::test]
async fn active_limits_are_independent_on_create_unarchive_and_restore()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let (mut db, room, user) = fixture(&url).await?;
    let channel = || create(room, user, DbChannelType::Forum);
    let thread = || create(room, user, DbChannelType::ThreadPrivate);
    let archive = |archived| ChannelPatch {
        archived: Some(archived),
        ..Default::default()
    };
    let forum = db.channel_create(channel()).await?;
    full(
        db.channel_create(channel()).await.unwrap_err(),
        ErrorCode::TooManyChannels,
    );
    let first = db.channel_create(thread()).await?;
    full(
        db.channel_create(thread()).await.unwrap_err(),
        ErrorCode::TooManyThreads,
    );
    db.channel_update(first, archive(true)).await?;
    db.channel_delete(first).await?;
    let second = ChannelId::new();
    db.channel_create_with_id(second, thread()).await?;
    // Restoring an archived thread needs no slot until it is unarchived.
    db.channel_undelete(first).await?;
    full(
        db.channel_update(first, archive(false)).await.unwrap_err(),
        ErrorCode::TooManyThreads,
    );
    db.channel_delete(second).await?;
    db.channel_update(first, archive(false)).await?;
    full(
        db.channel_undelete(second).await.unwrap_err(),
        ErrorCode::TooManyThreads,
    );
    db.channel_delete(forum).await?;
    db.channel_undelete(forum).await?;
    Box::new(db).rollback().await?;
    Ok(())
}

#[tokio::test]
async fn full_room_archives_one_least_recently_active_thread_and_unpins_it()
-> Result<(), Box<dyn std::error::Error>> {
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let (mut db, room, user) = fixture(&url).await?;
    let parent = db
        .channel_create(create(room, user, DbChannelType::Forum2))
        .await?;
    let mut pinned = create(room, user, DbChannelType::ThreadForum2);
    pinned.parent_id = Some(*parent);
    let victim = db.channel_create(pinned).await?;
    let tx = db.txn.as_mut().unwrap();
    sqlx::query("UPDATE channel SET last_activity_at = now() - interval '1 day' WHERE id = $1")
        .bind(*victim)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE channel SET pinned_thread_ids = ARRAY[$2::uuid] WHERE id = $1")
        .bind(*parent)
        .bind(*victim)
        .execute(&mut **tx)
        .await?;

    // unarchiving refreshes last_activity_at, even if the last message is old
    let toggle = |archived| ChannelPatch {
        archived: Some(archived),
        ..Default::default()
    };
    db.channel_update(victim, toggle(true)).await?;
    db.channel_update(victim, toggle(false)).await?;
    full(
        db.channel_create(create(room, user, DbChannelType::ThreadPrivate))
            .await
            .unwrap_err(),
        ErrorCode::TooManyThreads,
    );
    let tx = db.txn.as_mut().unwrap();
    sqlx::query("UPDATE channel SET last_activity_at = now() - interval '6 minutes' WHERE id = $1")
        .bind(*victim)
        .execute(&mut **tx)
        .await?;

    // Force a duplicate-key failure after choosing a victim. Rolling the
    // failed creation back must restore both the active thread and its pin.
    sqlx::query("SAVEPOINT before_create")
        .execute(&mut **tx)
        .await?;
    assert!(matches!(
        db.channel_create_with_id(parent, create(room, user, DbChannelType::ThreadPublic)).await,
        Err(Error::Sqlx(sqlx::Error::Database(err))) if err.is_unique_violation()
    ));
    sqlx::query("ROLLBACK TO before_create")
        .execute(&mut **db.txn.as_mut().unwrap())
        .await?;
    assert!(!db.channel_get(victim).await?.is_archived());
    assert_eq!(
        db.channel_get(parent).await?.pinned_thread_ids,
        vec![victim]
    );

    let new = ChannelId::new();
    let archived = db
        .channel_create_with_id(new, create(room, user, DbChannelType::ThreadPublic))
        .await?;
    assert_eq!(archived, Some(victim));
    assert!(db.channel_get(victim).await?.is_archived());
    assert!(!db.channel_get(new).await?.is_archived());
    let forum = db.channel_get(parent).await?;
    assert!(!forum.is_archived());
    assert!(forum.pinned_thread_ids.is_empty());
    full(
        db.channel_update(victim, toggle(false)).await.unwrap_err(),
        ErrorCode::TooManyThreads,
    );
    Box::new(db).rollback().await?;
    Ok(())
}
