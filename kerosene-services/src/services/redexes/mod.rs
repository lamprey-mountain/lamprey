mod eval;
mod eval_persist;
#[cfg(test)]
mod eval_tests;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicBool, Ordering};

use common::v1::types::redex::{
    Deploy, DeployCreate, DeploySource, Eval, EvalInput, EvalLogEntry, EvalStatus, Redex,
    RedexCreate, RedexFormat, RedexMetadata, RedexStatus, RedexUpdate,
};
use common::v1::types::repo::{ChangeSource, FileContentCreate, FileCreate, RepoKind, RepoOwner};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use dashmap::DashMap;
use kerosene_core::config::Config;
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::DbRepoCreate;
use lamprey_script::engine::AnyExecutionHandle;
use lamprey_script::{Engine, Limits};
use nanoid::nanoid;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, watch};
use tracing::warn;

use crate::prelude::*;
use crate::services::documents::ServiceDocuments;

/// live event delivered on `StreamHeader::Redex`
#[derive(Clone, Debug)]
pub enum RedexStreamEvent {
    EvalCreate {
        eval: Box<Eval>,
    },
    EvalUpdate {
        eval: Box<Eval>,
    },
    LogCreate {
        eval_id: EvalId,
        entry: EvalLogEntry,
    },
}

/// RAII subscription to live eval & log events for a single redex (`StreamHeader::Redex`)
///
/// automatically prunes the per-redex broadcast channel entry once the last subscriber drops.
pub struct RedexSubscription {
    redex_id: RedexId,
    rx: Option<broadcast::Receiver<RedexStreamEvent>>,
    redex_txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>>,
}

impl RedexSubscription {
    pub async fn recv(&mut self) -> CoreResult<RedexStreamEvent, RecvError> {
        match self.rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => Err(RecvError::Closed),
        }
    }
}

impl Drop for RedexSubscription {
    fn drop(&mut self) {
        self.rx.take();
        self.redex_txs
            .remove_if(&self.redex_id, |_, tx| tx.receiver_count() == 0);
    }
}

#[derive(Clone, Debug)]
pub(super) enum EvalWatchState {
    Snapshot(Eval),
    Failed(String),
}

pub(super) struct ActiveEval {
    pub(super) redex_id: RedexId,
    pub(super) deploy_id: DeployId,
    pub(super) channel_id: ChannelId,
    pub(super) handle: AnyExecutionHandle,
    pub(super) finalized: Arc<AtomicBool>,
    pub(super) eval_tx: watch::Sender<EvalWatchState>,
}

/// the service that manages redexes, immutable deploys, and eval executions
pub struct ServiceRedexes {
    pub(super) globals: Globals,
    pub(super) engine: Option<Engine>,
    pub(super) handles: Arc<DashMap<EvalId, ActiveEval>>,
    pub(super) redex_txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>>,
    store: Arc<dyn eval::EvalStore>,
}

impl ServiceRedexes {
    /// initialize the script engine during server startup, propagating Wasmtime/QuickJS init errors
    pub fn init_engine(config: &Config) -> Result<Option<Engine>> {
        if !config.scripts.enabled {
            return Ok(None);
        }
        let engine = Engine::new(Limits::strict())
            .map_err(|err| Error::Internal(format!("failed to initialize redex engine: {err}")))?;
        Ok(Some(engine))
    }

    pub fn new(globals: Globals, engine: Option<Engine>) -> Self {
        let store = Arc::new(eval::GlobalsEvalStore(globals.clone()));
        Self {
            globals,
            engine,
            handles: Arc::new(DashMap::new()),
            redex_txs: Arc::new(DashMap::new()),
            store,
        }
    }

    #[cfg(test)]
    fn new_with_store(
        globals: Globals,
        engine: Option<Engine>,
        store: Arc<dyn eval::EvalStore>,
    ) -> Self {
        Self {
            globals,
            engine,
            handles: Arc::new(DashMap::new()),
            redex_txs: Arc::new(DashMap::new()),
            store,
        }
    }

    pub(super) fn engine(&self) -> Result<&Engine> {
        self.engine
            .as_ref()
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::Unimplemented)))
    }

    /// subscribe to live eval & log events for a single redex (`StreamHeader::Redex`)
    pub fn subscribe_redex(&self, redex_id: RedexId) -> RedexSubscription {
        let rx = self
            .redex_txs
            .entry(redex_id)
            .or_insert_with(|| broadcast::channel(128).0)
            .subscribe();
        RedexSubscription {
            redex_id,
            rx: Some(rx),
            redex_txs: Arc::clone(&self.redex_txs),
        }
    }

    pub(super) fn broadcast_redex_stream(&self, redex_id: RedexId, event: RedexStreamEvent) {
        if let Some(tx) = self.redex_txs.get(&redex_id) {
            let _ = tx.send(event);
        }
    }

    /// broadcast a channel-scoped message sync event to the owning room
    pub async fn broadcast_room(&self, channel_id: ChannelId, msg: MessageSync) {
        let chan = self
            .globals
            .services()
            .channels
            .get(channel_id, None)
            .await
            .ok();
        if let Some(room_id) = chan.and_then(|c| c.room_id) {
            let _ = self.globals.messaging().broadcast_room(room_id, msg).await;
        }
    }

    async fn broadcast_redex_update(&self, redex_id: RedexId) {
        let mut rd = match self.globals.begin_read().await {
            Ok(rd) => rd,
            Err(err) => {
                warn!("failed to begin read for redex {redex_id} sync update: {err}");
                return;
            }
        };
        match rd.script_get(redex_id).await {
            Ok(Some(full_redex)) => {
                drop(rd);
                self.broadcast_room(
                    full_redex.channel_id,
                    MessageSync::ScriptUpdate { script: full_redex },
                )
                .await;
            }
            Ok(None) => {}
            Err(err) => warn!("failed to load redex {redex_id} for sync update: {err}"),
        }
    }

    /// create a new redex with its owning `Files` repo and `"production"` default bookmark
    ///
    /// commits redex, repo, and any initial files atomically in one transaction. if `req.files`
    /// is non-empty, triggers an initial deploy before broadcasting `ScriptCreate`.
    pub async fn create_redex(
        &self,
        user_id: UserId,
        channel_id: ChannelId,
        req: RedexCreate,
    ) -> Result<Redex> {
        let has_initial_files = !req.files.is_empty();
        let initial_files = if has_initial_files {
            req.files
        } else if req.format == RedexFormat::Javascript {
            vec![FileCreate {
                parent_id: None,
                name: "index.js".to_string(),
                content: FileContentCreate::Empty,
            }]
        } else {
            vec![]
        };

        ServiceDocuments::validate_initial_files(&initial_files)?;

        let redex_id = RedexId::new();
        let repo_id = RepoId::new();
        let bookmark_id = BookmarkId::new();
        let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyz0123456789".chars().collect();
        let shortname = nanoid!(12, &alphabet);

        let srv = self.globals.services();
        let mut txn = self.globals.begin().await?;
        txn.script_create(
            redex_id, &shortname, channel_id, repo_id, req.format, user_id,
        )
        .await?;
        let (_, bookmark, _) = txn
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
            .await?;

        let seeded_change_id = if !initial_files.is_empty() {
            Some(
                srv.documents
                    .seed_initial_files_in_tx(
                        &mut *txn,
                        user_id,
                        repo_id,
                        bookmark_id,
                        bookmark.head_id,
                        &initial_files,
                    )
                    .await?,
            )
        } else {
            None
        };

        txn.commit().await?;

        if has_initial_files {
            let source = match seeded_change_id {
                Some(change_id) => DeploySource::Change { change_id },
                None => DeploySource::Bookmark { bookmark_id },
            };
            // Suppress intermediate ScriptUpdate so clients receive ScriptCreate first with the final deploy
            self.deploy_internal(
                user_id,
                redex_id,
                DeployCreate {
                    source: Some(source),
                    process_async: false,
                },
                false,
            )
            .await?;
        }

        let redex = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

        self.broadcast_room(
            channel_id,
            MessageSync::ScriptCreate {
                script: redex.clone(),
            },
        )
        .await;

        Ok(redex)
    }

    /// update redex settings (such as format)
    pub async fn update_redex(&self, redex_id: RedexId, update: RedexUpdate) -> Result<Redex> {
        let existing = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

        if let Some(format) = update.format {
            let mut txn = self.globals.begin().await?;
            txn.script_update_format(redex_id, format).await?;
            txn.commit().await?;
        }

        let updated = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .unwrap_or(existing);

        self.broadcast_room(
            updated.channel_id,
            MessageSync::ScriptUpdate {
                script: updated.clone(),
            },
        )
        .await;

        Ok(updated)
    }

    /// soft-delete a redex, stop active evals, close live stream subscribers, and evict caches
    pub async fn delete_redex(&self, redex_id: RedexId) -> Result<Redex> {
        let redex = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

        let mut txn = self.globals.begin().await?;
        txn.script_delete(redex_id).await?;
        txn.commit().await?;

        let eval_ids: Vec<EvalId> = self
            .handles
            .iter()
            .filter(|entry| entry.value().redex_id == redex_id)
            .map(|entry| *entry.key())
            .collect();
        for eval_id in eval_ids {
            if let Some((_, active)) = self.handles.remove(&eval_id) {
                active.finalized.store(true, Ordering::Release);
                active.handle.stop();
                active.eval_tx.send_modify(|state| {
                    if let EvalWatchState::Snapshot(eval) = state {
                        eval.status = EvalStatus::Stopped;
                        eval.stopped_at = Some(Time::now_utc());
                    }
                });
            }
        }

        // Drop the broadcast sender so active StreamHeader::Redex subscribers observe Closed
        self.redex_txs.remove(&redex_id);

        if let Some(engine) = &self.engine {
            engine.unload_redex(redex_id);
        }

        self.broadcast_room(
            redex.channel_id,
            MessageSync::ScriptDelete {
                channel_id: redex.channel_id,
                redex_id,
            },
        )
        .await;

        Ok(redex)
    }

    /// flush a bookmark into a frozen `Change` (or pin an existing `ChangeId`), extract, and activate a `Deploy`
    pub async fn deploy(
        &self,
        user_id: UserId,
        redex_id: RedexId,
        req: DeployCreate,
    ) -> Result<Deploy> {
        self.deploy_internal(user_id, redex_id, req, true).await
    }

    async fn deploy_internal(
        &self,
        user_id: UserId,
        redex_id: RedexId,
        req: DeployCreate,
        broadcast: bool,
    ) -> Result<Deploy> {
        let redex = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

        let srv = self.globals.services();
        let source = req.source.unwrap_or(DeploySource::Bookmark {
            bookmark_id: redex.default_bookmark_id,
        });

        let (change_id, format) = self
            .resolve_deploy_target(user_id, &redex, source, |change_id| async move {
                srv.documents
                    .authorize_change_read(user_id, redex.repo_id, change_id)
                    .await?;
                Ok(())
            })
            .await?;

        let deploy = self
            .create_deploy_record(user_id, redex_id, change_id, format)
            .await?;

        if req.process_async {
            if broadcast {
                self.broadcast_redex_update(redex.id).await;
            }
            let globals = self.globals.clone();
            let deploy_clone = deploy.clone();
            tokio::spawn(async move {
                if let Err(err) = globals
                    .services()
                    .redexes
                    .extract_and_finalize_deploy(redex, deploy_clone, broadcast)
                    .await
                {
                    warn!("async deploy extraction failed: {err}");
                }
            });
            Ok(deploy)
        } else {
            self.extract_and_finalize_deploy(redex, deploy, broadcast)
                .await
        }
    }

    /// resolve `(change_id, format)` for a deploy source, copying the target deploy's frozen
    /// format when rolling back via `DeploySource::Deploy`
    pub(super) async fn resolve_deploy_target<F, Fut>(
        &self,
        user_id: UserId,
        redex: &Redex,
        source: DeploySource,
        authorize_change: F,
    ) -> Result<(ChangeId, RedexFormat)>
    where
        F: FnOnce(ChangeId) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        match source {
            DeploySource::Bookmark { bookmark_id } => {
                let srv = self.globals.services();
                let (_, bookmark) = srv
                    .documents
                    .authorize_bookmark_read(user_id, redex.repo_id, bookmark_id)
                    .await?;

                let change_id = if !bookmark.state.is_immutable() {
                    srv.documents
                        .authorize_bookmark_edit(user_id, redex.repo_id, bookmark_id, true)
                        .await?;

                    srv.documents
                        .flush_bookmark(
                            bookmark_id,
                            ChangeSource::Deploy,
                            Some(user_id),
                            None,
                            None,
                        )
                        .await?
                        .head_id()
                        .ok_or(Error::NotFound)?
                } else {
                    bookmark.head_id
                };
                Ok((change_id, redex.format))
            }
            DeploySource::Change { change_id } => {
                authorize_change(change_id).await?;
                Ok((change_id, redex.format))
            }
            DeploySource::Deploy { deploy_id } => {
                let target = self
                    .store
                    .get_deploy(redex.id, deploy_id)
                    .await?
                    .ok_or_else(|| {
                        Error::ApiError(ApiError::from_code(ErrorCode::UnknownDeploy))
                    })?;
                authorize_change(target.change_id).await?;
                Ok((target.change_id, target.format))
            }
        }
    }

    pub(super) async fn create_deploy_record(
        &self,
        user_id: UserId,
        redex_id: RedexId,
        change_id: ChangeId,
        format: RedexFormat,
    ) -> Result<Deploy> {
        let deploy = Deploy {
            id: DeployId::new(),
            redex_id,
            change_id,
            format,
            metadata: RedexMetadata::new("unnamed".to_owned()),
            status: RedexStatus::Processing,
            handlers: vec![],
            creator_id: user_id,
            created_at: Time::now_utc(),
            deleted_at: None,
        };
        self.store.create_deploy(&deploy).await?;
        Ok(deploy)
    }

    /// soft-delete a deploy, stop active evals using it, evict caches, and broadcast updated redex
    pub async fn delete_deploy(&self, redex_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let mut rd = self.globals.begin_read().await?;
        let exists = rd.script_deploy_get(redex_id, deploy_id).await?.is_some();
        drop(rd);

        if !exists {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownDeploy,
            )));
        }

        let mut txn = self.globals.begin().await?;
        txn.script_deploy_delete(redex_id, deploy_id).await?;
        txn.commit().await?;

        let eval_ids: Vec<EvalId> = self
            .handles
            .iter()
            .filter(|entry| entry.value().deploy_id == deploy_id)
            .map(|entry| *entry.key())
            .collect();
        for eval_id in eval_ids {
            if let Some((_, active)) = self.handles.remove(&eval_id) {
                active.finalized.store(true, Ordering::Release);
                active.handle.stop();
                active.eval_tx.send_modify(|state| {
                    if let EvalWatchState::Snapshot(eval) = state {
                        eval.status = EvalStatus::Stopped;
                        eval.stopped_at = Some(Time::now_utc());
                    }
                });
            }
        }

        if let Some(engine) = &self.engine {
            engine.unload_deploy(deploy_id);
        }

        self.broadcast_redex_update(redex_id).await;
        Ok(())
    }

    async fn extract_and_finalize_deploy(
        &self,
        redex: Redex,
        deploy: Deploy,
        broadcast: bool,
    ) -> Result<Deploy> {
        let snapshot = match self
            .build_snapshot(redex.repo_id, deploy.change_id, deploy.format)
            .await
        {
            Ok(s) => s,
            Err(err) => {
                return self
                    .mark_deploy_invalid(deploy, "MISSING_ENTRYPOINT", err.to_string(), broadcast)
                    .await;
            }
        };

        let loaded = match self
            .load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
            .await
        {
            Ok(l) => l,
            Err(err) => {
                return self
                    .mark_deploy_invalid(deploy, "COMPILE_ERROR", err.to_string(), broadcast)
                    .await;
            }
        };

        let handle = match self
            .spawn_loaded(
                redex.channel_id,
                redex.id,
                deploy.id,
                loaded,
                EvalInput::Extraction,
            )
            .await
        {
            Ok(h) => h,
            Err(err) => {
                return self
                    .mark_deploy_invalid(deploy, "EXTRACTION_FAILED", err.to_string(), broadcast)
                    .await;
            }
        };

        match handle.done().await {
            Ok(extracted) => {
                let mut txn = self.globals.begin().await?;
                txn.script_deploy_update(
                    deploy.id,
                    RedexStatus::Valid,
                    extracted.metadata.clone(),
                    &extracted.inputs,
                )
                .await?;
                txn.commit().await?;

                if broadcast {
                    self.broadcast_redex_update(redex.id).await;
                }

                Ok(Deploy {
                    metadata: extracted.metadata,
                    status: RedexStatus::Valid,
                    handlers: extracted.inputs,
                    ..deploy
                })
            }
            Err(err) => {
                if let Some(engine) = &self.engine {
                    engine.unload_deploy(deploy.id);
                }
                self.mark_deploy_invalid(deploy, "EXTRACTION_FAILED", err.to_string(), broadcast)
                    .await
            }
        }
    }

    async fn mark_deploy_invalid(
        &self,
        deploy: Deploy,
        code: &str,
        message: String,
        broadcast: bool,
    ) -> Result<Deploy> {
        let status = RedexStatus::Invalid {
            code: code.to_string(),
            message,
        };
        let mut txn = self.globals.begin().await?;
        txn.script_deploy_update(deploy.id, status.clone(), deploy.metadata.clone(), &[])
            .await?;
        txn.commit().await?;

        if broadcast {
            self.broadcast_redex_update(deploy.redex_id).await;
        }

        Ok(Deploy { status, ..deploy })
    }
}
