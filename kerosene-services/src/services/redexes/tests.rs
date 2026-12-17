use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{
    Deploy, DeploySource, Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalLogEntry,
    EvalOutcome, EvalResult, Redex, RedexFormat, RedexMetadata, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use dashmap::DashMap;
use futures::FutureExt;
use futures::future::Shared;
use http::{Request, Response};
use kerosene_core::config::Config;
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_script::engine::{ExecutionEvent, ScriptExtracted};
use lamprey_script::{
    Engine, Error as ScriptError, ExecutionHandle, Executor, Limits, RedexSnapshot,
    Result as ScriptResult,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::time::timeout;

use super::eval::EvalStore;
use super::{RedexStreamEvent, RedexSubscription, ServiceRedexes};
use crate::globals::Globals;
use crate::prelude::*;

type BarrierGate = Option<(Arc<Notify>, Arc<Notify>)>;

pub(super) enum DeleteHook {
    Gate(Arc<Notify>, Arc<Notify>),
    CommitThenFail,
    FailBeforeCommit,
}

pub(super) fn test_config() -> Config {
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

#[derive(Default)]
pub(super) struct MockEvalStore {
    pub(super) redexes: Mutex<HashMap<RedexId, Redex>>,
    pub(super) deploys: Mutex<HashMap<(RedexId, DeployId), Deploy>>,
    pub(super) snapshots: Mutex<HashMap<(RepoId, ChangeId), RedexSnapshot>>,
    pub(super) evals: Mutex<HashMap<EvalId, Eval>>,
    pub(super) logs: Mutex<HashMap<EvalId, Vec<EvalLogEntry>>>,
    pub(super) room_messages: Mutex<Vec<(ChannelId, MessageSync)>>,
    pub(super) redex_update_broadcasts: Mutex<Vec<RedexId>>,
    pub(super) fail_next_stop_updates: Mutex<usize>,
    pub(super) fail_next_exited_updates: Mutex<usize>,
    pub(super) fail_next_crashed_updates: Mutex<usize>,
    pub(super) commit_then_fail_next_terminal_updates: Mutex<usize>,
    pub(super) create_broadcast_gate: Mutex<BarrierGate>,
    pub(super) active_broadcast_gate: Mutex<BarrierGate>,
    pub(super) active_post_commit_gate: Mutex<BarrierGate>,
    pub(super) post_deploy_load_gate: Mutex<BarrierGate>,
    pub(super) log_insert_gate: Mutex<BarrierGate>,
    pub(super) delete_redex_hook: Mutex<Option<DeleteHook>>,
    pub(super) delete_deploy_hook: Mutex<Option<DeleteHook>>,
}

impl MockEvalStore {
    pub(super) fn get(&self, eval_id: EvalId) -> Option<Eval> {
        self.evals.lock().unwrap().get(&eval_id).cloned()
    }

    pub(super) fn list_evals(&self, redex_id: RedexId) -> Vec<Eval> {
        let mut items: Vec<Eval> = self
            .evals
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.redex_id == redex_id)
            .cloned()
            .collect();
        items.sort_by(|a, b| b.id.cmp(&a.id));
        items
    }

    pub(super) fn get_logs(&self, eval_id: EvalId) -> Vec<EvalLogEntry> {
        self.logs
            .lock()
            .unwrap()
            .get(&eval_id)
            .cloned()
            .unwrap_or_default()
    }
}

async fn run_delete_hook(hook: Option<DeleteHook>, op: &str, commit: impl FnOnce()) -> Result<()> {
    match hook {
        Some(DeleteHook::FailBeforeCommit) => Err(Error::Internal(format!("pre-commit {op}"))),
        Some(DeleteHook::Gate(entered, release)) => {
            commit();
            entered.notify_one();
            release.notified().await;
            Ok(())
        }
        Some(DeleteHook::CommitThenFail) => {
            commit();
            Err(Error::Internal(format!("post-commit {op}")))
        }
        None => Ok(commit()),
    }
}

#[async_trait]
impl EvalStore for MockEvalStore {
    async fn get_redex(&self, redex_id: RedexId) -> Result<Option<Redex>> {
        Ok(self
            .redexes
            .lock()
            .unwrap()
            .get(&redex_id)
            .filter(|r| r.deleted_at.is_none())
            .cloned())
    }

    async fn delete_redex(&self, redex_id: RedexId) -> Result<()> {
        let hook = self.delete_redex_hook.lock().unwrap().take();
        run_delete_hook(hook, "delete_redex", || {
            if let Some(r) = self.redexes.lock().unwrap().get_mut(&redex_id) {
                r.deleted_at.get_or_insert_with(Time::now_utc);
            }
        })
        .await
    }

    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>> {
        Ok(self
            .deploys
            .lock()
            .unwrap()
            .get(&(redex_id, deploy_id))
            .filter(|d| d.deleted_at.is_none())
            .cloned())
    }

    async fn get_latest_valid_deploy(&self, redex_id: RedexId) -> Result<Option<Deploy>> {
        let deploys = self.deploys.lock().unwrap();
        let latest = deploys
            .values()
            .filter(|d| {
                d.redex_id == redex_id && d.deleted_at.is_none() && d.status == RedexStatus::Valid
            })
            .max_by(|a, b| (a.created_at, a.id).cmp(&(b.created_at, b.id)))
            .cloned();
        Ok(latest)
    }

    async fn create_deploy(&self, deploy: &Deploy) -> Result<()> {
        self.deploys
            .lock()
            .unwrap()
            .insert((deploy.redex_id, deploy.id), deploy.clone());
        Ok(())
    }

    async fn delete_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let hook = self.delete_deploy_hook.lock().unwrap().take();
        run_delete_hook(hook, "delete_deploy", || {
            if let Some(d) = self.deploys.lock().unwrap().get_mut(&(redex_id, deploy_id)) {
                d.deleted_at.get_or_insert_with(Time::now_utc);
            }
        })
        .await
    }

    async fn ensure_deploy_live(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        manual_trigger: bool,
    ) -> Result<()> {
        if let Some(redex) = self.redexes.lock().unwrap().get(&redex_id)
            && redex.deleted_at.is_some()
        {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownRedex,
            )));
        }
        if let Some(deploy) = self.deploys.lock().unwrap().get(&(redex_id, deploy_id))
            && deploy.deleted_at.is_some()
        {
            let code = if manual_trigger {
                ErrorCode::RedexNotDeployed
            } else {
                ErrorCode::UnknownDeploy
            };
            return Err(Error::ApiError(ApiError::from_code(code)));
        }
        Ok(())
    }

    async fn load_snapshot_for_change(
        &self,
        srv: &ServiceRedexes,
        repo_id: RepoId,
        change_id: ChangeId,
        format: RedexFormat,
    ) -> Result<RedexSnapshot> {
        let gate = self.post_deploy_load_gate.lock().unwrap().clone();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        if let Some(snapshot) = self
            .snapshots
            .lock()
            .unwrap()
            .get(&(repo_id, change_id))
            .cloned()
        {
            return Ok(snapshot);
        }
        srv.build_snapshot(repo_id, change_id, format).await
    }

    async fn create_eval(&self, eval: &Eval) -> Result<()> {
        self.evals.lock().unwrap().insert(eval.id, eval.clone());
        Ok(())
    }

    async fn get_eval(&self, eval_id: EvalId) -> Result<Option<Eval>> {
        Ok(self.evals.lock().unwrap().get(&eval_id).cloned())
    }

    async fn mark_started(&self, eval_id: EvalId) -> Result<Option<Time>> {
        let started_at = {
            let mut evals = self.evals.lock().unwrap();
            let Some(eval) = evals.get_mut(&eval_id) else {
                return Ok(None);
            };
            if eval.is_terminal() || eval.started_at.is_some() {
                return Ok(None);
            }
            let now = Time::now_utc();
            eval.started_at = Some(now);
            now
        };
        let gate = self.active_post_commit_gate.lock().unwrap().clone();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        Ok(Some(started_at))
    }

    async fn finish_eval(&self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool> {
        let fail_counter = match outcome {
            EvalOutcome::Killed => Some(&self.fail_next_stop_updates),
            EvalOutcome::Succeeded => Some(&self.fail_next_exited_updates),
            EvalOutcome::Crashed => Some(&self.fail_next_crashed_updates),
            EvalOutcome::Replaced | EvalOutcome::Timeout => None,
        };
        if let Some(counter) = fail_counter {
            let mut remaining = counter.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                return Err(Error::Internal(format!(
                    "injected {outcome:?} persistence failure"
                )));
            }
        }
        {
            let mut evals = self.evals.lock().unwrap();
            let Some(eval) = evals.get_mut(&eval_id) else {
                return Ok(false);
            };
            if eval.is_terminal() {
                return Ok(false);
            }
            eval.result = Some(EvalResult {
                ended_at: Time::now_utc(),
                outcome,
            });
        }
        let mut remaining = self.commit_then_fail_next_terminal_updates.lock().unwrap();
        if *remaining > 0 {
            *remaining -= 1;
            return Err(Error::Internal(format!(
                "injected post-commit I/O error after {outcome:?}"
            )));
        }
        Ok(true)
    }

    async fn update_input(&self, eval_id: EvalId, input: &EvalInputSummary) -> Result<()> {
        if let Some(eval) = self.evals.lock().unwrap().get_mut(&eval_id) {
            eval.input = input.clone();
        }
        Ok(())
    }

    async fn insert_logs(&self, eval_id: EvalId, entries: &[EvalLogEntry]) -> Result<()> {
        let gate = self.log_insert_gate.lock().unwrap().clone();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        self.logs
            .lock()
            .unwrap()
            .entry(eval_id)
            .or_default()
            .extend_from_slice(entries);
        Ok(())
    }

    async fn broadcast_room(&self, channel_id: ChannelId, msg: MessageSync) {
        if matches!(msg, MessageSync::ScriptRunCreate { .. }) {
            let gate = self.create_broadcast_gate.lock().unwrap().clone();
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
        }
        if let MessageSync::ScriptRunUpdate { ref run, .. } = msg
            && run.started_at.is_some()
            && !run.is_terminal()
        {
            let gate = self.active_broadcast_gate.lock().unwrap().clone();
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
        }
        self.room_messages.lock().unwrap().push((channel_id, msg));
    }

    async fn broadcast_redex_update(&self, redex_id: RedexId) {
        self.redex_update_broadcasts.lock().unwrap().push(redex_id);
    }
}

pub(super) struct MockHandle {
    pub(super) eval: Arc<Eval>,
    pub(super) events: broadcast::Receiver<Arc<ExecutionEvent>>,
    pub(super) term_recv: Shared<oneshot::Receiver<EvalOutcome>>,
}

impl MockHandle {
    pub(super) fn new(
        eval: Arc<Eval>,
        events: broadcast::Receiver<Arc<ExecutionEvent>>,
        term_rx: oneshot::Receiver<EvalOutcome>,
    ) -> Self {
        Self {
            eval,
            events,
            term_recv: term_rx.shared(),
        }
    }

    pub(super) fn completed(
        eval: Arc<Eval>,
        events: broadcast::Receiver<Arc<ExecutionEvent>>,
        outcome: EvalOutcome,
    ) -> Self {
        let (term_tx, term_rx) = oneshot::channel();
        let _ = term_tx.send(outcome);
        Self::new(eval, events, term_rx)
    }

    pub(super) fn dropped_without_terminal(
        eval: Arc<Eval>,
        events: broadcast::Receiver<Arc<ExecutionEvent>>,
    ) -> Self {
        let (_term_tx, term_rx) = oneshot::channel();
        Self::new(eval, events, term_rx)
    }
}

#[async_trait]
impl ExecutionHandle for MockHandle {
    fn eval(&self) -> &Eval {
        &self.eval
    }

    fn stop(&self) {}

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        self.events.recv().await.map_err(|e| match e {
            RecvError::Lagged(skipped) => ScriptError::BroadcastLagged(skipped),
            RecvError::Closed => ScriptError::BroadcastRecv(e.to_string()),
        })
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        Ok(ScriptExtracted {
            metadata: RedexMetadata::new("mock".to_string()),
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
        Box::new(MockHandle {
            eval: Arc::clone(&self.eval),
            events: self.events.resubscribe(),
            term_recv: self.term_recv.clone(),
        })
    }
}

/// executor that emits an http response and exits before returning the handle from spawn
pub(super) struct ImmediateHttpExecutor {
    pub(super) redex_id: RedexId,
    pub(super) deploy_id: DeployId,
    pub(super) status: u16,
    pub(super) body: Bytes,
}

#[async_trait]
impl Executor for ImmediateHttpExecutor {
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

        let response = Response::builder()
            .status(self.status)
            .header("x-fast", "yes")
            .body(self.body.clone())
            .unwrap();

        let _ = tx.send(Arc::new(ExecutionEvent::Started));
        let _ = tx.send(Arc::new(ExecutionEvent::HttpResponse(response)));
        let _ = tx.send(Arc::new(ExecutionEvent::Finished(EvalOutcome::Succeeded)));
        drop(tx);

        Ok(Box::new(MockHandle::completed(
            eval,
            rx,
            EvalOutcome::Succeeded,
        )))
    }
}

#[tokio::test]
async fn redex_subscription_prunes_empty_channel_and_closes_on_remove() {
    let txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>> = Arc::new(DashMap::new());
    let redex_id = RedexId::new();

    let rx1 = txs
        .entry(redex_id)
        .or_insert_with(|| broadcast::channel(16).0)
        .subscribe();
    let sub1 = RedexSubscription {
        redex_id,
        rx: Some(rx1),
        redex_txs: Arc::clone(&txs),
    };
    let rx2 = txs
        .entry(redex_id)
        .or_insert_with(|| broadcast::channel(16).0)
        .subscribe();
    let sub2 = RedexSubscription {
        redex_id,
        rx: Some(rx2),
        redex_txs: Arc::clone(&txs),
    };

    assert!(txs.contains_key(&redex_id));
    drop(sub1);
    assert!(txs.contains_key(&redex_id));
    drop(sub2);
    assert!(!txs.contains_key(&redex_id));

    let rx3 = txs
        .entry(redex_id)
        .or_insert_with(|| broadcast::channel(16).0)
        .subscribe();
    let mut sub3 = RedexSubscription {
        redex_id,
        rx: Some(rx3),
        redex_txs: Arc::clone(&txs),
    };
    txs.remove(&redex_id);
    assert!(matches!(sub3.recv().await, Err(RecvError::Closed)));
}

#[tokio::test]
async fn fast_http_handler_delivers_response_to_caller_and_persists_completion() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let mut sub = srv.subscribe_redex(redex_id);

    let executor = Box::new(ImmediateHttpExecutor {
        redex_id,
        deploy_id,
        status: 201,
        body: Bytes::from_static(b"fast-response-body"),
    });
    let req = Request::builder()
        .method("GET")
        .uri("/fast")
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

    let mut got_response = None;
    while let Ok(event) = caller_handle.poll().await {
        match &*event {
            ExecutionEvent::HttpResponse(res) => {
                got_response = Some((res.status().as_u16(), res.body().clone()));
            }
            ExecutionEvent::Finished(_) => break,
            _ => {}
        }
    }

    assert_eq!(
        got_response,
        Some((201, Bytes::from_static(b"fast-response-body"))),
        "caller must receive HttpResponse even when executor emits and exits before spawn returns"
    );

    timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(RedexStreamEvent::EvalUpdate { eval }) = sub.recv().await
                && eval.id == eval_id
                && eval.is_terminal()
            {
                break;
            }
        }
    })
    .await
    .expect("persistence should emit terminal EvalUpdate");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Succeeded));
    assert!(persisted.started_at.is_some());
    match persisted.input {
        EvalInputSummary::Http { request } => {
            assert_eq!(request.response_status, 201);
            assert_eq!(
                request.response_headers.get("x-fast").map(String::as_str),
                Some("yes")
            );
        }
        other => panic!("expected Http input summary, got {other:?}"),
    }
}

#[tokio::test]
async fn fast_js_http_handler_delivers_response_and_persists_completion() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let engine = Engine::new(Limits::strict()).unwrap();
    let srv = ServiceRedexes::new_with_store(owned.handle(), Some(engine), store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let mut sub = srv.subscribe_redex(redex_id);

    let snapshot = RedexSnapshot::single_file(
        "index.js",
        br#"
            import { Response } from "lamprey:http";
            export default { name: "fast-http" };
            export function register(ctl) {
                ctl.onHttp().id("http").run(() => new Response("hello-from-js", {
                    status: 200,
                    headers: { "x-js": "ok" }
                }));
            }
        "#,
    );
    let loaded = srv
        .load_snapshot(redex_id, deploy_id, RedexFormat::Javascript, snapshot)
        .await
        .expect("load_snapshot succeeds");

    let req = Request::builder()
        .method("GET")
        .uri("/hello")
        .body(Bytes::new())
        .unwrap();

    let mut caller_handle = srv
        .spawn_loaded(
            channel_id,
            redex_id,
            deploy_id,
            loaded,
            EvalInput::Http { request: req },
        )
        .await
        .expect("spawn_loaded succeeds");

    let eval_id = caller_handle.eval().id;

    let mut got_response = None;
    while let Ok(event) = caller_handle.poll().await {
        match &*event {
            ExecutionEvent::HttpResponse(res) => {
                got_response = Some((res.status().as_u16(), res.body().clone()));
            }
            ExecutionEvent::Finished(_) => break,
            _ => {}
        }
    }

    assert_eq!(
        got_response,
        Some((200, Bytes::from_static(b"hello-from-js")))
    );

    timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(RedexStreamEvent::EvalUpdate { eval }) = sub.recv().await
                && eval.id == eval_id
                && eval.is_terminal()
            {
                break;
            }
        }
    })
    .await
    .expect("persistence should emit terminal EvalUpdate");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Succeeded));
    assert!(persisted.started_at.is_some());
    match persisted.input {
        EvalInputSummary::Http { request } => {
            assert_eq!(request.response_status, 200);
            assert_eq!(
                request.response_headers.get("x-js").map(String::as_str),
                Some("ok")
            );
        }
        other => panic!("expected Http input summary, got {other:?}"),
    }
}

pub(super) struct ControlledHandle {
    pub(super) eval: Arc<Eval>,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) stop_notify: Arc<Notify>,
    pub(super) events: broadcast::Receiver<Arc<ExecutionEvent>>,
    pub(super) term_recv: Shared<oneshot::Receiver<EvalOutcome>>,
}

#[async_trait]
impl ExecutionHandle for ControlledHandle {
    fn eval(&self) -> &Eval {
        &self.eval
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.stop_notify.notify_waiters();
    }

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        self.events.recv().await.map_err(|e| match e {
            RecvError::Lagged(skipped) => ScriptError::BroadcastLagged(skipped),
            RecvError::Closed => ScriptError::BroadcastRecv(e.to_string()),
        })
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        Ok(ScriptExtracted {
            metadata: RedexMetadata::new("controlled".to_string()),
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
            stopped: Arc::clone(&self.stopped),
            stop_notify: Arc::clone(&self.stop_notify),
            events: self.events.resubscribe(),
            term_recv: self.term_recv.clone(),
        })
    }
}

/// executor that stays active until either stopped or released via notify
pub(super) struct BlockingTriggerExecutor {
    pub(super) redex_id: RedexId,
    pub(super) deploy_id: DeployId,
    pub(super) started: Arc<Notify>,
    pub(super) release: Arc<Notify>,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) terminal_on_release: EvalOutcome,
}

#[async_trait]
impl Executor for BlockingTriggerExecutor {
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
        let stop_notify = Arc::new(Notify::new());
        let stopped = Arc::clone(&self.stopped);
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let stop_notify_task = Arc::clone(&stop_notify);
        let terminal = self.terminal_on_release.clone();
        let (term_tx, term_rx) = oneshot::channel();

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Started));
            started.notify_one();
            let outcome = tokio::select! {
                _ = stop_notify_task.notified() => EvalOutcome::Killed,
                _ = release.notified() => terminal,
            };
            let _ = tx.send(Arc::new(ExecutionEvent::Finished(outcome)));
            let _ = term_tx.send(outcome);
        });

        Ok(Box::new(ControlledHandle {
            eval,
            stopped,
            stop_notify,
            events: rx,
            term_recv: term_rx.shared(),
        }))
    }
}

#[tokio::test]
async fn blocking_trigger_returns_terminal_crashed_eval_on_error() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let engine = Engine::new(Limits::strict()).unwrap();
    let srv = ServiceRedexes::new_with_store(owned.handle(), Some(engine), store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let user_id = UserId::new();

    let snapshot = RedexSnapshot::single_file(
        "index.js",
        br#"
            export default { name: "crashing-trigger" };
            export function register(ctl) {
                ctl.onTrigger().id("boom").run(() => {
                    throw new Error("trigger blew up");
                });
            }
        "#,
    );
    let loaded = srv
        .load_snapshot(redex_id, deploy_id, RedexFormat::Javascript, snapshot)
        .await
        .expect("load_snapshot succeeds");

    let eval = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            loaded,
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "boom".to_string(),
            },
        )
        .await
        .expect("blocking trigger returns terminal eval snapshot");

    assert_eq!(
        eval.outcome(),
        Some(EvalOutcome::Crashed),
        "blocking trigger must return terminal Crashed outcome, got {:?}",
        eval.result
    );
    assert!(eval.started_at.is_some());

    let persisted = store.get(eval.id).expect("eval persisted");
    assert_eq!(persisted.outcome(), Some(EvalOutcome::Crashed));
    assert!(persisted.started_at.is_some());
}

#[tokio::test]
async fn async_trigger_returns_creating_without_waiting_for_completion() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let channel_id = ChannelId::new();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();
    let user_id = UserId::new();

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id,
        deploy_id,
        started,
        release: Arc::clone(&release),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalOutcome::Succeeded,
    });

    let eval = srv
        .trigger_loaded(
            channel_id,
            redex_id,
            deploy_id,
            exec,
            user_id,
            EvalCreateManual {
                run_async: true,
                trigger_id: "bg".to_string(),
            },
        )
        .await
        .expect("async trigger succeeds immediately");

    assert!(eval.started_at.is_none());
    assert!(eval.result.is_none());

    release.notify_one();
}

#[tokio::test]
async fn rollback_preserves_target_deploy_frozen_runtime_format() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let srv = ServiceRedexes::new_with_store(owned.handle(), None, store.clone());

    let user_id = UserId::new();
    let mut redex = Redex {
        id: RedexId::new(),
        channel_id: ChannelId::new(),
        shortname: "demo12345678".to_string(),
        repo_id: RepoId::new(),
        default_bookmark_id: BookmarkId::new(),
        format: RedexFormat::Javascript,
        permissions: vec![],
        handlers: vec![],
        latest_deploy: None,
        creator_id: user_id,
        created_at: Time::now_utc(),
        deleted_at: None,
    };

    // 1. Deploy JS A
    let change_a = ChangeId::new();
    let (cid_a, fmt_a) = srv
        .resolve_deploy_target(
            user_id,
            &redex,
            DeploySource::Change {
                change_id: change_a,
            },
            |_| async { Ok(()) },
        )
        .await
        .expect("resolve JS deploy A");
    let deploy_a = srv
        .create_deploy_record(user_id, redex.id, cid_a, fmt_a)
        .await
        .expect("create JS deploy A");
    assert_eq!(deploy_a.change_id, change_a);
    assert_eq!(deploy_a.format, RedexFormat::Javascript);

    // 2. Switch redex format to WASM and deploy WASM B
    redex.format = RedexFormat::Webassembly;
    let change_b = ChangeId::new();
    let (cid_b, fmt_b) = srv
        .resolve_deploy_target(
            user_id,
            &redex,
            DeploySource::Change {
                change_id: change_b,
            },
            |_| async { Ok(()) },
        )
        .await
        .expect("resolve WASM deploy B");
    let deploy_b = srv
        .create_deploy_record(user_id, redex.id, cid_b, fmt_b)
        .await
        .expect("create WASM deploy B");
    assert_eq!(deploy_b.change_id, change_b);
    assert_eq!(deploy_b.format, RedexFormat::Webassembly);

    // 3. Rollback to deploy A: must keep A change_id AND A frozen JS format
    let (cid_rb, fmt_rb) = srv
        .resolve_deploy_target(
            user_id,
            &redex,
            DeploySource::Deploy {
                deploy_id: deploy_a.id,
            },
            |_| async { Ok(()) },
        )
        .await
        .expect("resolve rollback to A");
    let deploy_rb = srv
        .create_deploy_record(user_id, redex.id, cid_rb, fmt_rb)
        .await
        .expect("create rollback deploy");
    assert_ne!(deploy_rb.id, deploy_a.id);
    assert_eq!(deploy_rb.change_id, change_a);
    assert_eq!(
        deploy_rb.format,
        RedexFormat::Javascript,
        "rollback must preserve target deploy frozen format instead of current redex format"
    );

    // 4. Rolling back to a deploy from another redex returns UnknownDeploy
    let other_redex = Redex {
        id: RedexId::new(),
        ..redex
    };
    let err = srv
        .resolve_deploy_target(
            user_id,
            &other_redex,
            DeploySource::Deploy {
                deploy_id: deploy_a.id,
            },
            |_| async { Ok(()) },
        )
        .await
        .expect_err("cross-redex rollback must fail");
    assert!(matches!(
        err,
        Error::ApiError(ref api) if api.code == ErrorCode::UnknownDeploy
    ));
}
