use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::redex::{
    Eval, EvalInput, EvalInputSummary, EvalStatus, Redex, RedexFormat, RedexLocation, RedexVersion,
    RedexVersionStatus,
};
use common::v1::types::repo::{RepoKind, RepoOwner};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChannelId, ConnectionId, DocumentId, EvalId, FileId, MessageSync, RedexId,
    RedexVerId, RepoId,
};
use dashmap::DashMap;
use kerosene_core::error::{ApiError, ErrorCode};
use lamprey_backend_data_postgres::{DbRepoCreate, DbRepoFile, DbRepoFileContent};
use lamprey_script::engine::{AnyExecutionHandle, ExecutionEvent, ScriptExtracted};
use lamprey_script::{Engine, Executor, Limits};
use tokio::sync::broadcast;

use crate::prelude::*;
use crate::services::scripts::sync::ScriptSyncer;

mod sync;
// mod redex;
// mod eval;

/// the service that manages all scripts
pub struct ServiceScripts {
    globals: Globals,

    engine: Engine,
    handles: DashMap<EvalId, AnyExecutionHandle>,

    /// broadcast channels for script events per channel_id
    script_event_txs: DashMap<ChannelId, broadcast::Sender<MessageSync>>,
}

impl ServiceScripts {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            engine: Engine::new(Limits::strict()).unwrap(),
            handles: DashMap::new(),
            script_event_txs: DashMap::new(),
        }
    }

    /// broadcast a message sync event to all subscribers of a channel
    pub async fn broadcast(&self, channel_id: ChannelId, msg: MessageSync) {
        if let Some(entry) = self.script_event_txs.get(&channel_id) {
            let _ = entry.value().send(msg.clone());
        }

        // broadcast to the room as well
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

    /// get the redex version id for a redex
    pub async fn get_redex_version_id(&self, redex_id: RedexId) -> Result<RedexVerId> {
        let script = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or(Error::BadStatic("script not found"))?;
        Ok(script.latest_version.version_id)
    }

    /// get or create a broadcast receiver for script events on a channel
    pub async fn subscribe_channel(
        &self,
        channel_id: ChannelId,
    ) -> Result<broadcast::Receiver<MessageSync>> {
        if let Some(entry) = self.script_event_txs.get(&channel_id) {
            Ok(entry.value().subscribe())
        } else {
            let (tx, rx) = broadcast::channel(100);
            self.script_event_txs.insert(channel_id, tx);
            Ok(rx)
        }
    }

    /// create a script
    // TODO: process script (and script version) in background
    pub async fn create_script(&self, script: Redex) -> Result<()> {
        let version_id = script.latest_version.version_id;
        let format = script.latest_version.format.clone();
        let location = script.latest_version.location.clone();

        // persist the script and version first, since the extraction eval references both
        let mut txn = self.globals.begin().await?;
        txn.script_create(&script).await?;
        txn.script_version_create(
            version_id,
            script.id,
            script.channel_id,
            script.creator_id,
            format.clone(),
            location.clone(),
            script.latest_version.metadata.clone(),
            None,
        )
        .await?;

        // Milestone-1 shim: back Document-located redexes with a single-file Files repo
        if matches!(location, RedexLocation::Document) {
            let repo_id = RepoId::from(*script.id);
            let bookmark_id = BookmarkId::from(*script.id);
            let document_id = DocumentId::from(*script.id);
            let file_id = FileId::from(*script.id);

            txn.repo_create(DbRepoCreate {
                id: repo_id,
                kind: RepoKind::Files,
                owner: RepoOwner::Redex {
                    channel_id: script.channel_id,
                    redex_id: script.id,
                },
                creator_id: script.creator_id,
                default_bookmark_id: bookmark_id,
                default_bookmark_name: Some("main".to_string()),
            })
            .await?;

            txn.document_create(
                document_id,
                DocumentKind::Plain,
                repo_id,
                bookmark_id,
                Some(crate::services::documents::util::empty_doc_snapshot(
                    DocumentKind::Plain,
                )),
            )
            .await?;

            txn.file_create(DbRepoFile {
                id: file_id,
                bookmark_id,
                parent_id: None,
                name: "index.js".to_string(),
                content: DbRepoFileContent::Document { document_id },
            })
            .await?;
        }

        txn.commit().await?;

        let inputs = match self.process(script.clone(), None).await {
            Ok(inputs) => inputs,
            Err(err) => {
                if let Ok(mut txn) = self.globals.begin().await {
                    let _ = txn.script_delete(script.id).await;
                    let _ = txn.commit().await;
                }
                return Err(err);
            }
        };
        let extracted_metadata = inputs.metadata;
        let inputs_json = serde_json::to_value(&inputs.inputs).ok();

        let mut txn = self.globals.begin().await?;

        // store the extracted metadata and inputs on the version
        txn.script_version_update(
            script.id,
            version_id,
            format.clone(),
            location.clone(),
            extracted_metadata.clone(),
            inputs_json,
        )
        .await?;

        // update status to Valid
        txn.script_version_update_status(script.id, version_id, RedexVersionStatus::Valid)
            .await?;

        // update the script's latest_version metadata with extracted data
        txn.script_update(script.id, format, location, extracted_metadata)
            .await?;

        // broadcast the newly created script
        if let Some(full_script) = txn.script_get(script.id).await? {
            self.broadcast(
                script.channel_id,
                MessageSync::ScriptCreate {
                    script: full_script,
                },
            )
            .await;
        }

        txn.commit().await?;

        Ok(())
    }

    /// create a script version
    pub async fn create_script_version(&self, script: Redex, ver: RedexVersion) -> Result<()> {
        let version_id = ver.version_id;
        let ver_format = ver.format.clone();
        let ver_location = ver.location.clone();

        // persist the version first, since the extraction eval references it
        let mut txn = self.globals.begin().await?;
        txn.script_version_create(
            version_id,
            script.id,
            script.channel_id,
            script.creator_id,
            ver_format.clone(),
            ver_location.clone(),
            ver.metadata.clone(),
            None,
        )
        .await?;
        txn.commit().await?;

        let inputs = match self.process(script.clone(), Some(ver)).await {
            Ok(inputs) => inputs,
            Err(err) => {
                if let Ok(mut txn) = self.globals.begin().await {
                    let _ = txn.script_version_delete(script.id, version_id).await;
                    let _ = txn.commit().await;
                }
                return Err(err);
            }
        };
        let inputs_json = serde_json::to_value(&inputs.inputs).ok();

        let mut txn = self.globals.begin().await?;

        // store the extracted metadata and inputs on the new version
        txn.script_version_update(
            script.id,
            version_id,
            ver_format,
            ver_location,
            inputs.metadata,
            inputs_json,
        )
        .await?;

        // update status to Valid
        txn.script_version_update_status(script.id, version_id, RedexVersionStatus::Valid)
            .await?;

        // broadcast the new version
        if let Some(full_ver) = txn
            .script_version_get(script.id, script.channel_id, version_id)
            .await?
        {
            self.broadcast(
                script.channel_id,
                MessageSync::ScriptVersionCreate {
                    channel_id: script.channel_id,
                    redex_id: script.id,
                    version: full_ver,
                },
            )
            .await;
        }

        txn.commit().await?;

        Ok(())
    }

    /// create a new script syncer for a session
    pub fn create_syncer(&self, conn_id: ConnectionId) -> ScriptSyncer {
        ScriptSyncer::new(self.globals.clone(), conn_id)
    }

    /// load a redex
    async fn load(&self, redex: &Redex) -> Result<Box<dyn Executor>> {
        // TODO: check if script is already loaded first
        // self.engine.get_js(&script_id);

        let srv = self.globals.services();

        // TODO: verify the script status is Valid? for `spawn` but not `process`.

        let bytes = match &redex.latest_version.location {
            // TODO: implement Local, Remote
            RedexLocation::Local { path: _ } => return Err(Error::Unimplemented),
            RedexLocation::Remote { media: _, url: _ } => return Err(Error::Unimplemented),
            RedexLocation::Hosted { media } => {
                let item = srv.media.get(media.id).await?;
                let bytes = item.download_bytes().await?;
                bytes
            }
            RedexLocation::Document => {
                let document_id = DocumentId::from(*redex.id);
                match srv.documents.get_content(document_id).await {
                    Ok(DocumentContent::Plain { content }) => content.into_bytes().into(),
                    Ok(_) | Err(_) => Bytes::new(),
                }
            }
        };

        let loaded = match redex.latest_version.format {
            RedexFormat::Javascript => {
                let source = std::str::from_utf8(&bytes)?;
                self.engine
                    .load_js(
                        redex.id,
                        redex.latest_version.version_id,
                        "strobbery",
                        source,
                    )
                    .await
                    .unwrap()
            }
            RedexFormat::Webassembly => self
                .engine
                .load_wasm(
                    redex.id,
                    redex.latest_version.version_id,
                    "strobbery",
                    &bytes,
                )
                .await
                .unwrap(),
        };

        Ok(loaded)
    }

    /// process a script
    ///
    /// - does basic validation
    /// - extracts script inputs and metadata
    /// - optionally process a specific version of a script
    async fn process(
        &self,
        mut redex: Redex,
        ver: Option<RedexVersion>,
    ) -> Result<ScriptExtracted> {
        if let Some(ver) = ver {
            redex.latest_version = ver;
        }

        let handle = self.spawn_inner(redex, None, EvalInput::Extraction).await?;
        let extracted = handle.done().await?;
        Ok(extracted)
    }

    /// spawn a script
    pub async fn spawn(
        &self,
        _channel_id: ChannelId,
        redex_id: RedexId,
        _redex_version_id: RedexVerId,
        input: EvalInput,
    ) -> Result<AnyExecutionHandle> {
        // load redex
        let redex = self
            .globals
            .begin_read()
            .await?
            .script_get(redex_id)
            .await?
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRedex)))?;
        let handle = self.spawn_inner(redex, None, input).await?;
        Ok(handle)
    }

    async fn spawn_inner(
        &self,
        redex: Redex,
        ver: Option<RedexVersion>,
        input: EvalInput,
    ) -> Result<AnyExecutionHandle> {
        let redex_id = redex.id;
        let latest_version = ver.as_ref().unwrap_or(&redex.latest_version);
        let redex_version_id = latest_version.version_id;
        let channel_id = redex.channel_id;

        let loaded = self.load(&redex).await?;
        let eval_id = EvalId::new();

        // insert run into database
        let run = Eval {
            id: eval_id,
            redex_id,
            redex_version_id,
            created_at: Time::now_utc(),
            stopped_at: None,
            status: EvalStatus::Creating,
            input: input.clone().into(),
        };
        let mut txn = self.globals.begin().await?;
        txn.script_run_create(&run).await?;
        txn.commit().await?;

        self.broadcast(
            channel_id,
            MessageSync::ScriptRunCreate {
                channel_id,
                run: run.clone(),
            },
        )
        .await;

        let handle = loaded.spawn(input, eval_id).await?;
        self.handles.insert(eval_id, handle.clone());
        let caller_handle = handle.clone();
        let mut event_handle = handle; // move the original receiver so we don't miss any messages
        let globals = self.globals.clone();

        // handle execution events, propagate them to api sync events
        tokio::spawn(async move {
            let mut current_input = event_handle.eval().input.clone();

            while let Ok(event) = event_handle.poll().await {
                match &*event {
                    ExecutionEvent::Log(entry) => {
                        if let Ok(mut data) = globals.begin().await {
                            let _ = data.script_log_insert(eval_id, entry).await;
                            let _ = data.commit().await;
                        }
                        globals
                            .services()
                            .scripts
                            .broadcast(
                                channel_id,
                                MessageSync::ScriptLogCreate {
                                    channel_id,
                                    run_id: eval_id,
                                    entry: entry.clone(),
                                },
                            )
                            .await;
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

                        globals
                            .services()
                            .scripts
                            .broadcast(
                                channel_id,
                                MessageSync::ScriptRunUpdate {
                                    channel_id,
                                    run: Eval {
                                        id: eval_id,
                                        redex_id,
                                        redex_version_id,
                                        created_at: run_info.created_at,
                                        stopped_at,
                                        status: status.clone(),
                                        input: current_input.clone(),
                                    },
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

            // cleanup
            globals.services().scripts.handles.remove(&eval_id);
        });

        Ok(caller_handle)
    }

    /// stop a script run
    pub async fn stop_run(
        &self,
        channel_id: ChannelId,
        _script_id: RedexId,
        run_id: EvalId,
    ) -> Result<()> {
        let handle = self.handles.get(&run_id).ok_or(Error::NotFound)?;
        handle.stop();

        let mut data = self.globals.begin().await?;
        let _ = data
            .script_run_update_status(run_id, EvalStatus::Stopped)
            .await;
        data.commit().await?;

        self.broadcast(
            channel_id,
            MessageSync::ScriptRunUpdate {
                channel_id,
                run: handle.eval().to_owned(),
            },
        )
        .await;

        Ok(())
    }
}
