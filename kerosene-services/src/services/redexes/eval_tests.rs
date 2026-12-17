use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalStatus};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, RedexId, UserId};
use http::Request;
use lamprey_script::engine::ExecutionEvent;
use lamprey_script::{Error as ScriptError, ExecutionHandle, Executor, Result as ScriptResult};
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::yield_now;
use tokio::time::{advance, pause, timeout};

use super::eval::STOP_CONFIRM_TIMEOUT;
use super::tests::{
    BlockingTriggerExecutor, ImmediateHttpExecutor, MockEvalStore, MockHandle, test_config,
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
    terminal_on_release: EvalStatus,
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
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let terminal = self.terminal_on_release.clone();
        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
            started.notify_one();
            release.notified().await;
            let _ = tx.send(Arc::new(ExecutionEvent::Status(terminal.clone())));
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
    assert!(
        persisted.status.is_terminal(),
        "failed spawn must transition persisted eval to a terminal status, got {:?}",
        persisted.status
    );
    assert!(
        persisted.stopped_at.is_some(),
        "failed spawn must stamp stopped_at"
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
            assert!(eval.status.is_terminal());
            assert!(eval.stopped_at.is_some());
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
            terminal_on_release: EvalStatus::Exited,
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
                    if eval.id == eval_id && eval.status.is_terminal() {
                        break;
                    }
                }
            }
        })
        .await
        .expect("event loop must finalize eval even after stop_eval persistence failure");

        let persisted = store.get(eval_id).expect("eval persisted");
        assert!(matches!(persisted.status, EvalStatus::Stopped));
        assert!(persisted.stopped_at.is_some());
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
            terminal_on_release: EvalStatus::Stopped,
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
            !still_running.status.is_terminal(),
            "timeout must not manufacture Stopped, got {:?}",
            still_running.status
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
        assert!(matches!(persisted.status, EvalStatus::Stopped));
        assert!(persisted.stopped_at.is_some());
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
                if eval.id == eval_id && eval.status.is_terminal() {
                    break;
                }
            }
        }
    })
    .await
    .expect("persistence worker must finish and emit terminal EvalUpdate after barrier release");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert!(persisted.stopped_at.is_some());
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
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Exited)));
        drop(tx);
        Ok(Box::new(MockHandle::completed(
            eval,
            rx,
            EvalStatus::Exited,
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
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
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

    assert!(matches!(eval.status, EvalStatus::Exited));
    assert!(eval.stopped_at.is_some());
    let persisted = store.get(eval.id).expect("eval persisted");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert!(persisted.stopped_at.is_some());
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
    assert!(
        matches!(persisted.status, EvalStatus::Crashed),
        "early stream close must not leave row stranded in Active, got {:?}",
        persisted.status
    );
    assert!(persisted.stopped_at.is_some());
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
