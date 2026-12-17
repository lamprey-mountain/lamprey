use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalOutcome};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, MessageSync, RedexId, UserId};
use futures::FutureExt;
use http::Request;
use lamprey_script::engine::ExecutionEvent;
use lamprey_script::{
    Engine, Error as ScriptError, ExecutionHandle, Executor, Limits, RedexSnapshot,
    Result as ScriptResult,
};
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::yield_now;
use tokio::time::{advance, pause, sleep, timeout};

use super::deploy_delete_tests::seed_redex_and_valid_deploy;
use super::eval::{EvalWatchState, STOP_CONFIRM_TIMEOUT};
use super::tests::{
    BlockingTriggerExecutor, ControlledHandle, ImmediateHttpExecutor, MockEvalStore, MockHandle,
    test_config,
};
use super::{RedexStreamEvent, ServiceRedexes};
use crate::globals::Globals;

struct FailingSpawnExecutor;

#[async_trait]
impl Executor for FailingSpawnExecutor {
    async fn spawn(
        &self,
        _input: EvalInput,
        _eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        Err(ScriptError::Other("injected spawn failure".to_string()))
    }
}

struct UnresponsiveStopExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    started: Arc<Notify>,
    release: Arc<Notify>,
    terminal_on_release: EvalOutcome,
}

#[async_trait]
impl Executor for UnresponsiveStopExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(16);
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
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let terminal = self.terminal_on_release;
        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Started));
            started.notify_one();
            release.notified().await;
            let _ = tx.send(Arc::new(ExecutionEvent::Finished(terminal)));
            let _ = term_tx.send(terminal);
        });
        Ok(Box::new(MockHandle::new(eval, rx, term_rx)))
    }
}

#[tokio::test]
async fn failed_spawn_transitions_eval_to_terminal_and_emits_single_notification() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let mut sub = srv.subscribe_redex(redex_id);

    let err = srv
        .spawn_loaded(
            channel_id,
            redex_id,
            deploy_id,
            Box::new(FailingSpawnExecutor),
            EvalInput::Extraction,
        )
        .await;
    assert!(
        err.is_err(),
        "spawn_loaded should propagate executor spawn error"
    );

    let eval_id = {
        let evals = store.evals.lock().unwrap();
        assert_eq!(evals.len(), 1);
        *evals.keys().next().unwrap()
    };

    let persisted = store.get(eval_id).expect("eval persisted");
    assert_eq!(
        persisted.outcome(),
        Some(EvalOutcome::Crashed),
        "failed spawn must transition persisted eval to Crashed, got {:?}",
        persisted.result
    );
    assert!(
        persisted.started_at.is_none(),
        "failed spawn must leave started_at unset"
    );
    assert!(
        !srv.handles.contains_key(&eval_id),
        "failed spawn must not leave handle registered"
    );

    // Expect EvalCreate followed by exactly one terminal EvalUpdate
    let first = sub.recv().await.expect("EvalCreate notification");
    assert!(matches!(first, RedexStreamEvent::EvalCreate { eval } if eval.id == eval_id));

    let second = sub.recv().await.expect("terminal EvalUpdate notification");
    match second {
        RedexStreamEvent::EvalUpdate { eval } => {
            assert_eq!(eval.id, eval_id);
            assert!(eval.is_terminal());
            assert!(eval.started_at.is_none());
        }
        other => panic!("expected terminal EvalUpdate, got {other:?}"),
    }

    assert!(
        tokio::time::timeout(Duration::from_millis(50), sub.recv())
            .await
            .is_err(),
        "must emit exactly one terminal notification"
    );
}

#[tokio::test]
async fn stop_eval_persistence_failure_does_not_lose_finalization() {
    // Case A: stop_eval fails to persist Stopped, event loop still finalizes when executor exits
    {
        let owned = Globals::new_for_test(test_config());
        let store = Arc::new(MockEvalStore::default());
        let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

        let channel_id = ChannelId::new();
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();
        let mut sub = srv.subscribe_redex(redex_id);

        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let exec = Box::new(BlockingTriggerExecutor {
            redex_id,
            deploy_id,
            started: Arc::clone(&started),
            release,
            stopped: Arc::new(AtomicBool::new(false)),
            terminal_on_release: EvalOutcome::Succeeded,
        });

        let handle = srv
            .spawn_loaded(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
            .await
            .expect("spawn_loaded succeeds");
        let eval_id = handle.eval().id;

        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("executor active");

        // Fail the first Stopped persistence (from stop_eval), allow the event loop's retry
        *store.fail_next_stop_updates.lock().unwrap() = 1;
        let stop_res = srv.stop_eval(redex_id, eval_id).await;
        assert!(
            stop_res.is_err(),
            "stop_eval should propagate persistence error"
        );

        // Event loop must still finalize the eval as Stopped
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(RedexStreamEvent::EvalUpdate { eval }) = sub.recv().await {
                    if eval.id == eval_id && eval.is_terminal() {
                        break;
                    }
                }
            }
        })
        .await
        .expect("event loop must finalize eval even after stop_eval persistence failure");

        let persisted = store.get(eval_id).expect("eval persisted");
        assert_eq!(persisted.outcome(), Some(EvalOutcome::Killed));
        assert!(persisted.started_at.is_some());
    }

    // Case B: unresponsive executor times out stop_eval without manufacturing Stopped; handle stays owned until completion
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
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        let exec = Box::new(UnresponsiveStopExecutor {
            redex_id,
            deploy_id,
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            terminal_on_release: EvalOutcome::Killed,
        });
        let handle = srv
            .spawn_loaded(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
            .await
            .expect("spawn_loaded succeeds");
        let eval_id = handle.eval().id;

        timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("executor active");

        pause();
        let srv_stop = Arc::clone(&srv);
        let stop_task = tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });
        for _ in 0..4 {
            yield_now().await;
        }
        advance(STOP_CONFIRM_TIMEOUT + Duration::from_millis(10)).await;

        let err = stop_task
            .await
            .expect("stop_task join")
            .expect_err("unresponsive worker must fail stop_eval with timeout");
        assert!(
            err.to_string().contains("timed out"),
            "expected timeout error, got {err}"
        );
        assert!(
            srv.handles.contains_key(&eval_id),
            "handle must remain owned until executor terminates"
        );
        let still_running = store.get(eval_id).expect("eval persisted");
        assert!(
            !still_running.is_terminal(),
            "timeout must not manufacture Killed, got {:?}",
            still_running.result
        );

        let srv_retry = Arc::clone(&srv);
        let retry_task = tokio::spawn(async move { srv_retry.stop_eval(redex_id, eval_id).await });
        for _ in 0..4 {
            yield_now().await;
        }
        release.notify_one();

        retry_task
            .await
            .expect("retry join")
            .expect("retry stop_eval succeeds once executor finishes");
        let persisted = store.get(eval_id).expect("eval persisted");
        assert_eq!(persisted.outcome(), Some(EvalOutcome::Killed));
        assert!(!srv.handles.contains_key(&eval_id));
    }
}

#[tokio::test]
async fn http_response_delivers_while_active_broadcast_stalls() {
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

    let executor = Box::new(ImmediateHttpExecutor {
        redex_id,
        deploy_id,
        status: 200,
        body: Bytes::from_static(b"delivered-despite-active-stall"),
    });
    let req = Request::builder()
        .method("GET")
        .uri("/stalled")
        .body(Bytes::new())
        .unwrap();

    let mut caller_handle = srv
        .spawn_loaded(
            channel_id,
            redex_id,
            deploy_id,
            executor,
            EvalInput::Http { request: req },
        )
        .await
        .expect("spawn_loaded succeeds");

    let eval_id = caller_handle.eval().id;

    // Wait until the Active broadcast is actively stalled behind our barrier
    tokio::time::timeout(Duration::from_secs(2), active_entered.notified())
        .await
        .expect("Active room broadcast should start");

    // Caller must receive HttpResponse BEFORE we release the Active broadcast barrier
    let response = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            match caller_handle.poll().await {
                Ok(ev) => {
                    if let ExecutionEvent::HttpResponse(res) = &*ev {
                        return (res.status().as_u16(), res.body().clone());
                    }
                }
                Err(ScriptError::BroadcastLagged(_)) => continue,
                Err(err) => panic!("poll ended before HttpResponse: {err}"),
            }
        }
    })
    .await
    .expect("HttpResponse must deliver promptly while Active room broadcast is stalled");

    assert_eq!(
        response,
        (200, Bytes::from_static(b"delivered-despite-active-stall"))
    );

    // Now release the Active broadcast barrier and confirm persistence still finishes cleanly
    active_release.notify_one();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(RedexStreamEvent::EvalUpdate { eval }) = sub.recv().await {
                if eval.id == eval_id && eval.is_terminal() {
                    break;
                }
            }
        }
    })
    .await
    .expect("persistence worker must finish and emit terminal EvalUpdate after barrier release");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Succeeded));
    match persisted.input {
        EvalInputSummary::Http { request } => {
            assert_eq!(request.response_status, 200);
            assert_eq!(
                request.response_headers.get("x-fast").map(String::as_str),
                Some("yes")
            );
        }
        other => panic!("expected Http input summary, got {other:?}"),
    }
}

struct ImmediateExitExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
}

#[async_trait]
impl Executor for ImmediateExitExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(16);
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            started_at: None,
            result: None,
            input: input.into(),
        });
        let _ = tx.send(Arc::new(ExecutionEvent::Started));
        let _ = tx.send(Arc::new(ExecutionEvent::Finished(EvalOutcome::Succeeded)));
        drop(tx);
        Ok(Box::new(MockHandle::completed(
            eval,
            rx,
            EvalOutcome::Succeeded,
        )))
    }
}

struct EarlyCloseExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
}

#[async_trait]
impl Executor for EarlyCloseExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(16);
        let eval = Arc::new(Eval {
            id: eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: Time::now_utc(),
            started_at: None,
            result: None,
            input: input.into(),
        });
        let _ = tx.send(Arc::new(ExecutionEvent::Started));
        // Drop sender without emitting a terminal status event
        drop(tx);
        Ok(Box::new(MockHandle::dropped_without_terminal(eval, rx)))
    }
}

#[tokio::test]
async fn blocking_trigger_fails_when_exited_write_fails() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    // Active succeeds, ONLY Exited fails persistently
    *store.fail_next_exited_updates.lock().unwrap() = usize::MAX;
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let user_id = UserId::new();

    let res = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            Box::new(ImmediateExitExecutor {
                redex_id,
                deploy_id,
            }),
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "job".to_string(),
            },
        )
        .await;

    assert!(
        res.is_err(),
        "blocking trigger must not return Ok(Active) when Exited persistence fails, got: {res:?}"
    );
}

#[tokio::test]
async fn blocking_trigger_recovers_when_transient_exited_write_succeeds_on_retry() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    // Fail the first Exited write, allow retry to succeed
    *store.fail_next_exited_updates.lock().unwrap() = 1;
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let user_id = UserId::new();

    let eval = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            Box::new(ImmediateExitExecutor {
                redex_id,
                deploy_id,
            }),
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "job".to_string(),
            },
        )
        .await
        .expect("transient Exited write failure should recover on retry");

    assert_eq!(eval.outcome(), Some(EvalOutcome::Succeeded));
    let persisted = store.get(eval.id).expect("eval persisted");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Succeeded));
}

#[tokio::test]
async fn blocking_trigger_fails_and_finalizes_row_on_early_stream_close() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let user_id = UserId::new();

    let res = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            Box::new(EarlyCloseExecutor {
                redex_id,
                deploy_id,
            }),
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "job".to_string(),
            },
        )
        .await;

    assert!(
        res.is_err(),
        "blocking trigger must fail when event stream closes without a terminal event, got: {res:?}"
    );

    let persisted = {
        let evals = store.evals.lock().unwrap();
        assert_eq!(evals.len(), 1);
        evals.values().next().unwrap().clone()
    };
    assert_eq!(
        persisted.outcome(),
        Some(EvalOutcome::Crashed),
        "early stream close must not leave row stranded in Active, got {:?}",
        persisted.result
    );
}

#[tokio::test]
async fn failed_spawn_propagates_crashed_persistence_error() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    *store.fail_next_crashed_updates.lock().unwrap() = usize::MAX;
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let err = srv
        .spawn_loaded(
            ChannelId::new(),
            RedexId::new(),
            DeployId::new(),
            Box::new(FailingSpawnExecutor),
            EvalInput::Extraction,
        )
        .await
        .err()
        .expect("spawn_loaded must fail");

    let msg = err.to_string();
    assert!(
        msg.contains("persist Crashed"),
        "spawn error followed by failed Crashed write must not suppress persistence error, got: {msg}"
    );
}

struct DelayedStopExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    started: Arc<Notify>,
    stopped: Arc<AtomicBool>,
    stop_delay: Option<Duration>,
    release: Arc<Notify>,
}

#[async_trait]
impl Executor for DelayedStopExecutor {
    async fn spawn(
        &self,
        input: EvalInput,
        eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        let (tx, rx) = broadcast::channel(16);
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
        let started = Arc::clone(&self.started);
        let stop_notify = Arc::new(Notify::new());
        let stop_notify_task = Arc::clone(&stop_notify);
        let release = Arc::clone(&self.release);
        let stop_delay = self.stop_delay;

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Started));
            started.notify_one();
            let outcome = match stop_delay {
                Some(delay) => {
                    stop_notify_task.notified().await;
                    if !delay.is_zero() {
                        sleep(delay).await;
                    }
                    EvalOutcome::Killed
                }
                None => {
                    release.notified().await;
                    EvalOutcome::Succeeded
                }
            };
            let _ = tx.send(Arc::new(ExecutionEvent::Finished(outcome)));
            let _ = term_tx.send(outcome);
        });

        Ok(Box::new(ControlledHandle {
            eval,
            stopped: Arc::clone(&self.stopped),
            stop_notify,
            events: rx,
            term_recv: term_rx.shared(),
        }))
    }
}

#[tokio::test]
async fn stop_times_out_on_caller_side_while_owner_blocked_in_active_barrier() {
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
    let (channel_id, redex_id, deploy_id) = (ChannelId::new(), RedexId::new(), DeployId::new());
    let mut sub = srv.subscribe_redex(redex_id);

    let stopped = Arc::new(AtomicBool::new(false));
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id,
        deploy_id,
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        stopped: Arc::clone(&stopped),
        terminal_on_release: EvalOutcome::Succeeded,
    });

    let (handle, mut eval_rx) = srv
        .spawn_loaded_watched(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
        .await
        .expect("spawn_loaded_watched succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(2), active_entered.notified())
        .await
        .expect("owner paused inside Active post-commit barrier");

    pause();

    let srv_stop = Arc::clone(&srv);
    let stop_task = tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });
    for _ in 0..8 {
        yield_now().await;
    }
    assert!(stopped.load(Ordering::SeqCst), "executor stop signaled");

    // Executor already acked termination, but persistence owner is blocked in Active update.
    // Caller-side deadline must fire before Active gate opens.
    advance(STOP_CONFIRM_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..8 {
        yield_now().await;
    }
    assert!(
        stop_task.is_finished(),
        "stop_eval must time out on caller side before Active gate opens"
    );

    let stop_err = stop_task
        .await
        .expect("stop_task join")
        .expect_err("stop_eval must return unconfirmed timeout error");
    assert!(stop_err.to_string().contains("timed out"), "got {stop_err}");
    assert!(srv.handles.contains_key(&eval_id));
    assert!(matches!(
        store
            .get(eval_id)
            .map(|e| (e.started_at.is_some(), e.result)),
        Some((true, None))
    ));

    // Release Active gate -> owner completes independently with one terminal publication.
    active_release.notify_one();

    let watch_eval = loop {
        {
            let cur = eval_rx.borrow_and_update();
            if let EvalWatchState::Snapshot(eval) = &*cur
                && eval.is_terminal()
            {
                break eval.clone();
            }
        }
        eval_rx.changed().await.expect("watch observes Stopped");
    };
    assert_eq!(watch_eval.outcome(), Some(EvalOutcome::Killed));

    for _ in 0..16 {
        if !srv.handles.contains_key(&eval_id) {
            break;
        }
        yield_now().await;
    }
    assert!(!srv.handles.contains_key(&eval_id));

    let persisted = store.get(eval_id).expect("persisted eval");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Killed));
    assert_eq!(persisted.result, watch_eval.result);

    let mut stream_terminals = Vec::new();
    while let Ok(Ok(ev)) = timeout(Duration::from_millis(20), sub.recv()).await {
        if let RedexStreamEvent::EvalUpdate { eval } = ev
            && eval.id == eval_id
            && let Some(outcome) = eval.outcome()
        {
            stream_terminals.push(outcome);
        }
    }
    assert_eq!(stream_terminals, vec![EvalOutcome::Killed]);

    let room_terminals: Vec<_> = store
        .room_messages
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, msg)| match msg {
            MessageSync::ScriptRunUpdate { run, .. } if run.id == eval_id => run.outcome(),
            _ => None,
        })
        .collect();
    assert_eq!(room_terminals, vec![EvalOutcome::Killed]);
}

#[tokio::test]
async fn batch_stop_signals_all_targets_and_shares_single_deadline() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        None,
        store.clone(),
    ));
    let (redex, deploy) = seed_redex_and_valid_deploy(&store, UserId::new());

    let mut ids = Vec::new();
    let mut started_signals = Vec::new();
    let mut stopped_flags = Vec::new();
    let release_stuck = Arc::new(Notify::new());

    for stop_delay in [Some(Duration::ZERO), Some(Duration::from_secs(3)), None] {
        let started = Arc::new(Notify::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let h = srv
            .spawn_loaded(
                redex.channel_id,
                redex.id,
                deploy.id,
                Box::new(DelayedStopExecutor {
                    redex_id: redex.id,
                    deploy_id: deploy.id,
                    started: Arc::clone(&started),
                    stopped: Arc::clone(&stopped),
                    stop_delay,
                    release: Arc::clone(&release_stuck),
                }),
                EvalInput::Extraction,
            )
            .await
            .expect("spawn_loaded");
        ids.push(h.eval().id);
        started_signals.push(started);
        stopped_flags.push(stopped);
    }
    let [fast_id, slow_id, stuck_id] = [ids[0], ids[1], ids[2]];

    timeout(Duration::from_secs(2), async {
        for s in &started_signals {
            s.notified().await;
        }
        loop {
            if ids.iter().all(|id| {
                store
                    .get(*id)
                    .is_some_and(|e| e.started_at.is_some() && !e.is_terminal())
            }) {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("all three evals reached Active");

    pause();

    let srv_del = Arc::clone(&srv);
    let del_task =
        tokio::spawn(async move { srv_del.delete_deploy(redex.id, deploy.id, true).await });
    for _ in 0..16 {
        if stopped_flags.iter().all(|s| s.load(Ordering::SeqCst))
            && !srv.handles.contains_key(&fast_id)
        {
            break;
        }
        yield_now().await;
    }

    assert!(
        stopped_flags.iter().all(|s| s.load(Ordering::SeqCst)),
        "batch stop must signal all targets before waiting"
    );
    assert!(matches!(
        store.get(fast_id).and_then(|e| e.outcome()),
        Some(EvalOutcome::Killed)
    ));

    // 3.05s: slow target finishes, stuck target still running -> batch still waiting.
    advance(Duration::from_millis(3050)).await;
    for _ in 0..16 {
        if !srv.handles.contains_key(&slow_id) {
            break;
        }
        yield_now().await;
    }
    assert!(matches!(
        store.get(slow_id).and_then(|e| e.outcome()),
        Some(EvalOutcome::Killed)
    ));
    assert!(!del_task.is_finished());

    // +2s (5.05s total): single shared 5s deadline expires instead of granting 5s per target.
    advance(Duration::from_secs(2)).await;
    for _ in 0..16 {
        yield_now().await;
    }
    assert!(
        del_task.is_finished(),
        "batch stop must expire at the single shared 5s deadline"
    );

    let del_err = del_task
        .await
        .expect("delete_deploy join")
        .expect_err("stuck target must fail force-delete with timeout");
    assert!(del_err.to_string().contains("timed out"), "got {del_err}");
    assert!(srv.handles.contains_key(&stuck_id));

    release_stuck.notify_one();
    for _ in 0..32 {
        if !srv.handles.contains_key(&stuck_id) {
            break;
        }
        yield_now().await;
    }
    assert!(!srv.handles.contains_key(&stuck_id));
    assert!(matches!(
        store.get(stuck_id).and_then(|e| e.outcome()),
        Some(EvalOutcome::Succeeded)
    ));
}

#[tokio::test]
async fn js_log_burst_persists_started_at_for_completed_eval() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let engine = Engine::new(Limits::strict()).unwrap();
    let script = r#"
        export default { name: "burst-logger" };

        export function register(ctl) {
            ctl.onTrigger().id("burst").run(() => {
                for (let i = 0; i < 1500; i++) {
                    log.info("burst-" + i);
                }
            });
        }
    "#;
    let exec = engine
        .load_js(
            redex_id,
            deploy_id,
            RedexSnapshot::single_file("index.js", script),
        )
        .await
        .expect("load_js succeeds");

    let handle = srv
        .spawn_loaded(
            ChannelId::new(),
            redex_id,
            deploy_id,
            exec,
            EvalInput::Manual {
                id: "burst".to_string(),
                user_id: UserId::new(),
            },
        )
        .await
        .expect("spawn_loaded succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(5), async {
        loop {
            if store.get(eval_id).is_some_and(|e| e.is_terminal())
                && !srv.handles.contains_key(&eval_id)
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("eval finishes and cleans up");

    let eval = store.get(eval_id).expect("eval stored");
    assert!(
        eval.started_at.is_some(),
        "started_at must be persisted even after >1024 synchronous logs"
    );
    assert_eq!(eval.outcome(), Some(EvalOutcome::Succeeded));
}
