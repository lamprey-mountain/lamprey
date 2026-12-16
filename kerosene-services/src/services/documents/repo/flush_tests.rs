use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::repo::{Change, ChangeSource};
use common::v1::types::util::Time;
use common::v1::types::{BookmarkId, ChangeId, RepoId};
use kerosene_core::config::Config;
use tokio::sync::{Barrier, Notify};

use super::{FlushBookmarkResult, classify_bookmark_lookup};
use crate::globals::Globals;
use crate::prelude::Error;

fn test_config() -> Config {
    serde_json::from_value(serde_json::json!({
        "database_url": "postgres://postgres:postgres@127.0.0.1:5432/lamprey",
        "rust_log": "info",
        "api_url": "https://api.example.com/",
        "cdn_url": "https://cdn.example.com/",
        "html_url": "https://app.example.com/",
        "blobs": { "type": "fs", "data_dir": "/tmp" },
        "oauth_provider": {},
        "http": { "contact": "admin@example.com" },
        "smtp": {
            "username": "system@example.com",
            "password": "secret",
            "host": "mail.example.com",
            "from": "system@example.com"
        }
    }))
    .expect("valid test config")
}

fn make_change(repo_id: RepoId, id: ChangeId, parent: Option<ChangeId>) -> Change {
    Change {
        id,
        repo_id,
        parents: parent.into_iter().collect(),
        source: ChangeSource::Manual,
        authors: vec![],
        creator_id: None,
        summary: None,
        auto_summary: None,
        description: None,
        auto_description: None,
        stat_added: 0,
        stat_removed: 0,
        entrypoint_id: None,
        created_at: Time::now_utc(),
    }
}

#[tokio::test]
async fn clean_flush_preserves_locked_head_against_intervening_commit() {
    let owned = Globals::new_for_test(test_config());
    let globals = owned.handle();
    let services = globals.services();

    let repo_id = RepoId::new();
    let bookmark_id = BookmarkId::new();
    let head_v1 = ChangeId::new();
    let head_v2 = ChangeId::new();

    // Shared mutable head simulating the bookmark row in storage
    let live_head = Arc::new(Mutex::new(head_v1));
    let writer_entered_lock = Arc::new(AtomicBool::new(false));
    let flush_locked_barrier = Arc::new(Barrier::new(2));
    let release_clean_flush = Arc::new(Notify::new());
    let writer_committed = Arc::new(Notify::new());

    // Task 1: clean deploy flush observes head_v1 under the per-bookmark flush lock
    let srv1 = Arc::clone(&services);
    let live_head1 = Arc::clone(&live_head);
    let writer_entered1 = Arc::clone(&writer_entered_lock);
    let barrier1 = Arc::clone(&flush_locked_barrier);
    let release1 = Arc::clone(&release_clean_flush);
    let writer_committed1 = Arc::clone(&writer_committed);

    let clean_flush_task = tokio::spawn(async move {
        let flush_res = srv1.documents
            .run_under_flush_lock(bookmark_id, || async move {
                let observed = *live_head1.lock().unwrap();
                // Synchronize with the intervening writer while still holding the flush lock
                barrier1.wait().await;
                // Wait until the writer has been spawned and is contending on the same flush lock
                release1.notified().await;
                assert!(
                    !writer_entered1.load(Ordering::Acquire),
                    "intervening writer must not enter critical section while clean flush holds lock"
                );
                Ok(FlushBookmarkResult::Clean(make_change(
                    repo_id, observed, None,
                )))
            })
            .await
            .expect("clean flush succeeds");

        // Force the worst-case interleaving: wait until the intervening writer has committed
        // head_v2 BEFORE the deploy caller consumes the flush result
        writer_committed1.notified().await;
        flush_res
    });

    // Task 2: intervening writer tries to advance bookmark head from head_v1 -> head_v2
    let srv2 = Arc::clone(&services);
    let live_head2 = Arc::clone(&live_head);
    let writer_entered2 = Arc::clone(&writer_entered_lock);
    let barrier2 = Arc::clone(&flush_locked_barrier);
    let release2 = Arc::clone(&release_clean_flush);
    let writer_committed2 = Arc::clone(&writer_committed);

    let writer_task = tokio::spawn(async move {
        // Wait until Task 1 holds the per-bookmark flush lock
        barrier2.wait().await;

        let lock_fut = srv2
            .documents
            .run_under_flush_lock(bookmark_id, || async move {
                writer_entered2.store(true, Ordering::Release);
                let mut head = live_head2.lock().unwrap();
                let prev = *head;
                *head = head_v2;
                Ok(FlushBookmarkResult::Flushed(make_change(
                    repo_id,
                    head_v2,
                    Some(prev),
                )))
            });
        tokio::pin!(lock_fut);

        // Poll writer once so it registers on the flush lock queue, then release Task 1
        let polled = futures::poll!(&mut lock_fut);
        assert!(
            polled.is_pending(),
            "intervening writer must block on the bookmark flush lock"
        );
        release2.notify_one();

        let res = lock_fut.await.expect("writer flush succeeds");
        writer_committed2.notify_one();
        res
    });

    let (clean_res, writer_res) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(clean_flush_task, writer_task)
    })
    .await
    .expect("barrier test must complete without deadlock");

    let clean_res = clean_res.expect("clean task joined");
    let writer_res = writer_res.expect("writer task joined");

    // Storage head has already moved to head_v2 (what an unlocked reread would have grabbed!)
    assert_eq!(*live_head.lock().unwrap(), head_v2);

    // Clean flush captured the exact locked head_v1 instead of rereading unlocked head_v2
    assert!(matches!(clean_res, FlushBookmarkResult::Clean(_)));
    assert_eq!(clean_res.head_id(), Some(head_v1));

    // Intervening writer committed head_v2 cleanly afterwards
    assert!(matches!(writer_res, FlushBookmarkResult::Flushed(_)));
    assert_eq!(writer_res.head_id(), Some(head_v2));
}

#[test]
fn classify_bookmark_lookup_maps_only_absence_and_propagates_storage_errors() {
    assert_eq!(
        classify_bookmark_lookup(Ok(42_u32)).expect("present bookmark succeeds"),
        Some(42)
    );
    assert_eq!(
        classify_bookmark_lookup::<u32>(Err(Error::NotFound)).expect("NotFound maps to Missing"),
        None
    );
    assert_eq!(
        classify_bookmark_lookup::<u32>(Err(Error::ApiError(ApiError::from_code(
            ErrorCode::UnknownBookmark
        ))))
        .expect("UnknownBookmark maps to Missing"),
        None
    );

    let db_err = classify_bookmark_lookup::<u32>(Err(Error::Internal(
        "database pool timed out".to_string(),
    )))
    .expect_err("storage error must propagate instead of mapping to Missing");
    assert!(matches!(db_err, Error::Internal(msg) if msg.contains("database pool timed out")));

    let other_api_err = classify_bookmark_lookup::<u32>(Err(Error::ApiError(ApiError::from_code(
        ErrorCode::UnknownRepo,
    ))))
    .expect_err("non-bookmark API errors must propagate");
    assert!(matches!(
        other_api_err,
        Error::ApiError(api) if api.code == ErrorCode::UnknownRepo
    ));
}
