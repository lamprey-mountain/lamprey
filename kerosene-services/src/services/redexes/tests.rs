use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use common::v1::types::redex::{
    Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalLogEntry, EvalStatus, RedexFormat,
    RedexMetadata,
};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, MessageSync, RedexId, UserId};
use dashmap::DashMap;
use http::{Request, Response};
use kerosene_core::config::Config;
use lamprey_script::engine::{ExecutionEvent, ScriptExtracted};
use lamprey_script::{
    Engine, Error as ScriptError, ExecutionHandle, Executor, Limits, RedexSnapshot,
    Result as ScriptResult,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, broadcast};

use super::eval::EvalStore;
use super::{RedexStreamEvent, RedexSubscription, ServiceRedexes};
use crate::globals::Globals;
use crate::prelude::*;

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

#[derive(Default)]
struct MockEvalStore {
    evals: Mutex<HashMap<EvalId, Eval>>,
    logs: Mutex<HashMap<EvalId, Vec<EvalLogEntry>>>,
}

impl MockEvalStore {
    fn get(&self, eval_id: EvalId) -> Option<Eval> {
        self.evals.lock().unwrap().get(&eval_id).cloned()
    }
}

#[async_trait]
impl EvalStore for MockEvalStore {
    async fn create_eval(&self, eval: &Eval) -> Result<()> {
        self.evals.lock().unwrap().insert(eval.id, eval.clone());
        Ok(())
    }

    async fn update_status(&self, eval_id: EvalId, status: EvalStatus) -> Result<bool> {
        let mut evals = self.evals.lock().unwrap();
        let Some(eval) = evals.get_mut(&eval_id) else {
            return Ok(false);
        };
        if eval.stopped_at.is_some() {
            return Ok(false);
        }
        eval.status = status.clone();
        if status.is_terminal() {
            eval.stopped_at = Some(Time::now_utc());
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
        self.logs
            .lock()
            .unwrap()
            .entry(eval_id)
            .or_default()
            .extend_from_slice(entries);
        Ok(())
    }

    async fn broadcast_room(&self, _channel_id: ChannelId, _msg: MessageSync) {}
}

struct MockHandle {
    eval: Arc<Eval>,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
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

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(MockHandle {
            eval: Arc::clone(&self.eval),
            events: self.events.resubscribe(),
        })
    }
}

/// executor that emits HttpResponse and exits BEFORE returning the handle from spawn
struct ImmediateHttpExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    status: u16,
    body: Bytes,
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
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });

        let response = Response::builder()
            .status(self.status)
            .header("x-fast", "yes")
            .body(self.body.clone())
            .unwrap();

        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
        let _ = tx.send(Arc::new(ExecutionEvent::HttpResponse(response)));
        let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Exited)));
        drop(tx);

        Ok(Box::new(MockHandle { eval, events: rx }))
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
            ExecutionEvent::Status(status) if status.is_terminal() => break,
            _ => {}
        }
    }

    assert_eq!(
        got_response,
        Some((201, Bytes::from_static(b"fast-response-body"))),
        "caller must receive HttpResponse even when executor emits and exits before spawn returns"
    );

    // Wait for persistence to emit terminal EvalUpdate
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
    .expect("persistence should emit terminal EvalUpdate");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert!(persisted.stopped_at.is_some());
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
            ExecutionEvent::Status(status) if status.is_terminal() => break,
            _ => {}
        }
    }

    assert_eq!(
        got_response,
        Some((200, Bytes::from_static(b"hello-from-js")))
    );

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
    .expect("persistence should emit terminal EvalUpdate");

    let persisted = store.get(eval_id).expect("eval persisted");
    assert!(matches!(persisted.status, EvalStatus::Exited));
    assert!(persisted.stopped_at.is_some());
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

struct ControlledHandle {
    eval: Arc<Eval>,
    stopped: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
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

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(Self {
            eval: Arc::clone(&self.eval),
            stopped: Arc::clone(&self.stopped),
            stop_notify: Arc::clone(&self.stop_notify),
            events: self.events.resubscribe(),
        })
    }
}

/// executor that stays Active until either stopped or released via notify
struct BlockingTriggerExecutor {
    redex_id: RedexId,
    deploy_id: DeployId,
    started: Arc<Notify>,
    release: Arc<Notify>,
    stopped: Arc<AtomicBool>,
    terminal_on_release: EvalStatus,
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
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.into(),
        });
        let stop_notify = Arc::new(Notify::new());
        let stopped = Arc::clone(&self.stopped);
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let stop_notify_task = Arc::clone(&stop_notify);
        let terminal = self.terminal_on_release.clone();

        tokio::spawn(async move {
            let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Active)));
            started.notify_one();
            tokio::select! {
                _ = stop_notify_task.notified() => {
                    let _ = tx.send(Arc::new(ExecutionEvent::Status(EvalStatus::Stopped)));
                }
                _ = release.notified() => {
                    let _ = tx.send(Arc::new(ExecutionEvent::Status(terminal)));
                }
            }
        });

        Ok(Box::new(ControlledHandle {
            eval,
            stopped,
            stop_notify,
            events: rx,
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

    assert!(
        matches!(eval.status, EvalStatus::Crashed),
        "blocking trigger must return terminal Crashed status, got {:?}",
        eval.status
    );
    assert!(eval.stopped_at.is_some());

    let persisted = store.get(eval.id).expect("eval persisted");
    assert!(matches!(persisted.status, EvalStatus::Crashed));
    assert!(persisted.stopped_at.is_some());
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
        terminal_on_release: EvalStatus::Exited,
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

    assert!(matches!(eval.status, EvalStatus::Creating));
    assert!(eval.stopped_at.is_none());

    // Release so background task exits cleanly
    release.notify_one();
}
