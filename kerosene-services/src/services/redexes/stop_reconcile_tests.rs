use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use async_trait::async_trait;
use common::v1::types::redex::{Eval, EvalCreateManual, EvalInput, EvalStatus, RedexMetadata};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, MessageSync, RedexId, UserId};
use futures::FutureExt;
use futures::future::Shared;
use lamprey_script::engine::{ExecutionEvent, ScriptExtracted};
use lamprey_script::{Error as ScriptError, ExecutionHandle, Executor, Result as ScriptResult};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::yield_now;
use tokio::time::{advance, pause, timeout};

use super::deploy_delete_tests::seed_redex_and_valid_deploy;
use super::eval::{EvalWatchState, STOP_CONFIRM_TIMEOUT};
use super::tests::{BlockingTriggerExecutor, MockEvalStore, MockHandle, test_config};
use super::{RedexStreamEvent, RedexSubscription, ServiceRedexes};
use crate::globals::Globals;

struct PollBarrierHandle {
    eval: Arc<Eval>,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
    term_recv: Shared<oneshot::Receiver<EvalStatus>>,
    exited_fetched: Arc<Notify>,
    exited_release: Arc<Notify>,
    stop_called: Arc<Notify>,
}

#[async_trait]
impl ExecutionHandle for PollBarrierHandle {
    fn eval(&self) -> &Eval {
        &self.eval
    }

    fn stop(&self) {
        self.stop_called.notify_waiters();
    }

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        let ev = self.events.recv().await.map_err(|e| match e {
            RecvError::Lagged(skipped) => ScriptError::BroadcastLagged(skipped),
            RecvError::Closed => ScriptError::BroadcastRecv(e.to_string()),
        })?;
        if matches!(&*ev, ExecutionEvent::Status(EvalStatus::Exited)) {
            self.exited_fetched.notify_one();
            self.exited_release.notified().await;
        }
        Ok(ev)
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        Ok(ScriptExtracted {
            metadata: RedexMetadata::new("poll-barrier".to_string()),
            inputs: vec![],
        })
    }

    async fn terminated(&self) -> ScriptResult<EvalStatus> {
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
            exited_fetched: Arc::clone(&self.exited_fetched),
            exited_release: Arc::clone(&self.exited_release),
            stop_called: Arc::clone(&self.stop_called),
        })
    }
}

struct PollBarrierExitedExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    exited_fetched: Arc<Notify>,
    exited_release: Arc<Notify>,
    stop_called: Arc<Notify>,
}

#[async_trait]
impl Executor for PollBarrierExitedExecutor {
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

        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Exited)));
        let _ = term_tx.send(EvalStatus::Exited);
        drop(tx);

        Ok(Box::new(PollBarrierHandle {
            eval,
            events: rx,
            term_recv: term_rx.shared(),
            exited_fetched: Arc::clone(&self.exited_fetched),
            exited_release: Arc::clone(&self.exited_release),
            stop_called: Arc::clone(&self.stop_called),
        }))
    }
}

struct StuckWorkerExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    started: Arc<Notify>,
    release: Arc<Notify>,
    terminal_on_release: EvalStatus,
}

#[async_trait]
impl Executor for StuckWorkerExecutor {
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

async fn drain_stream_statuses(sub: &mut RedexSubscription, eval_id: EvalId) -> Vec<EvalStatus> {
    let mut statuses = Vec::new();
    while let Ok(Ok(ev)) = timeout(Duration::from_millis(20), sub.recv()).await {
        match ev {
            RedexStreamEvent::EvalCreate { eval } | RedexStreamEvent::EvalUpdate { eval }
                if eval.id == eval_id =>
            {
                statuses.push(eval.status);
            }
            _ => {}
        }
    }
    statuses
}

fn collect_room_statuses(store: &MockEvalStore, eval_id: EvalId) -> Vec<EvalStatus> {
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

#[tokio::test]
async fn poll_barrier_after_exited_preserves_exited_past_stop_timeout() {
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

    let exited_fetched = Arc::new(Notify::new());
    let exited_release = Arc::new(Notify::new());
    let stop_called = Arc::new(Notify::new());

    let exec = Box::new(PollBarrierExitedExecutor {
        redex_id,
        deploy_id,
        exited_fetched: Arc::clone(&exited_fetched),
        exited_release: Arc::clone(&exited_release),
        stop_called: Arc::clone(&stop_called),
    });

    let (mut caller_handle, mut eval_rx) = srv
        .spawn_loaded_watched(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
        .await
        .expect("spawn_loaded_watched succeeds");
    let eval_id = caller_handle.eval().id;

    // Wait until reader obtained Exited from executor queue and paused at poll() barrier.
    timeout(Duration::from_secs(2), exited_fetched.notified())
        .await
        .expect("reader paused inside poll() after obtaining Exited");

    // Ensure Active has already landed in DB before pausing time.
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && matches!(row.status, EvalStatus::Active)
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("eval reached Active in DB");

    pause();

    let stop_wait = stop_called.notified();
    let srv_stop = Arc::clone(&srv);
    let stop_task = tokio::spawn(async move { srv_stop.stop_eval(redex_id, eval_id).await });
    stop_wait.await;
    for _ in 0..4 {
        yield_now().await;
    }

    advance(STOP_CONFIRM_TIMEOUT + Duration::from_millis(50)).await;

    let stop_err = stop_task.await.expect("stop_task join").expect_err(
        "stop_eval must return unconfirmed-stop timeout error instead of manufacturing Stopped",
    );
    assert!(
        stop_err.to_string().contains("timed out"),
        "expected unconfirmed-stop timeout error, got {stop_err}"
    );
    assert!(
        srv.handles.contains_key(&eval_id),
        "ownership must be retained until completion"
    );
    let during_barrier = store.get(eval_id).expect("eval row exists");
    assert!(
        matches!(during_barrier.status, EvalStatus::Active),
        "timer must never turn finished run into Stopped, got {:?}",
        during_barrier.status
    );

    // Release reader barrier so Exited flows through caller, watch, stream, room, and DB.
    exited_release.notify_one();

    // 1. Caller handle ends Exited.
    let mut caller_terminal = None;
    loop {
        match caller_handle.poll().await {
            Ok(ev) => {
                if let ExecutionEvent::Status(status) = &*ev
                    && status.is_terminal()
                {
                    caller_terminal = Some(status.clone());
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        matches!(caller_terminal, Some(EvalStatus::Exited)),
        "caller must observe Exited, got {caller_terminal:?}"
    );

    // 2. Watch ends Exited.
    let watch_eval = loop {
        {
            let cur = eval_rx.borrow_and_update();
            if let EvalWatchState::Snapshot(eval) = &*cur
                && eval.status.is_terminal()
            {
                break eval.clone();
            }
        }
        eval_rx
            .changed()
            .await
            .expect("watch must publish terminal Exited");
    };
    assert!(matches!(watch_eval.status, EvalStatus::Exited));
    assert!(watch_eval.stopped_at.is_some());

    // Wait for PersistenceWorker to drop handle ownership.
    for _ in 0..16 {
        if !srv.handles.contains_key(&eval_id) {
            break;
        }
        yield_now().await;
    }
    assert!(!srv.handles.contains_key(&eval_id));

    // 3. DB ends Exited.
    let persisted = store.get(eval_id).expect("persisted eval");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert_eq!(persisted.stopped_at, watch_eval.stopped_at);

    // 4. Stream and room end Exited (never Stopped).
    let stream_statuses = drain_stream_statuses(&mut sub, eval_id).await;
    assert!(
        !stream_statuses
            .iter()
            .any(|s| matches!(s, EvalStatus::Stopped)),
        "stream must never see manufactured Stopped: {stream_statuses:?}"
    );
    assert!(
        matches!(stream_statuses.last(), Some(EvalStatus::Exited)),
        "stream must end Exited: {stream_statuses:?}"
    );

    let room_statuses = collect_room_statuses(&store, eval_id);
    assert!(
        !room_statuses
            .iter()
            .any(|s| matches!(s, EvalStatus::Stopped)),
        "room must never see manufactured Stopped: {room_statuses:?}"
    );
    assert!(
        matches!(room_statuses.last(), Some(EvalStatus::Exited)),
        "room must end Exited: {room_statuses:?}"
    );
}

#[tokio::test]
async fn unresponsive_worker_past_timeout_fails_force_delete_and_retains_ownership() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        None,
        store.clone(),
    ));

    let user_id = UserId::new();
    let (redex, deploy) = seed_redex_and_valid_deploy(&store, user_id);
    let mut sub = srv.subscribe_redex(redex.id);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let exec = Box::new(StuckWorkerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        terminal_on_release: EvalStatus::Exited,
    });

    let (handle, mut eval_rx) = srv
        .spawn_loaded_watched(
            redex.channel_id,
            redex.id,
            deploy.id,
            exec,
            EvalInput::Extraction,
        )
        .await
        .expect("spawn_loaded_watched succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("worker active");
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && matches!(row.status, EvalStatus::Active)
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("Active committed");

    pause();

    let srv_del = Arc::clone(&srv);
    let del_task =
        tokio::spawn(async move { srv_del.delete_deploy(redex.id, deploy.id, true).await });
    for _ in 0..4 {
        yield_now().await;
    }

    advance(STOP_CONFIRM_TIMEOUT + Duration::from_millis(50)).await;

    let del_err = del_task
        .await
        .expect("delete_deploy join")
        .expect_err("force-delete must not claim confirmed kill while worker stays alive");
    assert!(
        del_err.to_string().contains("timed out"),
        "expected unconfirmed-stop timeout error, got {del_err}"
    );

    assert!(
        srv.handles.contains_key(&eval_id),
        "handle ownership must be retained while unresponsive worker is still alive"
    );
    let still_active = store.get(eval_id).expect("eval row exists");
    assert!(
        matches!(still_active.status, EvalStatus::Active),
        "DB must stay Active while worker is still running, got {:?}",
        still_active.status
    );
    assert!(still_active.stopped_at.is_none());

    // Later the worker actually finishes -> ownership clears and real outcome is persisted.
    release.notify_one();

    let watch_eval = loop {
        {
            let cur = eval_rx.borrow_and_update();
            if let EvalWatchState::Snapshot(eval) = &*cur
                && eval.status.is_terminal()
            {
                break eval.clone();
            }
        }
        eval_rx
            .changed()
            .await
            .expect("watch must eventually observe worker completion");
    };
    assert!(matches!(watch_eval.status, EvalStatus::Exited));

    for _ in 0..16 {
        if !srv.handles.contains_key(&eval_id) {
            break;
        }
        yield_now().await;
    }
    assert!(!srv.handles.contains_key(&eval_id));

    let persisted = store.get(eval_id).expect("persisted eval");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert_eq!(persisted.stopped_at, watch_eval.stopped_at);

    let stream_statuses = drain_stream_statuses(&mut sub, eval_id).await;
    assert!(matches!(stream_statuses.last(), Some(EvalStatus::Exited)));
}

struct ImmediateExitedExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
}

#[async_trait]
impl Executor for ImmediateExitedExecutor {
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

struct SpawnErrExecutor;

#[async_trait]
impl Executor for SpawnErrExecutor {
    async fn spawn(
        &self,
        _input: EvalInput,
        _eval_id: EvalId,
    ) -> ScriptResult<Box<dyn ExecutionHandle>> {
        Err(ScriptError::Other("injected spawn failure".to_string()))
    }
}

#[tokio::test]
async fn commit_then_error_terminal_writes_publish_once_to_all_sinks() {
    // Case 1: synchronous trigger Exited write commits in storage then returns Err.
    {
        let owned = Globals::new_for_test(test_config());
        let store = Arc::new(MockEvalStore::default());
        *store.commit_then_fail_next_terminal_updates.lock().unwrap() = 1;
        let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

        let channel_id = ChannelId::new();
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();
        let mut sub = srv.subscribe_redex(redex_id);

        let eval = srv
            .trigger_loaded(
                channel_id,
                redex_id,
                deploy_id,
                Box::new(ImmediateExitedExecutor {
                    redex_id,
                    deploy_id,
                }),
                UserId::new(),
                EvalCreateManual {
                    run_async: false,
                    trigger_id: "job".to_string(),
                },
            )
            .await
            .expect("commit-then-error Exited write must reconcile cleanly");

        assert!(matches!(eval.status, EvalStatus::Exited));
        assert!(eval.stopped_at.is_some());

        let stream_statuses = drain_stream_statuses(&mut sub, eval.id).await;
        let stream_terminals: Vec<_> = stream_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            stream_terminals.len(),
            1,
            "stream must receive exactly one terminal event: {stream_statuses:?}"
        );
        assert!(matches!(stream_terminals[0], EvalStatus::Exited));

        let room_statuses = collect_room_statuses(&store, eval.id);
        let room_terminals: Vec<_> = room_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            room_terminals.len(),
            1,
            "room must receive exactly one terminal event: {room_statuses:?}"
        );
        assert!(matches!(room_terminals[0], EvalStatus::Exited));
    }

    // Case 2: stop_eval Stopped write commits in storage then returns Err.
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
        let exec = Box::new(BlockingTriggerExecutor {
            redex_id,
            deploy_id,
            started: Arc::clone(&started),
            release: Arc::new(Notify::new()),
            stopped: Arc::new(AtomicBool::new(false)),
            terminal_on_release: EvalStatus::Exited,
        });

        let (handle, mut eval_rx) = srv
            .spawn_loaded_watched(channel_id, redex_id, deploy_id, exec, EvalInput::Extraction)
            .await
            .expect("spawn_loaded_watched succeeds");
        let eval_id = handle.eval().id;

        timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("worker active");
        timeout(Duration::from_secs(2), async {
            loop {
                if let Some(row) = store.get(eval_id)
                    && matches!(row.status, EvalStatus::Active)
                {
                    break;
                }
                yield_now().await;
            }
        })
        .await
        .expect("Active committed");

        *store.commit_then_fail_next_terminal_updates.lock().unwrap() = 1;
        srv.stop_eval(redex_id, eval_id)
            .await
            .expect("commit-then-error Stopped write must reconcile cleanly");

        let watch_eval = match eval_rx.borrow_and_update().clone() {
            EvalWatchState::Snapshot(eval) => eval,
            other => panic!("expected terminal Snapshot on watch, got {other:?}"),
        };
        assert!(matches!(watch_eval.status, EvalStatus::Stopped));
        assert!(watch_eval.stopped_at.is_some());

        let stream_statuses = drain_stream_statuses(&mut sub, eval_id).await;
        let stream_terminals: Vec<_> = stream_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            stream_terminals.len(),
            1,
            "stream must receive exactly one Stopped event: {stream_statuses:?}"
        );
        assert!(matches!(stream_terminals[0], EvalStatus::Stopped));

        let room_statuses = collect_room_statuses(&store, eval_id);
        let room_terminals: Vec<_> = room_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            room_terminals.len(),
            1,
            "room must receive exactly one Stopped event: {room_statuses:?}"
        );
        assert!(matches!(room_terminals[0], EvalStatus::Stopped));
    }

    // Case 3: spawn failure Crashed write commits in storage then returns Err.
    {
        let owned = Globals::new_for_test(test_config());
        let store = Arc::new(MockEvalStore::default());
        *store.commit_then_fail_next_terminal_updates.lock().unwrap() = 1;
        let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

        let channel_id = ChannelId::new();
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();
        let mut sub = srv.subscribe_redex(redex_id);

        let err = match srv
            .spawn_loaded(
                channel_id,
                redex_id,
                deploy_id,
                Box::new(SpawnErrExecutor),
                EvalInput::Extraction,
            )
            .await
        {
            Ok(_) => panic!("spawn_loaded must propagate spawn error"),
            Err(err) => err,
        };
        assert!(
            err.to_string().contains("injected spawn failure"),
            "spawn error should not be masked by recovered Crashed write: {err}"
        );

        let eval_id = *store.evals.lock().unwrap().keys().next().unwrap();
        let persisted = store.get(eval_id).expect("eval row persisted");
        assert!(matches!(persisted.status, EvalStatus::Crashed));
        assert!(persisted.stopped_at.is_some());

        let stream_statuses = drain_stream_statuses(&mut sub, eval_id).await;
        let stream_terminals: Vec<_> = stream_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            stream_terminals.len(),
            1,
            "stream must receive exactly one Crashed event on recovered spawn failure: {stream_statuses:?}"
        );
        assert!(matches!(stream_terminals[0], EvalStatus::Crashed));

        let room_statuses = collect_room_statuses(&store, eval_id);
        let room_terminals: Vec<_> = room_statuses.iter().filter(|s| s.is_terminal()).collect();
        assert_eq!(
            room_terminals.len(),
            1,
            "room must receive exactly one Crashed event on recovered spawn failure: {room_statuses:?}"
        );
        assert!(matches!(room_terminals[0], EvalStatus::Crashed));
    }
}
