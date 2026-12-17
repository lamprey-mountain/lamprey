use std::mem::discriminant;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{
    Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalLogEntry, EvalLogLevel, EvalLogSource,
    EvalStatus, Redex, RedexFormat, RedexMetadata,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use futures::FutureExt;
use http::{Request, Response};
use lamprey_script::engine::{ExecutionEvent, ScriptExtracted};
use lamprey_script::{Error as ScriptError, ExecutionHandle, Executor, Result as ScriptResult};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use super::eval::{MAX_PENDING_LOG_BYTES, MAX_PENDING_LOG_ENTRIES};
use super::tests::{ControlledHandle, MockEvalStore, MockHandle, test_config};
use super::{RedexStreamEvent, RedexSubscription, ServiceRedexes};
use crate::globals::Globals;

struct NotifyingStopExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    started: Arc<Notify>,
    release: Arc<Notify>,
    stop_called: Arc<Notify>,
    terminal_on_release: EvalStatus,
    ignore_stop: bool,
}

struct NotifyingStopHandle {
    inner: ControlledHandle,
    stop_called: Arc<Notify>,
}

#[async_trait]
impl ExecutionHandle for NotifyingStopHandle {
    fn eval(&self) -> &Eval {
        self.inner.eval()
    }

    fn stop(&self) {
        self.inner.stop();
        self.stop_called.notify_waiters();
    }

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        self.inner.poll().await
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        Ok(ScriptExtracted {
            metadata: RedexMetadata::new("notifying".to_string()),
            inputs: vec![],
        })
    }

    async fn terminated(&self) -> ScriptResult<EvalStatus> {
        self.inner.terminated().await
    }

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(Self {
            inner: ControlledHandle {
                eval: Arc::clone(&self.inner.eval),
                stopped: Arc::clone(&self.inner.stopped),
                stop_notify: Arc::clone(&self.inner.stop_notify),
                events: self.inner.events.resubscribe(),
                term_recv: self.inner.term_recv.clone(),
            },
            stop_called: Arc::clone(&self.stop_called),
        })
    }
}

#[async_trait]
impl Executor for NotifyingStopExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(32);
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let stop_notify = Arc::new(Notify::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let stop_notify_task = Arc::clone(&stop_notify);
        let terminal = self.terminal_on_release.clone();
        let ignore_stop = self.ignore_stop;
        let (term_tx, term_rx) = oneshot::channel();

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
            started.notify_one();
            let final_status = if ignore_stop {
                release.notified().await;
                terminal
            } else {
                tokio::select! {
                    _ = stop_notify_task.notified() => EvalStatus::Stopped,
                    _ = release.notified() => terminal,
                }
            };
            let _ = tx.send(Arc::new(ExecutionEvent::Status(final_status.clone())));
            let _ = term_tx.send(final_status);
        });

        Ok(Box::new(NotifyingStopHandle {
            inner: ControlledHandle {
                eval,
                stopped,
                stop_notify,
                events: rx,
                term_recv: term_rx.shared(),
            },
            stop_called: Arc::clone(&self.stop_called),
        }))
    }
}

fn collect_room_eval_statuses(store: &MockEvalStore, eval_id: EvalId) -> Vec<EvalStatus> {
    store
        .room_messages
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, msg)| match msg {
            MessageSync::ScriptRunCreate { run, .. } | MessageSync::ScriptRunUpdate { run, .. }
                if run.id == eval_id =>
            {
                Some(run.status.clone())
            }
            _ => None,
        })
        .collect()
}

async fn drain_stream_eval_statuses(
    sub: &mut RedexSubscription,
    eval_id: EvalId,
) -> Vec<EvalStatus> {
    let mut statuses = Vec::new();
    while let Ok(res) = timeout(Duration::from_millis(40), sub.recv()).await {
        match res {
            Ok(RedexStreamEvent::EvalCreate { eval } | RedexStreamEvent::EvalUpdate { eval })
                if eval.id == eval_id =>
            {
                statuses.push(eval.status);
            }
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => break,
        }
    }
    statuses
}

fn status_eq(a: &EvalStatus, b: &EvalStatus) -> bool {
    discriminant(a) == discriminant(b)
}

fn assert_strict_monotonic_statuses(
    label: &str,
    statuses: &[EvalStatus],
    expected_terminal: &EvalStatus,
) {
    assert!(
        !statuses.is_empty(),
        "{label} must record at least one status event"
    );
    let mut saw_terminal = false;
    for status in statuses {
        assert!(
            !saw_terminal,
            "{label} emitted event {status:?} after terminal event in sequence {statuses:?}"
        );
        if status.is_terminal() {
            saw_terminal = true;
            assert!(
                status_eq(status, expected_terminal),
                "{label} terminal status mismatch: got {status:?}, expected {expected_terminal:?} in {statuses:?}"
            );
        }
    }
    assert!(
        saw_terminal,
        "{label} never reached terminal status {expected_terminal:?}, saw {statuses:?}"
    );
}

#[tokio::test]
async fn room_create_barrier_never_delivers_creating_after_stopped() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let create_entered = Arc::new(Notify::new());
    let create_release = Arc::new(Notify::new());
    *store.create_broadcast_gate.lock().unwrap() =
        Some((Arc::clone(&create_entered), Arc::clone(&create_release)));

    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        None,
        store.clone(),
    ));

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let mut sub = srv.subscribe_redex(redex_id);

    let stop_called = Arc::new(Notify::new());
    let exec = Box::new(NotifyingStopExecutor {
        redex_id,
        deploy_id,
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        stop_called: Arc::clone(&stop_called),
        terminal_on_release: EvalStatus::Exited,
        ignore_stop: false,
    });

    let eval = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            exec,
            UserId::new(),
            EvalCreateManual {
                run_async: true,
                trigger_id: "job".to_string(),
            },
        )
        .await
        .expect("async trigger returns immediately");
    assert!(matches!(eval.status, EvalStatus::Creating));

    timeout(Duration::from_secs(2), create_entered.notified())
        .await
        .expect("ScriptRunCreate room broadcast held at barrier");

    let stop_wait = stop_called.notified();
    let srv_stop = Arc::clone(&srv);
    let eval_id = eval.id;
    let stop_task = tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });

    timeout(Duration::from_secs(2), stop_wait)
        .await
        .expect("stop_eval must request runtime interruption immediately while Create is held");
    yield_now().await;

    assert!(
        collect_room_eval_statuses(&store, eval_id).is_empty(),
        "room must not receive Stopped ahead of held ScriptRunCreate"
    );

    create_release.notify_one();

    timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("stop_eval completes once Create releases")
        .expect("stop_task join")
        .expect("stop_eval succeeds");

    let room_statuses = collect_room_eval_statuses(&store, eval_id);
    assert!(matches!(room_statuses.first(), Some(EvalStatus::Creating)));
    assert_strict_monotonic_statuses("room", &room_statuses, &EvalStatus::Stopped);

    let stream_statuses = drain_stream_eval_statuses(&mut sub, eval_id).await;
    assert!(matches!(
        stream_statuses.first(),
        Some(EvalStatus::Creating)
    ));
    assert_strict_monotonic_statuses("stream", &stream_statuses, &EvalStatus::Stopped);

    let persisted = store.get(eval_id).expect("persisted eval");
    assert!(matches!(persisted.status, EvalStatus::Stopped));
    assert!(persisted.stopped_at.is_some());
}

#[tokio::test]
async fn active_commit_barrier_never_overwrites_stopped_with_active() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let active_entered = Arc::new(Notify::new());
    let active_release = Arc::new(Notify::new());
    *store.active_post_commit_gate.lock().unwrap() =
        Some((Arc::clone(&active_entered), Arc::clone(&active_release)));

    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        None,
        store.clone(),
    ));

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let mut sub = srv.subscribe_redex(redex_id);

    let stop_called = Arc::new(Notify::new());
    let exec = Box::new(NotifyingStopExecutor {
        redex_id,
        deploy_id,
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        stop_called: Arc::clone(&stop_called),
        terminal_on_release: EvalStatus::Exited,
        ignore_stop: false,
    });

    let srv_trigger = Arc::clone(&srv);
    let trigger_task = tokio::spawn(async move {
        srv_trigger
            .trigger_loaded(
                channel_id,
                redex_id,
                deploy_id,
                exec,
                UserId::new(),
                EvalCreateManual {
                    run_async: false,
                    trigger_id: "job".to_string(),
                },
            )
            .await
    });

    timeout(Duration::from_secs(2), active_entered.notified())
        .await
        .expect("Active status committed in DB and paused before returning to worker");

    let eval_id = {
        let evals = store.evals.lock().unwrap();
        assert_eq!(evals.len(), 1);
        let row = evals.values().next().unwrap();
        assert!(matches!(row.status, EvalStatus::Active));
        row.id
    };

    let stop_wait = stop_called.notified();
    let srv_stop = Arc::clone(&srv);
    let stop_task = tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });

    timeout(Duration::from_secs(2), stop_wait)
        .await
        .expect("stop_eval requests runtime stop while Active write is paused");
    yield_now().await;

    active_release.notify_one();

    timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("stop_eval completes")
        .expect("stop_task join")
        .expect("stop_eval succeeds");

    let blocking_eval = timeout(Duration::from_secs(2), trigger_task)
        .await
        .expect("blocking trigger completes")
        .expect("trigger_task join")
        .expect("blocking trigger returns terminal eval");

    assert_eq!(blocking_eval.id, eval_id);
    assert!(matches!(blocking_eval.status, EvalStatus::Stopped));
    assert!(blocking_eval.stopped_at.is_some());

    let persisted = store.get(eval_id).expect("persisted eval");
    assert!(matches!(persisted.status, EvalStatus::Stopped));
    assert_eq!(persisted.stopped_at, blocking_eval.stopped_at);

    let stream_statuses = drain_stream_eval_statuses(&mut sub, eval_id).await;
    assert_strict_monotonic_statuses("stream", &stream_statuses, &EvalStatus::Stopped);

    let room_statuses = collect_room_eval_statuses(&store, eval_id);
    assert_strict_monotonic_statuses("room", &room_statuses, &EvalStatus::Stopped);
}

#[tokio::test]
async fn stop_request_preserves_completed_exited_and_crashed_outcomes() {
    for expected_outcome in [EvalStatus::Exited, EvalStatus::Crashed] {
        // Schedule A: handler already emitted terminal outcome while Active broadcast is held.
        {
            let owned = Globals::new_for_test(test_config());
            let store = Arc::new(MockEvalStore::default());
            let active_entered = Arc::new(Notify::new());
            let active_release = Arc::new(Notify::new());
            *store.active_broadcast_gate.lock().unwrap() =
                Some((Arc::clone(&active_entered), Arc::clone(&active_release)));

            let srv = Arc::new(ServiceRedexes::new_with_store(
                owned.handle(),
                None,
                store.clone(),
            ));

            let channel_id = ChannelId::new();
            let redex_id = RedexId::new();
            let deploy_id = DeployId::new();
            let mut sub = srv.subscribe_redex(redex_id);

            let release_handler = Arc::new(Notify::new());
            let stop_called = Arc::new(Notify::new());
            let exec = Box::new(NotifyingStopExecutor {
                redex_id,
                deploy_id,
                started: Arc::new(Notify::new()),
                release: Arc::clone(&release_handler),
                stop_called: Arc::clone(&stop_called),
                terminal_on_release: expected_outcome.clone(),
                ignore_stop: false,
            });

            let mut handle = srv
                .spawn_loaded(
                    channel_id,
                    redex_id,
                    deploy_id,
                    exec,
                    EvalInput::Manual {
                        id: "job".to_string(),
                        user_id: UserId::new(),
                    },
                )
                .await
                .expect("spawn_loaded succeeds");
            let eval_id = handle.eval().id;

            timeout(Duration::from_secs(2), active_entered.notified())
                .await
                .expect("Active room broadcast held");

            // Let handler complete naturally before stop_eval is issued.
            release_handler.notify_one();
            timeout(Duration::from_secs(2), async {
                loop {
                    if let Ok(ev) = handle.poll().await
                        && let ExecutionEvent::Status(st) = &*ev
                        && status_eq(st, &expected_outcome)
                    {
                        break;
                    }
                }
            })
            .await
            .expect("fast reader observed natural handler completion");

            let stop_wait = stop_called.notified();
            let srv_stop = Arc::clone(&srv);
            let stop_task =
                tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });

            timeout(Duration::from_secs(2), stop_wait)
                .await
                .expect("stop_eval requested stop while worker still held in handles");

            active_release.notify_one();

            timeout(Duration::from_secs(2), stop_task)
                .await
                .expect("stop_eval finishes")
                .expect("stop_task join")
                .expect("stop_eval returns Ok once eval reaches terminal state");

            let persisted = store.get(eval_id).expect("persisted eval");
            assert!(
                status_eq(&persisted.status, &expected_outcome),
                "already-completed handler outcome must not be relabeled Stopped: got {:?}, expected {expected_outcome:?}",
                persisted.status
            );
            assert!(persisted.stopped_at.is_some());

            let stream_statuses = drain_stream_eval_statuses(&mut sub, eval_id).await;
            assert_strict_monotonic_statuses("stream", &stream_statuses, &expected_outcome);

            let room_statuses = collect_room_eval_statuses(&store, eval_id);
            assert_strict_monotonic_statuses("room", &room_statuses, &expected_outcome);
        }

        // Schedule B: handler finishes on its return path right after stop() is requested.
        {
            let owned = Globals::new_for_test(test_config());
            let store = Arc::new(MockEvalStore::default());
            let srv = Arc::new(ServiceRedexes::new_with_store(
                owned.handle(),
                None,
                store.clone(),
            ));

            let channel_id = ChannelId::new();
            let redex_id = RedexId::new();
            let deploy_id = DeployId::new();
            let mut sub = srv.subscribe_redex(redex_id);

            let started = Arc::new(Notify::new());
            let release_handler = Arc::new(Notify::new());
            let stop_called = Arc::new(Notify::new());
            let exec = Box::new(NotifyingStopExecutor {
                redex_id,
                deploy_id,
                started: Arc::clone(&started),
                release: Arc::clone(&release_handler),
                stop_called: Arc::clone(&stop_called),
                terminal_on_release: expected_outcome.clone(),
                ignore_stop: true,
            });

            let srv_trigger = Arc::clone(&srv);
            let trigger_task = tokio::spawn(async move {
                srv_trigger
                    .trigger_loaded(
                        channel_id,
                        redex_id,
                        deploy_id,
                        exec,
                        UserId::new(),
                        EvalCreateManual {
                            run_async: false,
                            trigger_id: "job".to_string(),
                        },
                    )
                    .await
            });

            timeout(Duration::from_secs(2), started.notified())
                .await
                .expect("handler active");
            let eval_id = *store.evals.lock().unwrap().keys().next().unwrap();

            let stop_wait = stop_called.notified();
            let srv_stop = Arc::clone(&srv);
            let stop_task =
                tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });

            timeout(Duration::from_secs(2), stop_wait)
                .await
                .expect("stop_eval requested stop");
            release_handler.notify_one();

            timeout(Duration::from_secs(2), stop_task)
                .await
                .expect("stop_eval finishes")
                .expect("stop_task join")
                .expect("stop_eval succeeds");

            let blocking_eval = timeout(Duration::from_secs(2), trigger_task)
                .await
                .expect("blocking trigger finishes")
                .expect("trigger_task join")
                .expect("blocking trigger returns real terminal outcome");

            assert!(status_eq(&blocking_eval.status, &expected_outcome));
            let persisted = store.get(eval_id).expect("persisted eval");
            assert!(status_eq(&persisted.status, &expected_outcome));
            assert_eq!(persisted.stopped_at, blocking_eval.stopped_at);

            let stream_statuses = drain_stream_eval_statuses(&mut sub, eval_id).await;
            assert_strict_monotonic_statuses("stream", &stream_statuses, &expected_outcome);

            let room_statuses = collect_room_eval_statuses(&store, eval_id);
            assert_strict_monotonic_statuses("room", &room_statuses, &expected_outcome);
        }
    }
}

struct LogFloodHttpExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    log_count: usize,
    payload_len: usize,
    body: Bytes,
}

#[async_trait]
impl Executor for LogFloodHttpExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(4096);
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let redex_id = self.redex_id;
        let log_count = self.log_count;
        let payload = "x".repeat(self.payload_len);
        let body = self.body.clone();
        let (term_tx, term_rx) = oneshot::channel();

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
            for idx in 0..log_count {
                let entry = EvalLogEntry {
                    id: idx as u64,
                    created_at: Time::now_utc(),
                    level: EvalLogLevel::Info,
                    source: EvalLogSource::Redex {
                        redex_id,
                        trace_id: None,
                        target: None,
                        line: None,
                        column: None,
                    },
                    content: format!("{idx}:{payload}"),
                    attributes: Default::default(),
                };
                let _ = tx.send(Arc::new(ExecutionEvent::Log(entry)));
                if idx % 256 == 0 {
                    yield_now().await;
                }
            }
            let response = Response::builder()
                .status(200)
                .header("x-overflow-safe", "true")
                .body(body)
                .unwrap();
            let _ = tx.send(Arc::new(ExecutionEvent::HttpResponse(response)));
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Exited)));
            let _ = term_tx.send(EvalStatus::Exited);
        });

        Ok(Box::new(MockHandle::new(eval, rx, term_rx)))
    }
}

#[tokio::test]
async fn bounded_log_buffer_overflow_keeps_http_fast_and_preserves_terminal_lifecycle() {
    // Case 1: Entry count cap overflow under stalled persistence.
    // Case 2: Byte budget cap overflow under stalled persistence.
    for (log_count, payload_len, expected_max_entries) in [
        (MAX_PENDING_LOG_ENTRIES + 512, 16, MAX_PENDING_LOG_ENTRIES),
        (128, (MAX_PENDING_LOG_BYTES / 16) + 128, 16),
    ] {
        let owned = Globals::new_for_test(test_config());
        let store = Arc::new(MockEvalStore::default());
        let active_entered = Arc::new(Notify::new());
        let active_release = Arc::new(Notify::new());
        *store.active_broadcast_gate.lock().unwrap() =
            Some((Arc::clone(&active_entered), Arc::clone(&active_release)));

        let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());
        let channel_id = ChannelId::new();
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();
        let mut sub = srv.subscribe_redex(redex_id);

        let req = Request::builder()
            .method("GET")
            .uri("/flood")
            .body(Bytes::new())
            .unwrap();
        let mut caller_handle = srv
            .spawn_loaded(
                channel_id,
                redex_id,
                deploy_id,
                Box::new(LogFloodHttpExecutor {
                    redex_id,
                    deploy_id,
                    log_count,
                    payload_len,
                    body: Bytes::from_static(b"http-survived-log-overflow"),
                }),
                EvalInput::Http { request: req },
            )
            .await
            .expect("spawn_loaded succeeds");
        let eval_id = caller_handle.eval().id;

        timeout(Duration::from_secs(2), active_entered.notified())
            .await
            .expect("persistence worker stalled on Active broadcast");

        // HttpResponse must arrive promptly while persistence is still stalled behind the barrier.
        let response = timeout(Duration::from_millis(500), async {
            loop {
                match caller_handle.poll().await {
                    Ok(ev) => {
                        if let ExecutionEvent::HttpResponse(res) = &*ev {
                            return (res.status().as_u16(), res.body().clone());
                        }
                    }
                    Err(ScriptError::BroadcastLagged(_)) => continue,
                    Err(err) => panic!("caller handle closed before HttpResponse: {err}"),
                }
            }
        })
        .await
        .expect("HttpResponse forwarding must not block on log overflow");

        assert_eq!(
            response,
            (200, Bytes::from_static(b"http-survived-log-overflow"))
        );

        active_release.notify_one();

        timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(RedexStreamEvent::EvalUpdate { eval }) = sub.recv().await
                    && eval.id == eval_id
                    && eval.status.is_terminal()
                {
                    break;
                }
            }
        })
        .await
        .expect("terminal lifecycle transition must still persist and publish");

        let persisted = store.get(eval_id).expect("persisted eval");
        assert!(matches!(persisted.status, EvalStatus::Exited));
        assert!(persisted.stopped_at.is_some());
        match persisted.input {
            EvalInputSummary::Http { request } => {
                assert_eq!(request.response_status, 200);
                assert_eq!(
                    request
                        .response_headers
                        .get("x-overflow-safe")
                        .map(String::as_str),
                    Some("true")
                );
            }
            other => panic!("expected Http summary, got {other:?}"),
        }

        let stored_logs = store.get_logs(eval_id);
        assert!(
            !stored_logs.is_empty() && stored_logs.len() <= expected_max_entries,
            "stored logs must be bounded by queue cap (got {}, max {})",
            stored_logs.len(),
            expected_max_entries
        );
        let stored_bytes: usize = stored_logs.iter().map(|l| l.content.len()).sum();
        assert!(
            stored_bytes <= MAX_PENDING_LOG_BYTES,
            "stored log payload bytes ({stored_bytes}) must not exceed MAX_PENDING_LOG_BYTES ({MAX_PENDING_LOG_BYTES})"
        );
    }
}

struct TrickleLogExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    finish: Arc<Notify>,
}

#[async_trait]
impl Executor for TrickleLogExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(64);
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let redex_id = self.redex_id;
        let finish = Arc::clone(&self.finish);
        let (term_tx, term_rx) = oneshot::channel();

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
            for idx in 0..5 {
                let entry = EvalLogEntry {
                    id: idx,
                    created_at: Time::now_utc(),
                    level: EvalLogLevel::Info,
                    source: EvalLogSource::Redex {
                        redex_id,
                        trace_id: None,
                        target: None,
                        line: None,
                        column: None,
                    },
                    content: format!("trickle-{idx}"),
                    attributes: Default::default(),
                };
                let _ = tx.send(Arc::new(ExecutionEvent::Log(entry)));
                let next_state = if idx % 2 == 0 {
                    EvalStatus::Sleeping
                } else {
                    EvalStatus::Waking
                };
                let _ = tx.send(Arc::new(ExecutionEvent::Status(next_state)));
                sleep(Duration::from_millis(25)).await;
            }
            finish.notified().await;
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Exited)));
            let _ = term_tx.send(EvalStatus::Exited);
        });

        Ok(Box::new(MockHandle::new(eval, rx, term_rx)))
    }
}

#[tokio::test]
async fn oldest_log_flush_timer_fires_under_continuous_event_activity() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let finish = Arc::new(Notify::new());

    let handle = srv
        .spawn_loaded(
            ChannelId::new(),
            redex_id,
            deploy_id,
            Box::new(TrickleLogExecutor {
                redex_id,
                deploy_id,
                finish: Arc::clone(&finish),
            }),
            EvalInput::Extraction,
        )
        .await
        .expect("spawn_loaded succeeds");
    let eval_id = handle.eval().id;

    // Events arrive every 25ms (< 100ms inactivity), so an inactivity timer would never fire,
    // whereas an oldest-log timer flushes once the first buffered log reaches 100ms of age.
    timeout(Duration::from_millis(400), async {
        loop {
            if !store.get_logs(eval_id).is_empty() {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("oldest buffered log must flush within 100ms budget despite continuous events");

    assert!(
        srv.handles.contains_key(&eval_id),
        "eval is still running when oldest-log timer flushes"
    );

    finish.notify_one();
}

#[tokio::test]
async fn delete_redex_persists_durable_stopped_rows_for_active_evals() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        None,
        store.clone(),
    ));

    let user_id = UserId::new();
    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    store.redexes.lock().unwrap().insert(
        redex_id,
        Redex {
            id: redex_id,
            channel_id,
            shortname: "delredex1234".to_string(),
            repo_id: RepoId::new(),
            default_bookmark_id: BookmarkId::new(),
            format: RedexFormat::Javascript,
            permissions: vec![],
            handlers: vec![],
            latest_deploy: None,
            creator_id: user_id,
            created_at: Time::now_utc(),
            deleted_at: None,
        },
    );

    let started = Arc::new(Notify::new());
    let exec = Box::new(NotifyingStopExecutor {
        redex_id,
        deploy_id,
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
        stop_called: Arc::new(Notify::new()),
        terminal_on_release: EvalStatus::Exited,
        ignore_stop: false,
    });

    let srv_trigger = Arc::clone(&srv);
    let trigger_task = tokio::spawn(async move {
        srv_trigger
            .trigger_loaded(
                channel_id,
                redex_id,
                deploy_id,
                exec,
                user_id,
                EvalCreateManual {
                    run_async: false,
                    trigger_id: "job".to_string(),
                },
            )
            .await
    });

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("eval active");

    srv.delete_redex(redex_id)
        .await
        .expect("delete_redex succeeds");

    let blocking_eval = timeout(Duration::from_secs(2), trigger_task)
        .await
        .expect("blocking trigger completes")
        .expect("join")
        .expect("blocking trigger returns durable terminal eval");

    assert!(matches!(blocking_eval.status, EvalStatus::Stopped));
    assert!(blocking_eval.stopped_at.is_some());

    let persisted = store.get(blocking_eval.id).expect("persisted eval");
    assert!(matches!(persisted.status, EvalStatus::Stopped));
    assert_eq!(persisted.stopped_at, blocking_eval.stopped_at);
}
