use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalStatus};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, RedexId, UserId};
use http::Request;
use lamprey_script::engine::ExecutionEvent;
use lamprey_script::{Error as ScriptError, ExecutionHandle, Executor, Result as ScriptResult};
use tokio::sync::{Notify, broadcast};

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

struct SilentStopExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    _keep_tx: Mutex<Vec<broadcast::Sender<Arc<ExecutionEvent>>>>,
}

#[async_trait]
impl Executor for SilentStopExecutor {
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
        self._keep_tx.lock().unwrap().push(tx);
        Ok(Box::new(MockHandle { eval, events: rx }))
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

    // Case B: stop_eval fails to persist while executor stays alive; handle stays retryable
    {
        let owned = Globals::new_for_test(test_config());
        let store = Arc::new(MockEvalStore::default());
        let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

        let channel_id = ChannelId::new();
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();

        let exec = Box::new(SilentStopExecutor {
            redex_id,
            deploy_id,
            _keep_tx: Mutex::new(Vec::new()),
        });
        let handle = srv
            .spawn_loaded(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
            .await
            .expect("spawn_loaded succeeds");
        let eval_id = handle.eval().id;

        *store.fail_next_stop_updates.lock().unwrap() = 1;
        assert!(
            srv.stop_eval(redex_id, eval_id).await.is_err(),
            "first stop_eval fails on injected DB error"
        );
        assert!(
            srv.handles.contains_key(&eval_id),
            "handle must not be dropped before stop persistence succeeds"
        );

        // Retry once DB recovers: must succeed instead of returning NotFound
        srv.stop_eval(redex_id, eval_id)
            .await
            .expect("retry stop_eval must succeed");
        let persisted = store.get(eval_id).expect("eval persisted");
        assert!(matches!(persisted.status, EvalStatus::Stopped));
        assert!(persisted.stopped_at.is_some());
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
        Ok(Box::new(MockHandle { eval, events: rx }))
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
        Ok(Box::new(MockHandle { eval, events: rx }))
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
