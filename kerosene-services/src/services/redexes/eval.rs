use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::redex::{
    Eval, EvalInput, EvalInputSummary, EvalLogEntry, EvalStatus, RedexFormat, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId};
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::DbChangeFileContent;
use lamprey_script::engine::{AnyExecutionHandle, ExecutionEvent};
use lamprey_script::{Executor, RedexSnapshot, RedexSnapshotFile};
use tracing::warn;

use crate::prelude::*;
use crate::services::documents::util::content_from_snapshot;

use super::{ActiveEval, RedexStreamEvent, ServiceRedexes};

const LOG_BATCH_SIZE: usize = 64;
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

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

    /// stop a running eval
    pub async fn stop_eval(&self, redex_id: RedexId, eval_id: EvalId) -> Result<()> {
        let active = match self
            .handles
            .remove_if(&eval_id, |_, v| v.redex_id == redex_id)
        {
            Some((_, active)) => active,
            None => return Err(Error::NotFound),
        };

        if active.stopped.swap(true, Ordering::AcqRel) {
            return Ok(());
        }

        active.handle.stop();

        let mut data = self.globals.begin().await?;
        let transitioned = data
            .script_run_update_status(eval_id, EvalStatus::Stopped)
            .await?;
        data.commit().await?;

        if transitioned {
            let mut eval = active.handle.eval().to_owned();
            eval.status = EvalStatus::Stopped;
            eval.stopped_at = Some(Time::now_utc());

            self.broadcast_redex_stream(
                redex_id,
                RedexStreamEvent::EvalUpdate {
                    eval: Box::new(eval.clone()),
                },
            );
            self.broadcast_room(
                active.channel_id,
                MessageSync::ScriptRunUpdate {
                    channel_id: active.channel_id,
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
        let stopped = Arc::new(AtomicBool::new(false));
        self.handles.insert(
            eval_id,
            ActiveEval {
                redex_id,
                deploy_id,
                channel_id,
                handle: handle.clone(),
                stopped: Arc::clone(&stopped),
            },
        );
        let caller_handle = handle.clone();
        let mut event_handle = handle;
        let globals = self.globals.clone();

        tokio::spawn(async move {
            let mut current_input = event_handle.eval().input.clone();
            let mut pending_logs: Vec<EvalLogEntry> = Vec::new();
            let mut next_log_id: u64 = 0;

            loop {
                let next_event = if pending_logs.is_empty() {
                    event_handle.poll().await
                } else {
                    tokio::select! {
                        ev = event_handle.poll() => ev,
                        _ = tokio::time::sleep(LOG_FLUSH_INTERVAL) => {
                            flush_eval_logs(&globals, eval_id, &mut pending_logs).await;
                            continue;
                        }
                    }
                };

                let event = match next_event {
                    Ok(ev) => ev,
                    Err(lamprey_script::Error::BroadcastLagged(skipped)) => {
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

                        globals.services().redexes.broadcast_redex_stream(
                            redex_id,
                            RedexStreamEvent::LogCreate {
                                eval_id,
                                entry: entry.clone(),
                            },
                        );

                        pending_logs.push(entry);
                        if pending_logs.len() >= LOG_BATCH_SIZE {
                            flush_eval_logs(&globals, eval_id, &mut pending_logs).await;
                        }
                    }
                    ExecutionEvent::Status(status) => {
                        let is_terminal = status.is_terminal();

                        if is_terminal {
                            flush_eval_logs(&globals, eval_id, &mut pending_logs).await;
                        }

                        if stopped.load(Ordering::Acquire) {
                            if is_terminal {
                                break;
                            }
                            continue;
                        }

                        let transitioned = match globals.begin().await {
                            Ok(mut data) => {
                                match data.script_run_update_status(eval_id, status.clone()).await {
                                    Ok(updated) => data.commit().await.is_ok() && updated,
                                    Err(_) => false,
                                }
                            }
                            Err(_) => false,
                        };

                        if !transitioned {
                            if is_terminal {
                                break;
                            }
                            continue;
                        }

                        let run_info = event_handle.eval();
                        let stopped_at = is_terminal.then(Time::now_utc);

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

                        if is_terminal {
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

            flush_eval_logs(&globals, eval_id, &mut pending_logs).await;
            globals.services().redexes.handles.remove(&eval_id);
        });

        Ok(caller_handle)
    }
}

async fn flush_eval_logs(globals: &Globals, eval_id: EvalId, pending_logs: &mut Vec<EvalLogEntry>) {
    if pending_logs.is_empty() {
        return;
    }
    let batch = std::mem::take(pending_logs);
    if let Ok(mut data) = globals.begin().await {
        if let Err(err) = data.script_log_insert_batch(eval_id, &batch).await {
            warn!(
                "failed to insert {} log entries for eval {eval_id}: {err}",
                batch.len()
            );
        } else if let Err(err) = data.commit().await {
            warn!(
                "failed to commit {} log entries for eval {eval_id}: {err}",
                batch.len()
            );
        }
    }
}
