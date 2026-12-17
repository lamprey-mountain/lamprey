use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use common::v1::types::{
    DeployId, EvalId, FileId, RedexId,
    redex::{Eval, EvalInput, EvalLogEntry, EvalOutcome, RedexHandler, metadata::RedexMetadata},
};

#[cfg(feature = "wasm")]
use crate::wasm::WasmManager;

#[cfg(feature = "javascript")]
use crate::javascript::JsManager;

use crate::{Limits, Result};

/// a single frozen file or directory inode inside a [`RedexSnapshot`]
#[derive(Debug, Clone)]
pub struct RedexSnapshotFile {
    pub id: FileId,
    pub parent_id: Option<FileId>,
    pub name: String,
    /// `Some(bytes)` for files (plain documents or media), `None` for directories
    pub content: Option<Vec<u8>>,
}

/// an immutable multi-file snapshot of a redex at a specific repo change
#[derive(Debug, Clone)]
pub struct RedexSnapshot {
    pub entrypoint: FileId,
    pub files: Vec<RedexSnapshotFile>,
}

/// an execution engine for arbitrary scripts
///
/// scripts run singlethreaded but there may be multiple scripts running in
/// parallel
pub struct Engine {
    limits: Limits,

    #[cfg(feature = "javascript")]
    js: JsManager,

    #[cfg(feature = "wasm")]
    wasm: WasmManager,
}

#[derive(Debug, Clone)]
pub struct ScriptExtracted {
    pub metadata: RedexMetadata,
    pub inputs: Vec<RedexHandler>,
}

#[derive(Debug)]
pub enum ExecutionEvent {
    /// a log event was received
    Log(EvalLogEntry),

    /// eval started executing
    Started,

    /// eval terminated with an outcome
    Finished(EvalOutcome),

    /// script info has been extracted
    Extracted(ScriptExtracted),
    // /// metrics were received
    // Metrics,
    HttpResponse(http::Response<bytes::Bytes>),
}

// TODO: use Arc instead of Box, remove Clone/clone_box hack
pub type AnyExecutionHandle = Box<dyn ExecutionHandle>;

/// a loaded script that is able to be run
#[async_trait]
pub trait Executor: Send + Sync {
    /// spawn this script
    async fn spawn(&self, input: EvalInput, run_id: EvalId) -> Result<Box<dyn ExecutionHandle>>;
}

/// a handle to a script running in an isolated context
#[async_trait]
pub trait ExecutionHandle: Send + Sync {
    /// get associated eval for this execution
    fn eval(&self) -> &Eval;

    /// stop script execution
    fn stop(&self);

    // /// serialize this run to disk
    // fn save(&self);

    // /// deserialize this run from disk
    // fn restore() -> Self;

    /// poll for events
    async fn poll(&mut self) -> Result<Arc<ExecutionEvent>>;

    /// wait for this execution to finish, returning the extraction data if extraction was successful
    async fn done(&self) -> Result<ScriptExtracted>;

    /// wait for the executor to terminate and return its final outcome
    async fn terminated(&self) -> Result<EvalOutcome>;

    // /// wait for this execution to finish, returning the returned http response if this used an http input
    // async fn done_http_response(&mut self) -> Result<()>;

    // HACK: get cloning to work
    fn clone_box(&self) -> Box<dyn ExecutionHandle>;
    // ???
    // fn clone(self: &Box<Self>) -> Box<dyn ExecutionHandle>;
}

impl RedexSnapshot {
    /// construct a single root-file snapshot (useful for tests and simple scripts)
    pub fn single_file(name: impl Into<String>, content: impl Into<Vec<u8>>) -> Self {
        let id = FileId::new();
        Self {
            entrypoint: id,
            files: vec![RedexSnapshotFile {
                id,
                parent_id: None,
                name: name.into(),
                content: Some(content.into()),
            }],
        }
    }

    /// look up an inode by its [`FileId`]
    pub fn file(&self, file_id: FileId) -> Option<&RedexSnapshotFile> {
        self.files.iter().find(|f| f.id == file_id)
    }

    /// compute the canonical leading-slash path (e.g. `"/index.js"`, `"/index.js/foo.js"`) for an inode
    pub fn path_of(&self, file_id: FileId) -> Option<String> {
        let by_id: HashMap<FileId, &RedexSnapshotFile> =
            self.files.iter().map(|f| (f.id, f)).collect();
        path_of_indexed(&by_id, file_id)
    }

    /// compute the canonical leading-slash path of the snapshot's entrypoint
    pub fn entrypoint_path(&self) -> Option<String> {
        self.path_of(self.entrypoint)
    }

    /// get the raw bytes of the snapshot's entrypoint (returns `None` if missing or a directory)
    pub fn entrypoint_bytes(&self) -> Option<&[u8]> {
        self.file(self.entrypoint)?.content.as_deref()
    }

    /// build a map from canonical leading-slash path to raw bytes for all file inodes
    pub fn files_by_path(&self) -> HashMap<String, Vec<u8>> {
        let by_id: HashMap<FileId, &RedexSnapshotFile> =
            self.files.iter().map(|f| (f.id, f)).collect();
        let mut map = HashMap::with_capacity(self.files.len());
        for file in &self.files {
            if let Some(content) = &file.content {
                if let Some(path) = path_of_indexed(&by_id, file.id) {
                    map.insert(path, content.clone());
                }
            }
        }
        map
    }
}

impl Engine {
    pub fn new(limits: Limits) -> Result<Self> {
        Ok(Self {
            limits: limits.clone(),

            #[cfg(feature = "javascript")]
            js: JsManager::new(limits.clone()),

            #[cfg(feature = "wasm")]
            wasm: WasmManager::new(limits.clone())?,
        })
    }

    #[cfg(feature = "javascript")]
    pub async fn load_js(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        snapshot: RedexSnapshot,
    ) -> Result<Box<dyn Executor>> {
        let exec = self.js.load(redex_id, deploy_id, snapshot).await?;
        Ok(Box::new(exec))
    }

    #[cfg(feature = "wasm")]
    pub async fn load_wasm(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        snapshot: RedexSnapshot,
    ) -> Result<Box<dyn Executor>> {
        let exec = self.wasm.load(redex_id, deploy_id, snapshot).await?;
        Ok(Box::new(exec))
    }

    /// evict a single deploy from compiled caches
    pub fn unload_deploy(&self, deploy_id: DeployId) {
        #[cfg(feature = "javascript")]
        self.js.unload_deploy(deploy_id);
        let _ = deploy_id;
    }

    /// evict all deploys belonging to a redex from compiled caches
    pub fn unload_redex(&self, redex_id: RedexId) {
        #[cfg(feature = "javascript")]
        self.js.unload_redex(redex_id);
        let _ = redex_id;
    }

    /// get the configured limits of this engine
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
}

impl Clone for Box<dyn ExecutionHandle> {
    fn clone(&self) -> Box<dyn ExecutionHandle> {
        self.clone_box()
    }
}

impl ScriptExtracted {
    pub fn new(name: String) -> Self {
        Self {
            metadata: RedexMetadata::new(name),
            inputs: vec![],
        }
    }
}

fn path_of_indexed(by_id: &HashMap<FileId, &RedexSnapshotFile>, file_id: FileId) -> Option<String> {
    let mut segments = Vec::new();
    let mut visited = HashSet::new();
    let mut current = Some(file_id);

    while let Some(id) = current {
        if !visited.insert(id) {
            return None;
        }
        let file = by_id.get(&id)?;
        segments.push(file.name.as_str());
        current = file.parent_id;
    }

    segments.reverse();
    Some(format!("/{}", segments.join("/")))
}
