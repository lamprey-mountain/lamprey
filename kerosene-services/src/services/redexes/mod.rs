use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::redex::{
    Deploy, DeployCreate, Eval, EvalInput, EvalInputSummary, EvalLogEntry, EvalStatus, Redex,
    RedexCreate, RedexFormat, RedexMetadata, RedexStatus, RedexUpdate,
};
use common::v1::types::repo::{
    BookmarkSource, ChangeSource, FileContentCreate, FileCreate, RepoKind, RepoOwner,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use dashmap::DashMap;
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::{DbChangeFileContent, DbRepoCreate};
use lamprey_script::engine::{AnyExecutionHandle, ExecutionEvent};
use lamprey_script::{Engine, Executor, Limits, RedexSnapshot, RedexSnapshotFile};
use nanoid::nanoid;
use tokio::sync::broadcast;
use tracing::warn;

use crate::prelude::*;
use crate::services::documents::util::content_from_snapshot;

/// live event delivered on `StreamHeader::Redex`
#[derive(Clone, Debug)]
pub enum RedexStreamEvent {
    EvalCreate { eval: Box<Eval> },
    EvalUpdate { eval: Box<Eval> },
    LogCreate { eval_id: EvalId, entry: EvalLogEntry },
}

/// the service that manages redexes, immutable deploys, and eval executions
pub struct ServiceRedexes {
    globals: Globals,
    engine: Engine,
    handles: DashMap<EvalId, (RedexId, DeployId, AnyExecutionHandle)>,
    redex_txs: DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>,
}

impl ServiceRedexes {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            engine: Engine::new(Limits::strict()).unwrap(),
            handles: DashMap::new(),
            redex_txs: DashMap::new(),
        }
    }

    /// subscribe to live eval & log events for a single redex (`StreamHeader::Redex`)
    pub fn subscribe_redex(&self, redex_id: RedexId) -> broadcast::Receiver<RedexStreamEvent> {
        self.redex_txs
            .entry(redex_id)
            .or_insert_with(|| broadcast::channel(128).0)
            .subscribe()
    }

    fn broadcast_redex_stream(&self, redex_id: RedexId, event: RedexStreamEvent) {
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

    /// create a new redex with its owning `Files` repo and `"production"` default bookmark
    ///
    /// if `req.files` is non-empty, seeds those files and automatically triggers an initial deploy.
    pub async fn create_redex(
        &self,
        user_id: UserId,
        channel_id: ChannelId,
        req: RedexCreate,
    ) -> Result<Redex> {
        let redex_id = RedexId::new();
        let repo_id = RepoId::new();
        let bookmark_id = BookmarkId::new();
        let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyz0123456789".chars().collect();
        let shortname = nanoid!(12, &alphabet);

        let mut txn = self.globals.begin().await?;
        txn.script_create(redex_id, &shortname, channel_id, repo_id, req.format, user_id)
            .await?;
        txn.repo_create(DbRepoCreate {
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
        txn.commit().await?;

        let srv = self.globals.services();
        let has_initial_files = !req.files.is_empty();

        if has_initial_files {
            for file in req.files {
                srv.documents
                    .file_create(user_id, repo_id, bookmark_id, file)
                    .await?;
            }
            // Auto-deploy when initial files were supplied
            self.deploy(
                user_id,
                redex_id,
                DeployCreate {
                    source: Some(BookmarkSource::Bookmark { bookmark_id }),
                    process_async: false,
                },
            )
            .await?;
        } else if req.format == RedexFormat::Javascript {
            srv.documents
                .file_create(
                    user_id,
                    repo_id,
                    bookmark_id,
                    FileCreate {
                        parent_id: None,
                        name: "index.js".to_string(),
                        content: FileContentCreate::Empty,
                    },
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

    /// soft-delete a redex, stop active evals, and evict it from compiled caches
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
            .filter(|entry| entry.value().0 == redex_id)
            .map(|entry| *entry.key())
            .collect();
        for eval_id in eval_ids {
            if let Some((_, (_, _, handle))) = self.handles.remove(&eval_id) {
                handle.stop();
            }
        }

        self.engine.unload_redex(redex_id);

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
        let redex = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;

        let srv = self.globals.services();
        let source = req.source.unwrap_or(BookmarkSource::Bookmark {
            bookmark_id: redex.default_bookmark_id,
        });

        let change_id = match source {
            BookmarkSource::Bookmark { bookmark_id } => {
                let (_, bookmark) = srv
                    .documents
                    .authorize_bookmark_read(user_id, redex.repo_id, bookmark_id)
                    .await?;

                if !bookmark.state.is_immutable() {
                    let _ = srv
                        .documents
                        .flush_bookmark(bookmark_id, ChangeSource::Deploy, Some(user_id), None, None)
                        .await?;
                }

                let mut rd = self.globals.begin_read().await?;
                let fresh = rd.bookmark_get(redex.repo_id, bookmark_id).await?;
                fresh.head_id
            }
            BookmarkSource::Change { change_id } => {
                let mut rd = self.globals.begin_read().await?;
                let _ = rd.change_get(redex.repo_id, change_id).await?;
                change_id
            }
        };

        let deploy = Deploy {
            id: DeployId::new(),
            redex_id,
            change_id,
            format: redex.format,
            metadata: RedexMetadata::new("unnamed".to_owned()),
            status: RedexStatus::Processing,
            handlers: vec![],
            creator_id: user_id,
            created_at: Time::now_utc(),
            deleted_at: None,
        };

        let mut txn = self.globals.begin().await?;
        txn.script_deploy_create(&deploy).await?;
        txn.commit().await?;

        if req.process_async {
            let globals = self.globals.clone();
            let deploy_clone = deploy.clone();
            tokio::spawn(async move {
                if let Err(err) = globals
                    .services()
                    .redexes
                    .extract_and_finalize_deploy(redex, deploy_clone)
                    .await
                {
                    warn!("async deploy extraction failed: {err}");
                }
            });
            Ok(deploy)
        } else {
            self.extract_and_finalize_deploy(redex, deploy).await
        }
    }

    /// soft-delete a deploy, stop active evals using it, and evict it from compiled caches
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
            .filter(|entry| entry.value().1 == deploy_id)
            .map(|entry| *entry.key())
            .collect();
        for eval_id in eval_ids {
            if let Some((_, (_, _, handle))) = self.handles.remove(&eval_id) {
                handle.stop();
            }
        }

        self.engine.unload_deploy(deploy_id);
        Ok(())
    }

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
        let loaded = self.load_snapshot(redex.id, deploy.id, deploy.format, snapshot).await?;

        self.spawn_loaded(redex.channel_id, redex.id, deploy.id, loaded, input)
            .await
    }

    /// stop a running eval
    pub async fn stop_eval(&self, redex_id: RedexId, eval_id: EvalId) -> Result<()> {
        let entry = self.handles.get(&eval_id).ok_or(Error::NotFound)?;
        if entry.value().0 != redex_id {
            return Err(Error::NotFound);
        }
        let handle = entry.value().2.clone();
        drop(entry);

        handle.stop();

        let mut data = self.globals.begin().await?;
        let _ = data
            .script_run_update_status(eval_id, EvalStatus::Stopped)
            .await;
        data.commit().await?;

        let mut eval = handle.eval().to_owned();
        eval.status = EvalStatus::Stopped;
        eval.stopped_at = Some(Time::now_utc());

        self.broadcast_redex_stream(
            redex_id,
            RedexStreamEvent::EvalUpdate {
                eval: Box::new(eval),
            },
        );

        Ok(())
    }

    async fn extract_and_finalize_deploy(&self, redex: Redex, deploy: Deploy) -> Result<Deploy> {
        let snapshot = match self
            .build_snapshot(redex.repo_id, deploy.change_id, deploy.format)
            .await
        {
            Ok(s) => s,
            Err(err) => {
                return self
                    .mark_deploy_invalid(deploy, "MISSING_ENTRYPOINT", err.to_string())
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
                    .mark_deploy_invalid(deploy, "COMPILE_ERROR", err.to_string())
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
                    .mark_deploy_invalid(deploy, "EXTRACTION_FAILED", err.to_string())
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

                if let Some(full_redex) = self.globals.begin_read().await?.script_get(redex.id).await? {
                    self.broadcast_room(
                        redex.channel_id,
                        MessageSync::ScriptUpdate { script: full_redex },
                    )
                    .await;
                }

                Ok(Deploy {
                    metadata: extracted.metadata,
                    status: RedexStatus::Valid,
                    handlers: extracted.inputs,
                    ..deploy
                })
            }
            Err(err) => {
                self.engine.unload_deploy(deploy.id);
                self.mark_deploy_invalid(deploy, "EXTRACTION_FAILED", err.to_string())
                    .await
            }
        }
    }

    async fn mark_deploy_invalid(
        &self,
        deploy: Deploy,
        code: &str,
        message: String,
    ) -> Result<Deploy> {
        let status = RedexStatus::Invalid {
            code: code.to_string(),
            message,
        };
        let mut txn = self.globals.begin().await?;
        txn.script_deploy_update(deploy.id, status.clone(), deploy.metadata.clone(), &[])
            .await?;
        txn.commit().await?;

        Ok(Deploy { status, ..deploy })
    }

    /// build an immutable [`RedexSnapshot`] strictly from a frozen `Change` (never reads live documents)
    async fn build_snapshot(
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

    async fn load_snapshot(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        format: RedexFormat,
        snapshot: RedexSnapshot,
    ) -> Result<Box<dyn Executor>> {
        let loaded = match format {
            RedexFormat::Javascript => self.engine.load_js(redex_id, deploy_id, snapshot).await?,
            RedexFormat::Webassembly => self.engine.load_wasm(redex_id, deploy_id, snapshot).await?,
        };
        Ok(loaded)
    }

    async fn spawn_loaded(
        &self,
        channel_id: ChannelId,
        redex_id: RedexId,
        deploy_id: DeployId,
        loaded: Box<dyn Executor>,
        input: EvalInput,
    ) -> Result<AnyExecutionHandle> {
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

        let mut txn = self.globals.begin().await?;
        txn.script_run_create(&eval).await?;
        txn.commit().await?;

        self.broadcast_redex_stream(
            redex_id,
            RedexStreamEvent::EvalCreate {
                eval: Box::new(eval.clone()),
            },
        );
        self.broadcast_room(
            channel_id,
            MessageSync::ScriptRunCreate {
                channel_id,
                run: eval,
            },
        )
        .await;

        let handle = loaded.spawn(input, eval_id).await?;
        self.handles
            .insert(eval_id, (redex_id, deploy_id, handle.clone()));
        let caller_handle = handle.clone();
        let mut event_handle = handle;
        let globals = self.globals.clone();

        tokio::spawn(async move {
            let mut current_input = event_handle.eval().input.clone();

            while let Ok(event) = event_handle.poll().await {
                match &*event {
                    ExecutionEvent::Log(entry) => {
                        if let Ok(mut data) = globals.begin().await {
                            let _ = data.script_log_insert(eval_id, entry).await;
                            let _ = data.commit().await;
                        }
                        globals.services().redexes.broadcast_redex_stream(
                            redex_id,
                            RedexStreamEvent::LogCreate {
                                eval_id,
                                entry: entry.clone(),
                            },
                        );
                    }
                    ExecutionEvent::Status(status) => {
                        if let Ok(mut data) = globals.begin().await {
                            let _ = data.script_run_update_status(eval_id, status.clone()).await;
                            let _ = data.commit().await;
                        }

                        let run_info = event_handle.eval();
                        let stopped_at = if matches!(
                            *status,
                            EvalStatus::Exited | EvalStatus::Crashed | EvalStatus::Stopped
                        ) {
                            Some(Time::now_utc())
                        } else {
                            None
                        };

                        let updated_eval = Eval {
                            id: eval_id,
                            redex_id,
                            deploy_id,
                            created_at: run_info.created_at,
                            stopped_at,
                            status: status.clone(),
                            input: current_input.clone(),
                        };

                        globals.services().redexes.broadcast_redex_stream(
                            redex_id,
                            RedexStreamEvent::EvalUpdate {
                                eval: Box::new(updated_eval.clone()),
                            },
                        );
                        globals
                            .services()
                            .redexes
                            .broadcast_room(
                                channel_id,
                                MessageSync::ScriptRunUpdate {
                                    channel_id,
                                    run: updated_eval,
                                },
                            )
                            .await;

                        if stopped_at.is_some() {
                            break;
                        }
                    }
                    ExecutionEvent::Extracted(_) => {}
                    ExecutionEvent::HttpResponse(response) => {
                        if let EvalInputSummary::Http { request } = &mut current_input {
                            request.response_status = response.status().as_u16();
                            request.response_headers = response
                                .headers()
                                .iter()
                                .filter_map(|(name, value)| {
                                    Some((
                                        name.as_str().to_owned(),
                                        value.to_str().ok()?.to_owned(),
                                    ))
                                })
                                .collect();

                            if let Ok(mut data) = globals.begin().await {
                                let _ = data.script_run_update_input(eval_id, &current_input).await;
                                let _ = data.commit().await;
                            }
                        }
                    }
                }
            }

            globals.services().redexes.handles.remove(&eval_id);
        });

        Ok(caller_handle)
    }
}
