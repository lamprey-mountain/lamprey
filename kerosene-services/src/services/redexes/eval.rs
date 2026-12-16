use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use dashmap::DashMap;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc, watch};

use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::redex::{
    Deploy, Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalLogEntry, EvalStatus,
    RedexFormat, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{
    ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::DbChangeFileContent;
use lamprey_script::engine::{AnyExecutionHandle, ExecutionEvent, ScriptExtracted};
use lamprey_script::{
    Error as ScriptError, ExecutionHandle, Executor, RedexSnapshot, RedexSnapshotFile,
    Result as ScriptResult,
};
use tracing::warn;

use crate::prelude::*;
use crate::services::documents::util::content_from_snapshot;

use super::{ActiveEval, RedexStreamEvent, ServiceRedexes};

const LOG_BATCH_SIZE: usize = 64;
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

#[async_trait]
pub(super) trait EvalStore: Send + Sync {
    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>>;
    async fn create_deploy(&self, deploy: &Deploy) -> Result<()>;
    async fn create_eval(&self, eval: &Eval) -> Result<()>;
    async fn update_status(&self, eval_id: EvalId, status: EvalStatus) -> Result<bool>;
    async fn update_input(&self, eval_id: EvalId, input: &EvalInputSummary) -> Result<()>;
    async fn insert_logs(&self, eval_id: EvalId, entries: &[EvalLogEntry]) -> Result<()>;
    async fn broadcast_room(&self, channel_id: ChannelId, msg: MessageSync);
}

pub(super) struct GlobalsEvalStore(pub(super) Globals);

#[async_trait]
impl EvalStore for GlobalsEvalStore {
    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>> {
        let mut rd = self.0.begin_read().await?;
        rd.script_deploy_get(redex_id, deploy_id).await
    }

    async fn create_deploy(&self, deploy: &Deploy) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_deploy_create(deploy).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn create_eval(&self, eval: &Eval) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_run_create(eval).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn update_status(&self, eval_id: EvalId, status: EvalStatus) -> Result<bool> {
        let mut txn = self.0.begin().await?;
        let updated = txn.script_run_update_status(eval_id, status).await?;
        txn.commit().await?;
        Ok(updated)
    }

    async fn update_input(&self, eval_id: EvalId, input: &EvalInputSummary) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_run_update_input(eval_id, input).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn insert_logs(&self, eval_id: EvalId, entries: &[EvalLogEntry]) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_log_insert_batch(eval_id, entries).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn broadcast_room(&self, channel_id: ChannelId, msg: MessageSync) {
        self.0
            .services()
            .redexes
            .broadcast_room(channel_id, msg)
            .await;
    }
}

fn send_redex_stream(
    redex_txs: &DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>,
    redex_id: RedexId,
    event: RedexStreamEvent,
) {
    if let Some(tx) = redex_txs.get(&redex_id) {
        let _ = tx.send(event);
    }
}

enum PersistEvent {
    BroadcastCreate(Eval),
    Log(EvalLogEntry),
    Status(EvalStatus),
    HttpResponse {
        status: u16,
        headers: HashMap<String, String>,
    },
}

/// wraps an execution handle so the caller receives events forwarded from the single
/// pre-spawn receiver instead of calling `resubscribe()` after execution has started
struct ForwardedExecutionHandle {
    inner: AnyExecutionHandle,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
    http_response: Arc<OnceLock<Arc<ExecutionEvent>>>,
    delivered_http_response: bool,
}

#[async_trait]
impl ExecutionHandle for ForwardedExecutionHandle {
    fn eval(&self) -> &Eval {
        self.inner.eval()
    }

    fn stop(&self) {
        self.inner.stop();
    }

    async fn poll(&mut self) -> ScriptResult<Arc<ExecutionEvent>> {
        match self.events.recv().await {
            Ok(ev) => {
                if matches!(&*ev, ExecutionEvent::HttpResponse(_)) {
                    self.delivered_http_response = true;
                }
                Ok(ev)
            }
            Err(RecvError::Lagged(skipped)) => {
                if !self.delivered_http_response
                    && let Some(resp) = self.http_response.get()
                {
                    self.delivered_http_response = true;
                    return Ok(Arc::clone(resp));
                }
                Err(ScriptError::BroadcastLagged(skipped))
            }
            Err(RecvError::Closed) => {
                if !self.delivered_http_response
                    && let Some(resp) = self.http_response.get()
                {
                    self.delivered_http_response = true;
                    return Ok(Arc::clone(resp));
                }
                Err(ScriptError::BroadcastRecv(RecvError::Closed.to_string()))
            }
        }
    }

    async fn done(&self) -> ScriptResult<ScriptExtracted> {
        self.inner.done().await
    }

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(Self {
            inner: self.inner.clone(),
            events: self.events.resubscribe(),
            http_response: Arc::clone(&self.http_response),
            delivered_http_response: self.delivered_http_response,
        })
    }
}

impl ServiceRedexes {
    /// spawn an eval against a specific immutable deploy
    pub async fn spawn(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        input: EvalInput,
    ) -> Result<AnyExecutionHandle> {
        let mut rd = self.globals.begin_read().await?;
        let redex = rd
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
        let deploy = rd
            .script_deploy_get(redex_id, deploy_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownDeploy)))?;
        drop(rd);

        if !matches!(input, EvalInput::Extraction) && deploy.status != RedexStatus::Valid {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::RedexNotDeployed,
            )));
        }

        let snapshot = self
            .build_snapshot(redex.repo_id, deploy.change_id, deploy.format)
            .await?;
        let loaded = self
            .load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
            .await?;

        self.spawn_loaded(redex.channel_id, redex.id, deploy.id, loaded, input)
            .await
    }

    /// trigger a manual run against the latest valid deploy
    ///
    /// honors `run_async` to either return immediately or wait for terminal completion.
    pub async fn trigger(
        &self,
        redex_id: RedexId,
        user_id: UserId,
        req: EvalCreateManual,
    ) -> Result<Eval> {
        let mut rd = self.globals.begin_read().await?;
        let redex = rd
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
        let deploy = rd
            .script_deploy_get_latest_valid(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::RedexNotDeployed)))?;
        drop(rd);

        let snapshot = self
            .build_snapshot(redex.repo_id, deploy.change_id, deploy.format)
            .await?;
        let loaded = self
            .load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
            .await?;

        self.trigger_loaded(redex.channel_id, redex.id, deploy.id, loaded, user_id, req)
            .await
    }

    pub(super) async fn trigger_loaded(
        &self,
        channel_id: ChannelId,
        redex_id: RedexId,
        deploy_id: DeployId,
        loaded: Box<dyn Executor>,
        user_id: UserId,
        req: EvalCreateManual,
    ) -> Result<Eval> {
        let input = EvalInput::Manual {
            id: req.trigger_id,
            user_id,
        };

        let (handle, mut eval_rx) = self
            .spawn_loaded_watched(channel_id, redex_id, deploy_id, loaded, input)
            .await?;

        if req.run_async {
            return Ok(handle.eval().to_owned());
        }

        let eval_id = handle.eval().id;
        let outer_timeout =
            Duration::from_millis(self.globals.config().scripts.limits.max_cpu_wall)
                .saturating_add(Duration::from_secs(5));

        let wait_result = tokio::time::timeout(outer_timeout, async {
            loop {
                {
                    let current = eval_rx.borrow_and_update();
                    if current.status.is_terminal() {
                        return current.clone();
                    }
                }
                if eval_rx.changed().await.is_err() {
                    return eval_rx.borrow().clone();
                }
            }
        })
        .await;

        match wait_result {
            Ok(eval) => Ok(eval),
            Err(_) => {
                let _ = self.stop_eval(redex_id, eval_id).await;
                Err(Error::ApiError(ApiError::with_message(
                    ErrorCode::ScriptError,
                    "redex trigger timed out".to_string(),
                )))
            }
        }
    }

    /// stop a running eval
    pub async fn stop_eval(&self, redex_id: RedexId, eval_id: EvalId) -> Result<()> {
        let (channel_id, handle, finalized, eval_tx) = {
            let Some(entry) = self.handles.get(&eval_id) else {
                return Err(Error::NotFound);
            };
            if entry.redex_id != redex_id {
                return Err(Error::NotFound);
            }
            (
                entry.channel_id,
                entry.handle.clone(),
                Arc::clone(&entry.finalized),
                entry.eval_tx.clone(),
            )
        };

        handle.stop();

        let transitioned = self
            .store
            .update_status(eval_id, EvalStatus::Stopped)
            .await?;

        finalized.store(true, Ordering::Release);
        self.handles.remove(&eval_id);

        if transitioned {
            let mut eval = handle.eval().to_owned();
            eval.status = EvalStatus::Stopped;
            eval.stopped_at = Some(Time::now_utc());

            eval_tx.send_replace(eval.clone());

            self.broadcast_redex_stream(
                redex_id,
                RedexStreamEvent::EvalUpdate {
                    eval: Box::new(eval.clone()),
                },
            );
            self.store
                .broadcast_room(
                    channel_id,
                    MessageSync::ScriptRunUpdate {
                        channel_id,
                        run: eval,
                    },
                )
                .await;
        }

        Ok(())
    }

    /// build an immutable [`RedexSnapshot`] strictly from a frozen `Change` (never reads live documents)
    pub(super) async fn build_snapshot(
        &self,
        repo_id: RepoId,
        change_id: ChangeId,
        format: RedexFormat,
    ) -> Result<RedexSnapshot> {
        let mut rd = self.globals.begin_read().await?;
        let change = rd.change_get(repo_id, change_id).await?;
        let db_files = rd.change_files(repo_id, change_id).await?;

        let default_name = match format {
            RedexFormat::Javascript => "index.js",
            RedexFormat::Webassembly => "index.wasm",
        };

        let entrypoint = change
            .entrypoint_id
            .filter(|ep| {
                db_files
                    .iter()
                    .any(|f| f.id == *ep && !matches!(f.content, DbChangeFileContent::Directory))
            })
            .or_else(|| {
                db_files
                    .iter()
                    .find(|f| {
                        f.parent_id.is_none()
                            && f.name == default_name
                            && !matches!(f.content, DbChangeFileContent::Directory)
                    })
                    .map(|f| f.id)
            })
            .ok_or_else(|| {
                Error::BadRequest(format!(
                    "no entrypoint file found (expected entrypoint_id or root '{default_name}')"
                ))
            })?;

        let srv = self.globals.services();
        let mut files = Vec::with_capacity(db_files.len());
        for f in db_files {
            let content = match f.content {
                DbChangeFileContent::Document { snapshot_id, .. } => {
                    let snap = rd.document_snapshot_get(snapshot_id).await?;
                    match content_from_snapshot(DocumentKind::Plain, &snap.snapshot)? {
                        DocumentContent::Plain { content } => Some(content.into_bytes()),
                        DocumentContent::Prose { .. } => Some(Vec::new()),
                    }
                }
                DbChangeFileContent::Media { media_id } => {
                    let item = srv.media.get(media_id).await?;
                    let bytes = item.download_bytes().await?;
                    Some(bytes.to_vec())
                }
                DbChangeFileContent::Directory => None,
            };

            files.push(RedexSnapshotFile {
                id: f.id,
                parent_id: f.parent_id,
                name: f.name,
                content,
            });
        }

        Ok(RedexSnapshot { entrypoint, files })
    }

    pub(super) async fn load_snapshot(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        format: RedexFormat,
        snapshot: RedexSnapshot,
    ) -> Result<Box<dyn Executor>> {
        let engine = self.engine()?;
        let loaded = match format {
            RedexFormat::Javascript => engine.load_js(redex_id, deploy_id, snapshot).await?,
            RedexFormat::Webassembly => engine.load_wasm(redex_id, deploy_id, snapshot).await?,
        };
        Ok(loaded)
    }

    pub(super) async fn spawn_loaded(
        &self,
        channel_id: ChannelId,
        redex_id: RedexId,
        deploy_id: DeployId,
        loaded: Box<dyn Executor>,
        input: EvalInput,
    ) -> Result<AnyExecutionHandle> {
        let (handle, _) = self
            .spawn_loaded_watched(channel_id, redex_id, deploy_id, loaded, input)
            .await?;
        Ok(handle)
    }

    async fn spawn_loaded_watched(
        &self,
        channel_id: ChannelId,
        redex_id: RedexId,
        deploy_id: DeployId,
        loaded: Box<dyn Executor>,
        input: EvalInput,
    ) -> Result<(AnyExecutionHandle, watch::Receiver<Eval>)> {
        let eval_id = EvalId::new();

        let eval = Eval {
            id: eval_id,
            redex_id,
            deploy_id,
            created_at: Time::now_utc(),
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.clone().into(),
        };

        self.store.create_eval(&eval).await?;

        self.broadcast_redex_stream(
            redex_id,
            RedexStreamEvent::EvalCreate {
                eval: Box::new(eval.clone()),
            },
        );

        let handle = match loaded.spawn(input, eval_id).await {
            Ok(handle) => handle,
            Err(err) => {
                self.store
                    .broadcast_room(
                        channel_id,
                        MessageSync::ScriptRunCreate {
                            channel_id,
                            run: eval.clone(),
                        },
                    )
                    .await;
                let transitioned = self
                    .store
                    .update_status(eval_id, EvalStatus::Crashed)
                    .await
                    .unwrap_or(false);
                if transitioned {
                    let mut failed_eval = eval;
                    failed_eval.status = EvalStatus::Crashed;
                    failed_eval.stopped_at = Some(Time::now_utc());
                    self.broadcast_redex_stream(
                        redex_id,
                        RedexStreamEvent::EvalUpdate {
                            eval: Box::new(failed_eval.clone()),
                        },
                    );
                    self.store
                        .broadcast_room(
                            channel_id,
                            MessageSync::ScriptRunUpdate {
                                channel_id,
                                run: failed_eval,
                            },
                        )
                        .await;
                }
                return Err(err.into());
            }
        };
        let finalized = Arc::new(AtomicBool::new(false));
        let created_eval = eval.clone();
        let (eval_tx, eval_rx) = watch::channel(eval);
        self.handles.insert(
            eval_id,
            ActiveEval {
                redex_id,
                deploy_id,
                channel_id,
                handle: handle.clone(),
                finalized: Arc::clone(&finalized),
                eval_tx: eval_tx.clone(),
            },
        );
        let (caller_tx, caller_rx) = broadcast::channel::<Arc<ExecutionEvent>>(1024);
        let http_response: Arc<OnceLock<Arc<ExecutionEvent>>> = Arc::new(OnceLock::new());
        let caller_handle: AnyExecutionHandle = Box::new(ForwardedExecutionHandle {
            inner: handle.clone(),
            events: caller_rx,
            http_response: Arc::clone(&http_response),
            delivered_http_response: false,
        });
        let (persist_tx, mut persist_rx) = mpsc::unbounded_channel::<PersistEvent>();
        let _ = persist_tx.send(PersistEvent::BroadcastCreate(created_eval));

        let initial_input = handle.eval().input.clone();
        let created_at = handle.eval().created_at;
        let mut event_handle = handle;
        let reader_redex_txs = Arc::clone(&self.redex_txs);

        // fast reader: forwards events to callers without awaiting DB or room broadcasts
        tokio::spawn(async move {
            let mut next_log_id: u64 = 0;

            loop {
                let event = match event_handle.poll().await {
                    Ok(ev) => ev,
                    Err(ScriptError::BroadcastLagged(skipped)) => {
                        warn!("eval {eval_id} event stream lagged by {skipped} events");
                        continue;
                    }
                    Err(_) => break,
                };

                match &*event {
                    ExecutionEvent::Log(entry) => {
                        let mut entry = entry.clone();
                        entry.id = next_log_id;
                        next_log_id += 1;

                        let _ = caller_tx.send(Arc::new(ExecutionEvent::Log(entry.clone())));
                        send_redex_stream(
                            &reader_redex_txs,
                            redex_id,
                            RedexStreamEvent::LogCreate {
                                eval_id,
                                entry: entry.clone(),
                            },
                        );
                        let _ = persist_tx.send(PersistEvent::Log(entry));
                    }
                    ExecutionEvent::Status(status) => {
                        let is_terminal = status.is_terminal();
                        let _ = caller_tx.send(Arc::clone(&event));
                        let _ = persist_tx.send(PersistEvent::Status(status.clone()));
                        if is_terminal {
                            break;
                        }
                    }
                    ExecutionEvent::Extracted(_) => {
                        let _ = caller_tx.send(Arc::clone(&event));
                    }
                    ExecutionEvent::HttpResponse(response) => {
                        let _ = http_response.set(Arc::clone(&event));
                        let _ = caller_tx.send(Arc::clone(&event));

                        let headers = response
                            .headers()
                            .iter()
                            .filter_map(|(name, value)| {
                                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                            })
                            .collect();
                        let _ = persist_tx.send(PersistEvent::HttpResponse {
                            status: response.status().as_u16(),
                            headers,
                        });
                    }
                }
            }
        });

        let handles = Arc::clone(&self.handles);
        let redex_txs = Arc::clone(&self.redex_txs);
        let store = Arc::clone(&self.store);

        // ordered persistence worker: persists logs, statuses, metadata, and room broadcasts
        tokio::spawn(async move {
            let mut current_input = initial_input;
            let mut pending_logs: Vec<EvalLogEntry> = Vec::new();

            loop {
                let next_msg = if pending_logs.is_empty() {
                    persist_rx.recv().await
                } else {
                    tokio::select! {
                        msg = persist_rx.recv() => msg,
                        _ = tokio::time::sleep(LOG_FLUSH_INTERVAL) => {
                            flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                            continue;
                        }
                    }
                };

                let Some(msg) = next_msg else {
                    break;
                };

                match msg {
                    PersistEvent::BroadcastCreate(created) => {
                        store
                            .broadcast_room(
                                channel_id,
                                MessageSync::ScriptRunCreate {
                                    channel_id,
                                    run: created,
                                },
                            )
                            .await;
                    }
                    PersistEvent::Log(entry) => {
                        pending_logs.push(entry);
                        if pending_logs.len() >= LOG_BATCH_SIZE {
                            flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                        }
                    }
                    PersistEvent::Status(status) => {
                        let is_terminal = status.is_terminal();

                        if is_terminal {
                            flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                        }

                        if finalized.load(Ordering::Acquire) {
                            if is_terminal {
                                break;
                            }
                            continue;
                        }

                        let transitioned = store
                            .update_status(eval_id, status.clone())
                            .await
                            .unwrap_or(false);

                        if transitioned && is_terminal {
                            finalized.store(true, Ordering::Release);
                        }

                        if !transitioned {
                            if is_terminal {
                                break;
                            }
                            continue;
                        }

                        let stopped_at = is_terminal.then(Time::now_utc);
                        let updated_eval = Eval {
                            id: eval_id,
                            redex_id,
                            deploy_id,
                            created_at,
                            stopped_at,
                            status,
                            input: current_input.clone(),
                        };

                        eval_tx.send_replace(updated_eval.clone());

                        send_redex_stream(
                            &redex_txs,
                            redex_id,
                            RedexStreamEvent::EvalUpdate {
                                eval: Box::new(updated_eval.clone()),
                            },
                        );
                        store
                            .broadcast_room(
                                channel_id,
                                MessageSync::ScriptRunUpdate {
                                    channel_id,
                                    run: updated_eval,
                                },
                            )
                            .await;

                        if is_terminal {
                            break;
                        }
                    }
                    PersistEvent::HttpResponse { status, headers } => {
                        if let EvalInputSummary::Http { request } = &mut current_input {
                            request.response_status = status;
                            request.response_headers = headers;

                            let _ = store.update_input(eval_id, &current_input).await;
                        }
                    }
                }
            }

            flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
            handles.remove(&eval_id);
        });

        Ok((caller_handle, eval_rx))
    }
}

async fn flush_eval_logs(
    store: &dyn EvalStore,
    eval_id: EvalId,
    pending_logs: &mut Vec<EvalLogEntry>,
) {
    if pending_logs.is_empty() {
        return;
    }
    let batch = std::mem::take(pending_logs);
    if let Err(err) = store.insert_logs(eval_id, &batch).await {
        warn!(
            "failed to insert {} log entries for eval {eval_id}: {err}",
            batch.len()
        );
    }
}
