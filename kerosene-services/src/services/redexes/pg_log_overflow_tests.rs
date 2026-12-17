use std::collections::HashMap;
use std::env;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::v1::types::redex::{
    Deploy, Eval, EvalInput, EvalInputSummary, EvalLogEntry, EvalLogLevel, EvalLogSource,
    EvalOutcome, Redex, RedexFormat, RedexMetadata, RedexStatus,
};
use common::v1::types::repo::{RepoKind, RepoOwner};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DeployId, EvalId, MessageSync, PaginationDirection,
    PaginationQuery, RedexId, RepoId, RoomId, UserId,
};
use futures::FutureExt;
use futures::future::Shared;
use lamprey_backend_data_postgres::DbRepoCreate;
use lamprey_backend_data_postgres::data::Database;
use lamprey_backend_data_postgres::data::postgres::PostgresPool;
use lamprey_script::engine::{ExecutionEvent, ScriptExtracted};
use lamprey_script::{
    Error as ScriptError, ExecutionHandle, Executor, RedexSnapshot, Result as ScriptResult,
};
use sqlx::PgPool;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::yield_now;
use tokio::time::timeout;

use super::eval::{EvalStore, EvalWatchState, MAX_PENDING_LOG_ENTRIES};
use super::tests::test_config;
use super::{RedexStreamEvent, ServiceRedexes};
use crate::globals::Globals;
use crate::prelude::*;

struct PostgresOverflowStore {
    db: PostgresPool,
    first_batch_held: AtomicBool,
    first_batch_entered: Arc<Notify>,
    first_batch_release: Arc<Notify>,
    inserted_count: AtomicUsize,
    inserted_notify: Arc<Notify>,
}

#[async_trait]
impl EvalStore for PostgresOverflowStore {
    async fn get_redex(&self, redex_id: RedexId) -> Result<Option<Redex>> {
        let mut rd = self.db.begin_read().await?;
        rd.script_get(redex_id).await
    }

    async fn delete_redex(&self, redex_id: RedexId) -> Result<()> {
        let mut tx = self.db.begin().await?;
        tx.script_delete(redex_id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>> {
        let mut rd = self.db.begin_read().await?;
        rd.script_deploy_get(redex_id, deploy_id).await
    }

    async fn get_latest_valid_deploy(&self, redex_id: RedexId) -> Result<Option<Deploy>> {
        let mut rd = self.db.begin_read().await?;
        rd.script_deploy_get_latest_valid(redex_id).await
    }

    async fn create_deploy(&self, deploy: &Deploy) -> Result<()> {
        let mut tx = self.db.begin().await?;
        tx.script_deploy_create(deploy).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn delete_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let mut tx = self.db.begin().await?;
        tx.script_deploy_delete(redex_id, deploy_id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn ensure_deploy_live(
        &self,
        _redex_id: RedexId,
        _deploy_id: DeployId,
        _manual_trigger: bool,
    ) -> Result<()> {
        Ok(())
    }

    async fn load_snapshot_for_change(
        &self,
        _srv: &ServiceRedexes,
        _repo_id: RepoId,
        _change_id: ChangeId,
        _format: RedexFormat,
    ) -> Result<RedexSnapshot> {
        Err(Error::NotFound)
    }

    async fn create_eval(&self, eval: &Eval) -> Result<()> {
        let mut tx = self.db.begin().await?;
        tx.script_run_create(eval).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_eval(&self, eval_id: EvalId) -> Result<Option<Eval>> {
        let mut rd = self.db.begin_read().await?;
        rd.script_run_get(eval_id).await
    }

    async fn mark_started(&self, eval_id: EvalId) -> Result<Option<Time>> {
        let mut tx = self.db.begin().await?;
        let started_at = tx.script_run_mark_started(eval_id).await?;
        tx.commit().await?;
        Ok(started_at)
    }

    async fn finish_eval(&self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        let updated = tx.script_run_finish(eval_id, outcome).await?;
        tx.commit().await?;
        Ok(updated)
    }

    async fn update_input(&self, eval_id: EvalId, input: &EvalInputSummary) -> Result<()> {
        let mut tx = self.db.begin().await?;
        tx.script_run_update_input(eval_id, input).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn insert_logs(&self, eval_id: EvalId, entries: &[EvalLogEntry]) -> Result<()> {
        if !self.first_batch_held.swap(true, Ordering::AcqRel) {
            self.first_batch_entered.notify_one();
            self.first_batch_release.notified().await;
        }
        let mut tx = self.db.begin().await?;
        tx.script_log_insert_batch(eval_id, entries).await?;
        tx.commit().await?;
        self.inserted_count
            .fetch_add(entries.len(), Ordering::AcqRel);
        self.inserted_notify.notify_waiters();
        Ok(())
    }

    async fn broadcast_room(&self, _channel_id: ChannelId, _msg: MessageSync) {}
    async fn broadcast_redex_update(&self, _redex_id: RedexId) {}
}

struct PollCountHandle {
    eval: Arc<Eval>,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
    term_recv: Shared<oneshot::Receiver<EvalOutcome>>,
    poll_calls: Arc<AtomicUsize>,
    poll_notify: Arc<Notify>,
}

#[async_trait]
impl ExecutionHandle for PollCountHandle {
    fn eval(&self) -> &Eval {
        &self.eval
    }

    fn stop(&self) {}

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        self.poll_calls.fetch_add(1, Ordering::AcqRel);
        self.poll_notify.notify_waiters();
        self.events.recv().await.map_err(|e| match e {
            RecvError::Lagged(skipped) => ScriptError::BroadcastLagged(skipped),
            RecvError::Closed => ScriptError::BroadcastRecv(e.to_string()),
        })
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        Ok(ScriptExtracted {
            metadata: RedexMetadata::new("pg-overflow".to_string()),
            inputs: vec![],
        })
    }

    async fn terminated(&self) -> ScriptResult<EvalOutcome> {
        self.term_recv
            .clone()
            .await
            .map_err(|e| ScriptError::OneshotRecv(e.to_string()))
    }

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(Self {
            eval: Arc::clone(&self.eval),
            events: self.events.resubscribe(),
            term_recv: self.term_recv.clone(),
            poll_calls: Arc::clone(&self.poll_calls),
            poll_notify: Arc::clone(&self.poll_notify),
        })
    }
}

struct OverflowTestExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    store: Arc<PostgresOverflowStore>,
    poll_calls: Arc<AtomicUsize>,
    poll_notify: Arc<Notify>,
    initial_batch_size: usize,
}

fn build_log(redex_id: RedexId, seq: usize) -> EvalLogEntry {
    EvalLogEntry {
        id: 0,
        created_at: Time::now_utc(),
        level: EvalLogLevel::Info,
        source: EvalLogSource::Redex {
            redex_id,
            trace_id: None,
            target: None,
            line: None,
            column: None,
        },
        content: format!("payload-{seq}"),
        attributes: Default::default(),
    }
}

#[async_trait]
impl Executor for OverflowTestExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(4096);
        let (term_tx, term_rx) = oneshot::channel();
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            started_at: None,
            result: None,
            input: input.into(),
        });

        let redex_id = self.redex_id;
        let store = Arc::clone(&self.store);
        let poll_calls = Arc::clone(&self.poll_calls);
        let poll_notify = Arc::clone(&self.poll_notify);
        let initial_batch = self.initial_batch_size;

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Started));

            // 1. Trigger the first batch flush so the persistence writer pauses at the barrier.
            for seq in 0..initial_batch {
                let _ = tx.send(Arc::new(ExecutionEvent::Log(build_log(redex_id, seq))));
            }
            store.first_batch_entered.notified().await;

            // 2. Fill the bounded queue to capacity and emit one extra entry N that overflows.
            let dropped_seq = initial_batch + MAX_PENDING_LOG_ENTRIES;
            for seq in initial_batch..=dropped_seq {
                let _ = tx.send(Arc::new(ExecutionEvent::Log(build_log(redex_id, seq))));
                if seq % 128 == 0 {
                    yield_now().await;
                }
            }

            // Wait until the reader has looped past dropped_seq and entered poll() again,
            // guaranteeing BoundedLogQueue::push(dropped_seq) already executed and dropped N.
            // Poll calls so far: 1 (Active) + (dropped_seq + 1) logs + 1 (next poll).
            let target_polls = 1 + (dropped_seq + 1) + 1;
            while poll_calls.load(Ordering::Acquire) < target_polls {
                poll_notify.notified().await;
            }

            // 3. Release writer and wait for the queued entries (0..dropped_seq) to drain into Postgres.
            store.first_batch_release.notify_one();
            while store.inserted_count.load(Ordering::Acquire) < dropped_seq {
                store.inserted_notify.notified().await;
            }

            // 4. Admit entry N+1 after drain and finish Exited.
            let accepted_after_overflow = dropped_seq + 1;
            let _ = tx.send(Arc::new(ExecutionEvent::Log(build_log(
                redex_id,
                accepted_after_overflow,
            ))));
            let _ = tx.send(Arc::new(ExecutionEvent::Finished(EvalOutcome::Succeeded)));
            let _ = term_tx.send(EvalOutcome::Succeeded);
        });

        Ok(Box::new(PollCountHandle {
            eval,
            events: rx,
            term_recv: term_rx.shared(),
            poll_calls: Arc::clone(&self.poll_calls),
            poll_notify: Arc::clone(&self.poll_notify),
        }))
    }
}

#[tokio::test]
async fn bounded_overflow_preserves_live_id_for_first_accepted_entry_in_postgres() {
    let Ok(url) = env::var("TEST_DATABASE_URL") else {
        return;
    };

    let pool = PgPool::connect(&url)
        .await
        .expect("connect to TEST_DATABASE_URL");
    let db = PostgresPool::new(pool.clone());

    let user_id = UserId::new();
    let room_id = RoomId::new();
    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let repo_id = RepoId::new();
    let bookmark_id = BookmarkId::new();
    let deploy_id = DeployId::new();

    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled, bot, system)
         VALUES ($1, $1, 'pg-overflow-tester', false, false, false, false)",
    )
    .bind(*user_id)
    .execute(&pool)
    .await
    .expect("insert usr");

    sqlx::query(
        "INSERT INTO room (id, version_id, name, owner_id, public, type, security_require_mfa, security_require_sudo, afk_channel_timeout)
         VALUES ($1, $1, 'pg-overflow-room', NULL, false, 'Default', false, false, 300)",
    )
    .bind(*room_id)
    .execute(&pool)
    .await
    .expect("insert room");

    sqlx::query(
        "INSERT INTO channel (id, version_id, creator_id, room_id, name, type, locked, nsfw, invitable, locked_roles)
         VALUES ($1, $1, $2, $3, 'pg-overflow-chan', 'Text'::channel_type, false, false, true, '{}')",
    )
    .bind(*channel_id)
    .bind(*user_id)
    .bind(*room_id)
    .execute(&pool)
    .await
    .expect("insert channel");

    let shortname = format!("p{}", &redex_id.to_string().replace("-", "")[..11]);
    let mut tx = db.begin().await.expect("begin fixture tx");
    tx.script_create(
        redex_id,
        &shortname,
        channel_id,
        repo_id,
        RedexFormat::Javascript,
        user_id,
    )
    .await
    .expect("script_create");
    let (_, _, init_change) = tx
        .repo_create(DbRepoCreate {
            id: repo_id,
            kind: RepoKind::Files,
            owner: RepoOwner::Redex {
                channel_id,
                redex_id,
            },
            creator_id: user_id,
            default_bookmark_id: bookmark_id,
            default_bookmark_name: Some("production".to_string()),
        })
        .await
        .expect("repo_create");
    tx.script_deploy_create(&Deploy {
        id: deploy_id,
        redex_id,
        change_id: init_change.id,
        format: RedexFormat::Javascript,
        metadata: RedexMetadata::new("pg-overflow".to_string()),
        status: RedexStatus::Valid,
        handlers: vec![],
        creator_id: user_id,
        created_at: Time::now_utc(),
        deleted_at: None,
    })
    .await
    .expect("script_deploy_create");
    tx.commit().await.expect("commit fixture tx");

    let store = Arc::new(PostgresOverflowStore {
        db: PostgresPool::new(pool.clone()),
        first_batch_held: AtomicBool::new(false),
        first_batch_entered: Arc::new(Notify::new()),
        first_batch_release: Arc::new(Notify::new()),
        inserted_count: AtomicUsize::new(0),
        inserted_notify: Arc::new(Notify::new()),
    });

    let owned = Globals::new_for_test(test_config());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());
    let mut sub = srv.subscribe_redex(redex_id);

    // Collect live stream entries continuously so we can compare Postgres history against live IDs.
    let live_by_id: Arc<Mutex<HashMap<u64, String>>> = Arc::new(Mutex::new(HashMap::new()));
    let live_collector = Arc::clone(&live_by_id);
    let collector_task = tokio::spawn(async move {
        loop {
            match sub.recv().await {
                Ok(RedexStreamEvent::LogCreate { entry, .. }) => {
                    live_collector
                        .lock()
                        .unwrap()
                        .insert(entry.id, entry.content);
                }
                Ok(RedexStreamEvent::EvalUpdate { eval }) if eval.is_terminal() => break,
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    let initial_batch_size = 64usize;
    let dropped_id = (initial_batch_size + MAX_PENDING_LOG_ENTRIES) as u64;
    let accepted_after_overflow_id = dropped_id + 1;

    let exec = Box::new(OverflowTestExecutor {
        redex_id,
        deploy_id,
        store: Arc::clone(&store),
        poll_calls: Arc::new(AtomicUsize::new(0)),
        poll_notify: Arc::new(Notify::new()),
        initial_batch_size,
    });

    let (handle, mut eval_rx) = srv
        .spawn_loaded_watched(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
        .await
        .expect("spawn_loaded_watched succeeds");
    let eval_id = handle.eval().id;

    // Wait for eval completion in real PostgreSQL.
    timeout(Duration::from_secs(10), async {
        loop {
            {
                let cur = eval_rx.borrow_and_update();
                if let EvalWatchState::Snapshot(eval) = &*cur
                    && eval.is_terminal()
                {
                    assert_eq!(eval.outcome(), Some(EvalOutcome::Succeeded));
                    assert!(eval.started_at.is_some());
                    break;
                }
            }
            eval_rx.changed().await.expect("watch update");
        }
    })
    .await
    .expect("eval completed in Postgres");

    let _ = timeout(Duration::from_secs(2), collector_task).await;

    // Read full history back from real PostgreSQL via script_log_list pagination.
    let mut persisted_by_id: HashMap<u64, String> = HashMap::new();
    let mut cursor: Option<u64> = None;
    loop {
        let mut rd = db.begin_read().await.expect("begin_read");
        let page = rd
            .script_log_list(
                eval_id,
                PaginationQuery {
                    from: cursor,
                    to: None,
                    dir: Some(PaginationDirection::F),
                    limit: Some(500),
                },
            )
            .await
            .expect("script_log_list");
        for entry in &page.items {
            persisted_by_id.insert(entry.id, entry.content.clone());
        }
        if !page.has_more || page.items.is_empty() {
            break;
        }
        cursor = page.items.last().map(|e| e.id);
    }

    assert_eq!(
        persisted_by_id.len(),
        initial_batch_size + MAX_PENDING_LOG_ENTRIES + 1,
        "expected initial batch + full queue + 1 accepted post-overflow entry"
    );
    assert!(
        !persisted_by_id.contains_key(&dropped_id),
        "dropped live entry {dropped_id} must be absent from Postgres history"
    );
    assert_eq!(
        persisted_by_id
            .get(&accepted_after_overflow_id)
            .map(String::as_str),
        Some(format!("payload-{accepted_after_overflow_id}").as_str()),
        "first accepted entry after overflow must keep live ID {accepted_after_overflow_id} and matching payload"
    );

    let live_map = live_by_id.lock().unwrap();
    if let Some(live_payload) = live_map.get(&accepted_after_overflow_id) {
        assert_eq!(
            persisted_by_id.get(&accepted_after_overflow_id),
            Some(live_payload),
            "persisted payload for live ID {accepted_after_overflow_id} must match live stream payload"
        );
    }
    for (id, persisted_payload) in &persisted_by_id {
        assert_eq!(persisted_payload, &format!("payload-{id}"));
    }
}
