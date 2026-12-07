mod actor;
mod compact;
mod graph;
pub mod repo;
mod serialized;
mod syncer;
pub mod util;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use common::v1::types::document::{
    Document, DocumentContent, DocumentContentPut, DocumentKind, DocumentPosition,
};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::repo::{ChangeSource, RepoOwner};
use common::v1::types::{
    BookmarkId, ConnectionId, DocumentId, MediaId, Permission, RepoId, UserId,
};
use dashmap::DashMap;
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use kameo::actor::Spawn;
use moka::future::Cache;
use tokio::sync::broadcast;
use tracing::{debug, error, warn};
use yrs::updates::decoder::Decode;
use yrs::{Doc, GetString, ReadTxn, StateVector, Transact, Update};

use crate::prelude::*;
use crate::services::documents::actor::DocumentActor;
use crate::services::documents::repo::RepoOwnerExt;
use crate::services::documents::util::{DOCUMENT_ROOT_NAME, MAX_PLAIN_DOCUMENT_BYTES};

pub use actor::DocumentHandle;
pub use repo::{ChangeFileContentData, RepoBroadcastEvent};
pub use syncer::DocumentSyncer;

/// service managing live collaborative CRDT documents and repo version control
pub struct ServiceDocuments {
    globals: Globals,
    handles: DashMap<DocumentId, DocumentHandle>,
    loading: DashMap<DocumentId, Arc<tokio::sync::Mutex<()>>>,
    auth_cache: Cache<DocumentId, DocumentAuthInfo>,
    repo_txs: DashMap<RepoId, broadcast::Sender<RepoBroadcastEvent>>,
    flush_locks: DashMap<BookmarkId, Arc<tokio::sync::Mutex<()>>>,
}

/// real-time broadcast events for a live collaborative document
#[derive(Clone, Debug)]
pub enum DocumentEvent {
    Update {
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        update: Vec<u8>,
    },
    Presence {
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    },
    PresenceRemove {
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
    },
}

/// accumulated unsaved state snapshotted from a `DocumentActor` during a bookmark flush
#[derive(Clone, Debug)]
pub struct DocumentDirtySnapshot {
    pub snapshot: Vec<u8>,
    pub authors: Vec<UserId>,
    pub stat_added: u64,
    pub stat_removed: u64,
}

/// cached document ownership and bookmark visibility metadata for fast authorization
#[derive(Clone, Debug)]
pub struct DocumentAuthInfo {
    pub document: Document,
    pub repo_owner: RepoOwner,
    pub bookmark_private: bool,
    pub bookmark_creator_id: UserId,
}

impl ServiceDocuments {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            handles: DashMap::new(),
            loading: DashMap::new(),
            auth_cache: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(30))
                .build(),
            repo_txs: DashMap::new(),
            flush_locks: DashMap::new(),
        }
    }

    /// start background periodic auto-flush (15s batches) and idle actor unload tasks
    pub fn start_background_tasks(&self) {
        let state = self.globals.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            loop {
                interval.tick().await;
                let services = state.services();
                let documents = &services.documents;

                // Snapshot handles to avoid holding DashMap guards across await points
                let actors: Vec<(DocumentId, DocumentHandle)> = documents
                    .handles
                    .iter()
                    .map(|entry| (*entry.key(), entry.value().clone()))
                    .collect();

                let mut bookmarks_to_flush: HashSet<BookmarkId> = HashSet::new();
                let mut docs_to_unload: Vec<DocumentId> = Vec::new();

                for (doc_id, handle) in actors {
                    if let Ok(true) = handle.should_auto_flush().await {
                        bookmarks_to_flush.insert(handle.bookmark_id);
                    }
                    if let Ok(true) = handle.should_unload().await {
                        docs_to_unload.push(doc_id);
                    }
                }

                for bm_id in bookmarks_to_flush {
                    if let Err(err) = documents
                        .flush_bookmark(bm_id, ChangeSource::Auto, None, None, None)
                        .await
                    {
                        error!(bookmark_id = %bm_id, error = %err, "failed to auto-flush bookmark");
                    }
                }

                for doc_id in docs_to_unload {
                    if let Err(err) = documents.unload(doc_id).await {
                        error!(document_id = %doc_id, error = %err, "failed to unload document");
                    }
                }
            }
        });
    }

    /// get an already-loaded document handle
    pub fn get(&self, document_id: DocumentId) -> Option<DocumentHandle> {
        self.handles.get(&document_id).map(|h| h.value().clone())
    }

    /// authorize a user to view or edit a `DocumentId`
    ///
    /// resolves document -> bookmark -> repo -> owning channel, enforcing private bookmark
    /// visibility, `read_only`, and `DocumentEdit` (or `ScriptManage` for redexes).
    pub async fn authorize_document(
        &self,
        user_id: UserId,
        document_id: DocumentId,
        require_edit: bool,
    ) -> Result<Document> {
        let info = self.get_document_auth_info(document_id).await?;

        if info.bookmark_private && info.bookmark_creator_id != user_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownDocument,
            )));
        }

        let channel_id = info.repo_owner.channel_id();
        let srv = self.globals.services();
        let mut perms = srv
            .perms
            .for_channel3(Some(user_id), channel_id)
            .await?
            .ensure_view()?;

        if require_edit {
            if info.document.read_only {
                return Err(Error::ApiError(ApiError::from_code(
                    ErrorCode::BookmarkImmutable,
                )));
            }

            let can_edit = perms.has(Permission::DocumentEdit)
                || (matches!(info.repo_owner, RepoOwner::Redex { .. })
                    && perms.has(Permission::ScriptManage));
            if !can_edit {
                perms.needs(Permission::DocumentEdit).check()?;
            }
        } else {
            perms.check()?;
        }

        Ok(info.document)
    }

    /// get document metadata after verifying view permission
    pub async fn get_metadata(&self, user_id: UserId, document_id: DocumentId) -> Result<Document> {
        self.authorize_document(user_id, document_id, false).await
    }

    /// invalidate cached auth metadata for a document
    pub async fn invalidate_document_auth(&self, document_id: DocumentId) {
        self.auth_cache.invalidate(&document_id).await;
    }

    /// get the per-bookmark serialization lock used for flushes and tree mutations
    pub(super) fn flush_lock_for(&self, bookmark_id: BookmarkId) -> Arc<tokio::sync::Mutex<()>> {
        self.flush_locks
            .entry(bookmark_id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// load a document actor into memory from Postgres if not already loaded
    pub async fn load(&self, document_id: DocumentId) -> Result<DocumentHandle> {
        if let Some(handle) = self.handles.get(&document_id) {
            return Ok(handle.clone());
        }

        let lock = self
            .loading
            .entry(document_id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;

        if let Some(handle) = self.handles.get(&document_id) {
            return Ok(handle.clone());
        }

        debug!(document_id = %document_id, "loading document");

        let mut rd = self.globals.begin_read().await?;
        let meta = rd.document_get(document_id).await?;
        let latest_snap = rd.document_snapshot_latest(document_id).await?;
        let legacy_updates = rd.document_legacy_updates_list(document_id).await?;
        drop(rd);

        let doc = Doc::new();
        match meta.kind {
            DocumentKind::Prose => {
                doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
            }
            DocumentKind::Plain => {
                doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
            }
        }

        {
            let mut txn = doc.transact_mut();
            if let Some(snap) = latest_snap {
                if !snap.snapshot.is_empty() {
                    let update = Update::decode_v1(&snap.snapshot)?;
                    txn.apply_update(update)?;
                }
            }
            for raw_update in &legacy_updates {
                if !raw_update.is_empty() {
                    let update = Update::decode_v1(raw_update)?;
                    txn.apply_update(update)?;
                }
            }
        }

        let drained_legacy = !legacy_updates.is_empty();
        if drained_legacy {
            let compacted = doc
                .transact()
                .encode_state_as_update_v1(&StateVector::default());
            let mut txn = self.globals.begin().await?;
            txn.document_snapshot_create(document_id, compacted).await?;
            txn.document_legacy_updates_delete(document_id).await?;
            txn.commit().await?;
        }

        let (update_tx, _) = broadcast::channel(128);
        let now = Instant::now();

        let actor = DocumentActor {
            document_id,
            kind: meta.kind,
            read_only: meta.read_only,
            doc,
            dirty: drained_legacy,
            dirty_authors: HashSet::new(),
            dirty_added: 0,
            dirty_removed: 0,
            last_change_flush: now,
            last_active: now,
            update_tx,
            presence: HashMap::new(),
        };

        let actor_ref = DocumentActor::spawn(actor);
        let handle = DocumentHandle::new(
            actor_ref,
            document_id,
            meta.kind,
            meta.repo_id,
            meta.bookmark_id,
        );
        self.handles.insert(document_id, handle.clone());

        Ok(handle)
    }

    /// flush if dirty and unload an inactive document actor from memory
    pub async fn unload(&self, document_id: DocumentId) -> Result<()> {
        let Some(handle) = self.handles.get(&document_id).map(|h| h.value().clone()) else {
            return Ok(());
        };

        if handle.is_dirty().await.unwrap_or(false) {
            self.flush_bookmark(handle.bookmark_id, ChangeSource::Auto, None, None, None)
                .await?;
        }

        // Re-check before removing in case an edit or presence arrived concurrently
        if !handle.should_unload().await.unwrap_or(false) || handle.is_dirty().await.unwrap_or(true)
        {
            return Ok(());
        }

        if let Some((_, removed)) = self.handles.remove(&document_id) {
            removed.stop();
        }
        self.loading.remove(&document_id);

        Ok(())
    }

    /// flush all dirty bookmarks and stop all loaded document actors during shutdown
    pub async fn unload_all(&self) {
        let actors: Vec<(DocumentId, DocumentHandle)> = self
            .handles
            .iter()
            .map(|e| (*e.key(), e.value().clone()))
            .collect();

        let mut dirty_bookmarks: HashSet<BookmarkId> = HashSet::new();
        for (_, handle) in &actors {
            if handle.is_dirty().await.unwrap_or(false) {
                dirty_bookmarks.insert(handle.bookmark_id);
            }
        }

        let mut flush_futs = FuturesUnordered::new();
        for bm_id in dirty_bookmarks {
            flush_futs.push(async move {
                (
                    bm_id,
                    self.flush_bookmark(bm_id, ChangeSource::Auto, None, None, None)
                        .await,
                )
            });
        }

        while let Some((bm_id, res)) = flush_futs.next().await {
            if let Err(err) = res {
                error!(bookmark_id = %bm_id, error = %err, "failed to flush bookmark on shutdown");
            }
        }

        for (doc_id, _) in actors {
            if let Some((_, handle)) = self.handles.remove(&doc_id) {
                handle.stop();
            }
            self.loading.remove(&doc_id);
        }
    }

    /// apply a raw yrs v1 CRDT update to a live document
    #[tracing::instrument(skip(self, update_bytes))]
    pub async fn apply_update(
        &self,
        document_id: DocumentId,
        author_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        update_bytes: &[u8],
    ) -> Result<()> {
        let handle = self.load(document_id).await?;
        handle
            .apply_update(author_id, origin_conn_id, update_bytes.to_vec())
            .await
    }

    /// read high-level `DocumentContent` (`Prose` or `Plain`) from a live document
    pub async fn get_content(&self, document_id: DocumentId) -> Result<DocumentContent> {
        let handle = self.load(document_id).await?;
        handle.get_content().await
    }

    /// replace high-level `DocumentContent` (`Prose` or `Plain`) on a live document
    pub async fn put_content(
        &self,
        document_id: DocumentId,
        author_id: UserId,
        put: DocumentContentPut,
    ) -> Result<()> {
        let handle = self.load(document_id).await?;
        handle.put_content(author_id, put).await
    }

    /// compute a yrs v1 diff from a client's encoded state vector
    pub async fn diff(&self, document_id: DocumentId, state_vector: &[u8]) -> Result<Vec<u8>> {
        let sv = if state_vector.is_empty() {
            StateVector::default()
        } else {
            StateVector::decode_v1(state_vector)
                .map_err(|_| Error::ApiError(ApiError::from_code(ErrorCode::InvalidData)))?
        };
        let handle = self.load(document_id).await?;
        handle.get_diff(sv).await
    }

    /// encode the full yrs v1 snapshot of a live document
    pub async fn get_snapshot(&self, document_id: DocumentId) -> Result<Vec<u8>> {
        let handle = self.load(document_id).await?;
        handle.get_snapshot().await
    }

    /// encode the current yrs v1 state vector of a live document
    pub async fn get_state_vector(&self, document_id: DocumentId) -> Result<Vec<u8>> {
        let handle = self.load(document_id).await?;
        handle.get_state_vector().await
    }

    /// subscribe to live `DocumentEvent` broadcasts for a document
    pub async fn subscribe(
        &self,
        document_id: DocumentId,
    ) -> Result<broadcast::Receiver<DocumentEvent>> {
        let handle = self.load(document_id).await?;
        handle.subscribe().await
    }

    /// upsert cursor presence for a connection and broadcast to subscribers
    pub async fn broadcast_presence(
        &self,
        document_id: DocumentId,
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    ) -> Result<()> {
        if let Some(handle) = self.handles.get(&document_id).map(|h| h.value().clone()) {
            handle
                .presence_upsert(user_id, origin_conn_id, cursor_head, cursor_tail)
                .await?;
        }
        Ok(())
    }

    /// remove cursor presence for a connection and flush immediately if the last subscriber left dirty edits
    pub async fn remove_presence(
        &self,
        document_id: DocumentId,
        user_id: UserId,
        conn_id: ConnectionId,
    ) -> Result<()> {
        let Some(handle) = self.handles.get(&document_id).map(|h| h.value().clone()) else {
            return Ok(());
        };

        let should_flush = handle.presence_delete(user_id, conn_id).await?;
        if should_flush {
            if let Err(err) = self
                .flush_bookmark(
                    handle.bookmark_id,
                    ChangeSource::Auto,
                    Some(user_id),
                    None,
                    None,
                )
                .await
            {
                warn!(
                    bookmark_id = %handle.bookmark_id,
                    document_id = %document_id,
                    error = %err,
                    "failed to flush bookmark on last subscriber disconnect"
                );
            }
        }

        Ok(())
    }

    /// list all active cursor presences on a document
    pub async fn get_presence(
        &self,
        document_id: DocumentId,
    ) -> Result<
        Vec<(
            UserId,
            DocumentPosition,
            Option<DocumentPosition>,
            ConnectionId,
        )>,
    > {
        if let Some(handle) = self.handles.get(&document_id).map(|h| h.value().clone()) {
            handle.presence_list().await
        } else {
            Ok(vec![])
        }
    }

    /// attach an uploaded media item to the document's owning repo so media GC retains it
    pub async fn attach_media(
        &self,
        user_id: UserId,
        document_id: DocumentId,
        media_id: MediaId,
    ) -> Result<()> {
        let doc = self.authorize_document(user_id, document_id, true).await?;
        let srv = self.globals.services();
        let media_item = srv.media.get(media_id).await?;
        let media = media_item.media();

        let mut txn = self.globals.begin().await?;
        let mut linker = crate::services::media::MediaLinker::new(user_id);
        linker
            .create(common::v2::types::media::MediaLinkType::Repo {
                repo_id: doc.repo_id,
            })
            .media(&media);
        linker
            .write(&mut *txn)
            .await
            .map_err(|e| Error::from(kerosene_core::error::ServerError::from(e)))?;
        txn.commit().await?;

        Ok(())
    }

    /// compute a merged yrs snapshot combining `target_doc_id`'s state with `source_snapshot`
    ///
    /// does not mutate any live `DocumentActor`; callers apply `source_snapshot` to loaded actors
    /// only after the enclosing database transaction commits.
    pub(super) async fn compute_merged_snapshot(
        &self,
        txn: &mut dyn lamprey_backend_data_postgres::Data,
        target_doc_id: DocumentId,
        doc_kind: DocumentKind,
        source_snapshot: &[u8],
    ) -> Result<Vec<u8>> {
        let target_snapshot =
            if let Some(handle) = self.handles.get(&target_doc_id).map(|h| h.value().clone()) {
                handle.get_snapshot().await?
            } else {
                txn.document_snapshot_latest(target_doc_id)
                    .await?
                    .map(|s| s.snapshot)
                    .unwrap_or_default()
            };

        let merged_doc = Doc::new();
        match doc_kind {
            DocumentKind::Prose => {
                merged_doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
            }
            DocumentKind::Plain => {
                merged_doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
            }
        }

        {
            let mut ytxn = merged_doc.transact_mut();
            if !target_snapshot.is_empty() {
                ytxn.apply_update(Update::decode_v1(&target_snapshot)?)?;
            }
            if !source_snapshot.is_empty() {
                ytxn.apply_update(Update::decode_v1(source_snapshot)?)?;
            }
        }

        if doc_kind == DocumentKind::Plain {
            let text = merged_doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
            let len = text.get_string(&merged_doc.transact()).len();
            if len > MAX_PLAIN_DOCUMENT_BYTES {
                return Err(Error::ApiError(ApiError::from_code(
                    ErrorCode::FileTooLarge,
                )));
            }
        }

        Ok(merged_doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default()))
    }

    async fn get_document_auth_info(&self, document_id: DocumentId) -> Result<DocumentAuthInfo> {
        self.auth_cache
            .try_get_with(document_id, async {
                let mut rd = self.globals.begin_read().await?;
                let document = rd.document_get(document_id).await?;
                let repo = rd.repo_get(document.repo_id).await?;
                let bookmark = rd.bookmark_get_by_id(document.bookmark_id).await?;
                drop(rd);

                Result::Ok(DocumentAuthInfo {
                    document,
                    repo_owner: repo.owner,
                    bookmark_private: bookmark.private,
                    bookmark_creator_id: bookmark.creator_id,
                })
            })
            .await
            .map_err(|err| err.fake_clone())
    }
}
