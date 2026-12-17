mod persistence;

use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::redex::{
    Deploy, Eval, EvalCreateManual, EvalInput, EvalInputSummary, EvalLogEntry, EvalOutcome, Redex,
    RedexFormat, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{
    ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use dashmap::DashMap;
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::DbChangeFileContent;
use lamprey_script::engine::{AnyExecutionHandle, ExecutionEvent, ScriptExtracted};
use lamprey_script::{
    Error as ScriptError, ExecutionHandle, Executor, RedexSnapshot, RedexSnapshotFile,
    Result as ScriptResult,
};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time::{Instant, timeout, timeout_at};
use tracing::warn;

use crate::prelude::*;
use crate::services::documents::util::content_from_snapshot;

use self::persistence::{
    BoundedLogQueue, LifecycleEvent, PersistenceWorker, TerminalPersistOutcome,
    load_or_build_terminal_eval, persist_terminal_outcome, publish_terminal_notifications,
};
#[cfg(test)]
pub(super) use self::persistence::{MAX_PENDING_LOG_BYTES, MAX_PENDING_LOG_ENTRIES};
use super::{RedexStreamEvent, ServiceRedexes};

pub(in crate::services::redexes) const STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);

type StopWaiter = oneshot::Sender<Result<()>>;

#[derive(Clone, Debug)]
pub(super) enum EvalWatchState {
    Snapshot(Eval),
    Failed(String),
}

pub(super) struct ActiveEval {
    redex_id: RedexId,
    deploy_id: DeployId,
    handle: AnyExecutionHandle,
    stop_tx: mpsc::UnboundedSender<StopWaiter>,
}

pub(super) struct StopTarget {
    eval_id: EvalId,
    handle: AnyExecutionHandle,
    stop_tx: mpsc::UnboundedSender<StopWaiter>,
}

impl ActiveEval {
    fn to_stop_target(&self, eval_id: EvalId) -> StopTarget {
        StopTarget {
            eval_id,
            handle: self.handle.clone(),
            stop_tx: self.stop_tx.clone(),
        }
    }
}

#[async_trait]
pub(super) trait EvalStore: Send + Sync {
    async fn get_redex(&self, redex_id: RedexId) -> Result<Option<Redex>>;
    async fn delete_redex(&self, redex_id: RedexId) -> Result<()>;
    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>>;
    async fn get_latest_valid_deploy(&self, redex_id: RedexId) -> Result<Option<Deploy>>;
    async fn create_deploy(&self, deploy: &Deploy) -> Result<()>;
    async fn delete_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<()>;
    async fn ensure_deploy_live(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        manual_trigger: bool,
    ) -> Result<()>;
    async fn load_snapshot_for_change(
        &self,
        srv: &ServiceRedexes,
        repo_id: RepoId,
        change_id: ChangeId,
        format: RedexFormat,
    ) -> Result<RedexSnapshot>;
    async fn create_eval(&self, eval: &Eval) -> Result<()>;
    async fn get_eval(&self, eval_id: EvalId) -> Result<Option<Eval>>;
    async fn mark_started(&self, eval_id: EvalId) -> Result<Option<Time>>;
    async fn finish_eval(&self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool>;
    async fn update_input(&self, eval_id: EvalId, input: &EvalInputSummary) -> Result<()>;
    async fn insert_logs(&self, eval_id: EvalId, entries: &[EvalLogEntry]) -> Result<()>;
    async fn broadcast_room(&self, channel_id: ChannelId, msg: MessageSync);
    async fn broadcast_redex_update(&self, redex_id: RedexId);
}

pub(super) struct GlobalsEvalStore(pub(super) Globals);

#[async_trait]
impl EvalStore for GlobalsEvalStore {
    async fn get_redex(&self, redex_id: RedexId) -> Result<Option<Redex>> {
        let mut rd = self.0.begin_read().await?;
        rd.script_get(redex_id).await
    }

    async fn delete_redex(&self, redex_id: RedexId) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_delete(redex_id).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn get_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<Option<Deploy>> {
        let mut rd = self.0.begin_read().await?;
        rd.script_deploy_get(redex_id, deploy_id).await
    }

    async fn get_latest_valid_deploy(&self, redex_id: RedexId) -> Result<Option<Deploy>> {
        let mut rd = self.0.begin_read().await?;
        rd.script_deploy_get_latest_valid(redex_id).await
    }

    async fn create_deploy(&self, deploy: &Deploy) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_deploy_create(deploy).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn delete_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_deploy_delete(redex_id, deploy_id).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn ensure_deploy_live(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        manual_trigger: bool,
    ) -> Result<()> {
        let mut rd = self.0.begin_read().await?;
        if rd.script_get(redex_id).await?.is_none() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownRedex,
            )));
        }
        if rd.script_deploy_get(redex_id, deploy_id).await?.is_none() {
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
        srv.build_snapshot(repo_id, change_id, format).await
    }

    async fn create_eval(&self, eval: &Eval) -> Result<()> {
        let mut txn = self.0.begin().await?;
        txn.script_run_create(eval).await?;
        txn.commit().await?;
        Ok(())
    }

    async fn get_eval(&self, eval_id: EvalId) -> Result<Option<Eval>> {
        let mut rd = self.0.begin_read().await?;
        rd.script_run_get(eval_id).await
    }

    async fn mark_started(&self, eval_id: EvalId) -> Result<Option<Time>> {
        let mut txn = self.0.begin().await?;
        let started_at = txn.script_run_mark_started(eval_id).await?;
        txn.commit().await?;
        Ok(started_at)
    }

    async fn finish_eval(&self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool> {
        let mut txn = self.0.begin().await?;
        let updated = txn.script_run_finish(eval_id, outcome).await?;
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

    async fn broadcast_redex_update(&self, redex_id: RedexId) {
        self.0
            .services()
            .redexes
            .broadcast_redex_update(redex_id)
            .await;
    }
}

fn stop_timeout_error(eval_id: EvalId) -> Error {
    Error::Internal(format!(
        "timed out waiting for eval {eval_id} to confirm stop"
    ))
}

async fn confirm_stop(
    store: &dyn EvalStore,
    eval_id: EvalId,
    confirm_rx: oneshot::Receiver<Result<()>>,
    deadline: Instant,
) -> Result<()> {
    match timeout_at(deadline, async {
        match confirm_rx.await {
            Ok(res) => res,
            Err(_) => reconcile_closed_stop(store, eval_id).await,
        }
    })
    .await
    {
        Ok(res) => res,
        Err(_) => Err(stop_timeout_error(eval_id)),
    }
}

pub(super) fn collect_redex_stop_targets(
    handles: &DashMap<EvalId, ActiveEval>,
    redex_id: RedexId,
) -> Vec<StopTarget> {
    handles
        .iter()
        .filter(|entry| entry.value().redex_id == redex_id)
        .map(|entry| entry.value().to_stop_target(*entry.key()))
        .collect()
}

pub(super) fn collect_deploy_stop_targets(
    handles: &DashMap<EvalId, ActiveEval>,
    redex_id: RedexId,
    deploy_id: DeployId,
) -> Vec<StopTarget> {
    handles
        .iter()
        .filter(|entry| entry.value().redex_id == redex_id && entry.value().deploy_id == deploy_id)
        .map(|entry| entry.value().to_stop_target(*entry.key()))
        .collect()
}

pub(super) async fn stop_targets(store: &dyn EvalStore, targets: Vec<StopTarget>) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }

    // Signal all targets before waiting and share one absolute deadline across the batch.
    let deadline = Instant::now() + STOP_CONFIRM_TIMEOUT;
    for target in &targets {
        target.handle.stop();
    }

    let mut pending = Vec::with_capacity(targets.len());
    let mut closed_ids = Vec::new();
    for target in targets {
        let (confirm_tx, confirm_rx) = oneshot::channel();
        if target.stop_tx.send(confirm_tx).is_ok() {
            pending.push((target.eval_id, confirm_rx));
        } else {
            closed_ids.push(target.eval_id);
        }
    }

    let mut first_err: Option<Error> = None;
    for (eval_id, confirm_rx) in pending {
        if let Err(err) = confirm_stop(store, eval_id, confirm_rx, deadline).await
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }

    for eval_id in closed_ids {
        let outcome = match timeout_at(deadline, reconcile_closed_stop(store, eval_id)).await {
            Ok(res) => res,
            Err(_) => Err(stop_timeout_error(eval_id)),
        };
        if let Err(err) = outcome
            && first_err.is_none()
        {
            first_err = Some(err);
        }
    }

    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn reconcile_closed_stop(store: &dyn EvalStore, eval_id: EvalId) -> Result<()> {
    match store.get_eval(eval_id).await? {
        Some(eval) if eval.is_terminal() => Ok(()),
        Some(eval) => Err(Error::Internal(format!(
            "eval {eval_id} persistence owner exited before termination (started={})",
            eval.started_at.is_some()
        ))),
        None => Err(Error::NotFound),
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

/// wraps an execution handle so callers read from the single pre-spawn event receiver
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

    async fn terminated(&self) -> ScriptResult<EvalOutcome> {
        self.inner.terminated().await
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
        let redex = self
            .store
            .get_redex(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
        let deploy = self
            .store
            .get_deploy(redex_id, deploy_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownDeploy)))?;

        if !matches!(input, EvalInput::Extraction) && deploy.status != RedexStatus::Valid {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::RedexNotDeployed,
            )));
        }

        let snapshot = self
            .store
            .load_snapshot_for_change(self, redex.repo_id, deploy.change_id, deploy.format)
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
        let redex = self
            .store
            .get_redex(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
        let deploy = self
            .store
            .get_latest_valid_deploy(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::RedexNotDeployed)))?;

        let snapshot = self
            .store
            .load_snapshot_for_change(self, redex.repo_id, deploy.change_id, deploy.format)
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

        let wait_result = timeout(outer_timeout, async {
            loop {
                {
                    let current = eval_rx.borrow_and_update();
                    match &*current {
                        EvalWatchState::Snapshot(eval) if eval.is_terminal() => {
                            return Ok(eval.clone());
                        }
                        EvalWatchState::Failed(msg) => {
                            return Err(Error::Internal(msg.clone()));
                        }
                        EvalWatchState::Snapshot(_) => {}
                    }
                }
                if eval_rx.changed().await.is_err() {
                    return match eval_rx.borrow().clone() {
                        EvalWatchState::Snapshot(eval) if eval.is_terminal() => Ok(eval),
                        EvalWatchState::Failed(msg) => Err(Error::Internal(msg)),
                        EvalWatchState::Snapshot(eval) => Err(Error::Internal(format!(
                            "eval {} watch closed before termination (started={})",
                            eval.id,
                            eval.started_at.is_some()
                        ))),
                    };
                }
            }
        })
        .await;

        match wait_result {
            Ok(res) => res,
            Err(_) => {
                let _ = self.stop_eval(redex_id, eval_id).await;
                Err(Error::ApiError(ApiError::with_message(
                    ErrorCode::ScriptError,
                    "redex trigger timed out".to_string(),
                )))
            }
        }
    }

    /// request interruption of a running eval and await durable terminal confirmation
    pub async fn stop_eval(&self, redex_id: RedexId, eval_id: EvalId) -> Result<()> {
        let target = {
            let Some(entry) = self.handles.get(&eval_id) else {
                return Err(Error::NotFound);
            };
            if entry.redex_id != redex_id {
                return Err(Error::NotFound);
            }
            entry.to_stop_target(eval_id)
        };

        stop_targets(&*self.store, vec![target]).await
    }

    /// build an immutable snapshot strictly from a frozen repo change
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

    pub(super) async fn spawn_loaded_watched(
        &self,
        channel_id: ChannelId,
        redex_id: RedexId,
        deploy_id: DeployId,
        loaded: Box<dyn Executor>,
        input: EvalInput,
    ) -> Result<(AnyExecutionHandle, watch::Receiver<EvalWatchState>)> {
        let lock = self.acquire_redex_lock(redex_id);
        let _guard = lock.read().await;

        let manual_trigger = matches!(input, EvalInput::Manual { .. });
        self.store
            .ensure_deploy_live(redex_id, deploy_id, manual_trigger)
            .await?;

        let eval_id = EvalId::new();

        let eval = Eval {
            id: eval_id,
            redex_id,
            deploy_id,
            created_at: Time::now_utc(),
            started_at: None,
            result: None,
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
                match persist_terminal_outcome(&*self.store, eval_id, EvalOutcome::Crashed).await {
                    TerminalPersistOutcome::Transitioned => {
                        let failed_eval =
                            load_or_build_terminal_eval(&*self.store, eval, EvalOutcome::Crashed)
                                .await;
                        publish_terminal_notifications(
                            &*self.store,
                            &self.redex_txs,
                            channel_id,
                            redex_id,
                            failed_eval,
                        )
                        .await;
                    }
                    TerminalPersistOutcome::AlreadyTerminal(Some(recovered)) => {
                        publish_terminal_notifications(
                            &*self.store,
                            &self.redex_txs,
                            channel_id,
                            redex_id,
                            recovered,
                        )
                        .await;
                    }
                    TerminalPersistOutcome::AlreadyTerminal(None) => {
                        warn!(
                            "eval {eval_id} spawn failed ({err}) and Crashed status could not be confirmed in storage"
                        );
                        return Err(Error::Internal(format!(
                            "eval {eval_id} spawn failed ({err}) and failed to confirm Crashed status in storage"
                        )));
                    }
                    TerminalPersistOutcome::Failed(persist_err) => {
                        warn!(
                            "eval {eval_id} spawn failed ({err}) and failed to persist Crashed status: {persist_err}"
                        );
                        return Err(Error::Internal(format!(
                            "eval {eval_id} spawn failed ({err}) and failed to persist Crashed status ({persist_err})"
                        )));
                    }
                }
                return Err(err.into());
            }
        };

        let created_eval = eval.clone();
        let (eval_tx, eval_rx) = watch::channel(EvalWatchState::Snapshot(eval));
        let (stop_tx, stop_rx) = mpsc::unbounded_channel::<StopWaiter>();
        let (lifecycle_tx, lifecycle_rx) = mpsc::unbounded_channel::<LifecycleEvent>();
        let log_queue = Arc::new(BoundedLogQueue::new());

        let _ = lifecycle_tx.send(LifecycleEvent::BroadcastCreate(created_eval));

        self.handles.insert(
            eval_id,
            ActiveEval {
                redex_id,
                deploy_id,
                handle: handle.clone(),
                stop_tx,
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

        let initial_input = handle.eval().input.clone();
        let created_at = handle.eval().created_at;
        let mut event_handle = handle;
        let reader_redex_txs = Arc::clone(&self.redex_txs);
        let reader_logs = Arc::clone(&log_queue);

        tokio::spawn(async move {
            let mut next_log_id: u64 = 0;
            let mut saw_terminal = false;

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
                        reader_logs.push(entry);
                    }
                    ExecutionEvent::Started => {
                        let _ = caller_tx.send(Arc::clone(&event));
                        let _ = lifecycle_tx.send(LifecycleEvent::Started);
                    }
                    ExecutionEvent::Finished(outcome) => {
                        let terminal = match event_handle.terminated().await {
                            Ok(ack) => ack,
                            Err(_) => *outcome,
                        };
                        let _ = caller_tx.send(Arc::new(ExecutionEvent::Finished(terminal)));
                        let _ = lifecycle_tx.send(LifecycleEvent::Finished(terminal));
                        saw_terminal = true;
                        break;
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
                        let _ = lifecycle_tx.send(LifecycleEvent::HttpResponse {
                            status: response.status().as_u16(),
                            headers,
                        });
                    }
                }
            }

            if !saw_terminal && let Ok(terminal) = event_handle.terminated().await {
                let _ = caller_tx.send(Arc::new(ExecutionEvent::Finished(terminal)));
                let _ = lifecycle_tx.send(LifecycleEvent::Finished(terminal));
                saw_terminal = true;
            }

            let _ = lifecycle_tx.send(LifecycleEvent::StreamClosed { saw_terminal });
        });

        PersistenceWorker::new(
            eval_id,
            redex_id,
            deploy_id,
            channel_id,
            created_at,
            initial_input,
            log_queue,
            eval_tx,
            Arc::clone(&self.handles),
            Arc::clone(&self.redex_txs),
            Arc::clone(&self.store),
        )
        .spawn(lifecycle_rx, stop_rx);

        Ok((caller_handle, eval_rx))
    }
}
