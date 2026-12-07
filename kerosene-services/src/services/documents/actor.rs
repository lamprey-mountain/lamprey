use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::v1::types::components::{Component, ComponentCanonical, ComponentType, IdAllocator};
use common::v1::types::document::{
    DocumentContent, DocumentContentPut, DocumentKind, DocumentPosition,
};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v2::types::{BookmarkId, ConnectionId, DocumentId, RepoId, UserId};
use kameo::{Actor, actor::ActorRef};
use lamprey_backend_core::{Error, Result};
use tokio::sync::broadcast;
use tracing::debug;
use yrs::types::{Delta, Event};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{DeepObservable, Doc, GetString, Out, ReadTxn, StateVector, Text, Transact, Update};

use crate::services::documents::serialized::{self, FromDoc, SerializedProse};
use crate::services::documents::util::{
    AUTO_FLUSH_INTERVAL, DOCUMENT_ROOT_NAME, IDLE_UNLOAD_INTERVAL, MAX_PLAIN_DOCUMENT_BYTES,
    content_from_doc, get_update_len,
};
use crate::services::documents::{DocumentDirtySnapshot, DocumentEvent};

/// live collaborative CRDT actor backed by a single `yrs::Doc`
#[derive(Actor)]
pub struct DocumentActor {
    pub(super) document_id: DocumentId,
    pub(super) kind: DocumentKind,
    pub(super) read_only: bool,

    pub(super) doc: Doc,

    pub(super) dirty: bool,
    pub(super) dirty_authors: HashSet<UserId>,
    pub(super) dirty_added: u64,
    pub(super) dirty_removed: u64,
    pub(super) last_change_flush: Instant,
    pub(super) last_active: Instant,

    pub(super) update_tx: broadcast::Sender<DocumentEvent>,
    pub(super) presence: HashMap<(UserId, ConnectionId), PresenceData>,
}

/// active cursor presence for a single connection
#[derive(Clone, Debug)]
pub struct PresenceData {
    pub cursor_head: DocumentPosition,
    pub cursor_tail: Option<DocumentPosition>,
}

/// cloneable handle to a running `DocumentActor`
#[derive(Clone)]
pub struct DocumentHandle {
    actor_ref: ActorRef<DocumentActor>,
    pub document_id: DocumentId,
    pub kind: DocumentKind,
    pub repo_id: RepoId,
    pub bookmark_id: BookmarkId,
}

#[kameo::messages]
impl DocumentActor {
    /// get a broadcast receiver for live document updates and presence
    #[message]
    pub fn subscribe(&self) -> broadcast::Receiver<DocumentEvent> {
        self.update_tx.subscribe()
    }

    /// update whether this actor rejects writes
    #[message]
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// get high-level content (`Prose` or `Plain`)
    #[message]
    pub fn get_content(&self) -> Result<DocumentContent> {
        Ok(content_from_doc(self.kind, &self.doc))
    }

    /// get full encoded yrs state vector
    #[message]
    pub fn get_state_vector(&self) -> Vec<u8> {
        self.doc.transact().state_vector().encode_v1()
    }

    /// get encoded yrs diff from a state vector
    #[message]
    pub fn get_diff(&self, state_vector: StateVector) -> Vec<u8> {
        self.doc.transact().encode_diff_v1(&state_vector)
    }

    /// get full encoded yrs snapshot
    #[message]
    pub fn get_snapshot(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    /// check if dirty edits are due for periodic 15s auto-flush
    #[message]
    pub fn should_auto_flush(&self) -> bool {
        self.dirty && self.last_change_flush.elapsed() >= AUTO_FLUSH_INTERVAL
    }

    /// check if this actor has unsaved edits
    #[message]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// check if this actor has been idle with no connected presence long enough to unload
    #[message]
    pub fn should_unload(&self) -> bool {
        self.presence.is_empty() && self.last_active.elapsed() >= IDLE_UNLOAD_INTERVAL
    }

    /// atomically snapshot and clear accumulated dirty state for a bookmark flush
    #[message]
    pub fn take_dirty_snapshot(&mut self) -> Option<DocumentDirtySnapshot> {
        if !self.dirty {
            return None;
        }

        let snapshot = self
            .doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let authors: Vec<UserId> = self.dirty_authors.drain().collect();
        let stat_added = self.dirty_added;
        let stat_removed = self.dirty_removed;

        self.dirty = false;
        self.dirty_added = 0;
        self.dirty_removed = 0;
        self.last_change_flush = Instant::now();

        Some(DocumentDirtySnapshot {
            snapshot,
            authors,
            stat_added,
            stat_removed,
        })
    }

    /// restore dirty tracking if a bookmark flush failed to commit to Postgres
    #[message]
    pub fn restore_dirty(&mut self, authors: Vec<UserId>, stat_added: u64, stat_removed: u64) {
        self.dirty = true;
        self.dirty_authors.extend(authors);
        self.dirty_added = self.dirty_added.saturating_add(stat_added);
        self.dirty_removed = self.dirty_removed.saturating_add(stat_removed);
    }

    /// upsert presence cursor for a connection and broadcast to subscribers
    #[message]
    pub fn broadcast_presence(
        &mut self,
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    ) {
        self.last_active = Instant::now();
        if let Some(conn_id) = origin_conn_id {
            self.presence.insert(
                (user_id, conn_id),
                PresenceData {
                    cursor_head: cursor_head.clone(),
                    cursor_tail: cursor_tail.clone(),
                },
            );
        }
        let _ = self.update_tx.send(DocumentEvent::Presence {
            user_id,
            origin_conn_id,
            cursor_head,
            cursor_tail,
        });
    }

    /// remove presence for a connection; returns `true` if no subscribers remain and the actor is dirty
    #[message]
    pub fn presence_delete(&mut self, user_id: UserId, conn_id: ConnectionId) -> bool {
        if self.presence.remove(&(user_id, conn_id)).is_some() {
            if self.presence.is_empty() {
                self.last_active = Instant::now();
            }

            let user_still_present = self.presence.keys().any(|(uid, _)| *uid == user_id);
            if !user_still_present {
                let _ = self.update_tx.send(DocumentEvent::PresenceRemove {
                    user_id,
                    origin_conn_id: Some(conn_id),
                });
            }
        }

        self.presence.is_empty() && self.dirty
    }

    /// list all active presence cursors
    #[message]
    pub fn presence_get(
        &self,
    ) -> Vec<(
        UserId,
        DocumentPosition,
        Option<DocumentPosition>,
        ConnectionId,
    )> {
        self.presence
            .iter()
            .map(|((uid, conn_id), data)| {
                (
                    *uid,
                    data.cursor_head.clone(),
                    data.cursor_tail.clone(),
                    *conn_id,
                )
            })
            .collect()
    }

    /// replace the document's content (`Prose` or `Plain`)
    #[message]
    pub fn put_content(&mut self, author_id: UserId, put: DocumentContentPut) -> Result<()> {
        if self.read_only {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let (stat_added, stat_removed, update_bytes) = match (self.kind, put) {
            (DocumentKind::Plain, DocumentContentPut::Plain { content }) => {
                if content.len() > MAX_PLAIN_DOCUMENT_BYTES {
                    return Err(Error::ApiError(ApiError::from_code(
                        ErrorCode::FileTooLarge,
                    )));
                }

                let text = self.doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
                let old_len = {
                    let txn = self.doc.transact();
                    text.get_string(&txn).chars().count() as u64
                };
                let new_len = content.chars().count() as u64;

                let update_out = Arc::new(Mutex::new(Vec::new()));
                let update_out_inner = update_out.clone();
                let _ = self.doc.observe_update_v1("put_content", move |_, event| {
                    let mut u = update_out_inner.lock().unwrap();
                    u.extend_from_slice(&event.update);
                });

                {
                    let mut txn = self.doc.transact_mut();
                    let cur_utf_len = text.len(&txn);
                    if cur_utf_len > 0 {
                        text.remove_range(&mut txn, 0, cur_utf_len);
                    }
                    if !content.is_empty() {
                        text.insert(&mut txn, 0, &content);
                    }
                }

                let _ = self.doc.unobserve_update_v1("put_content");
                let bytes = update_out.lock().unwrap().clone();
                (new_len, old_len, bytes)
            }
            (DocumentKind::Prose, DocumentContentPut::Prose { components }) => {
                let old_prose = SerializedProse::from_doc_lenient(&self.doc);
                let stat_removed = old_prose
                    .components
                    .iter()
                    .map(|c| match &c.ty {
                        ComponentType::Text { content } => content.chars().count(),
                        _ => 0,
                    })
                    .sum::<usize>() as u64;

                let stat_added = components
                    .iter()
                    .map(|c| match &c.ty {
                        ComponentType::Text { content } => content.chars().count(),
                        _ => 0,
                    })
                    .sum::<usize>() as u64;

                let update_out = Arc::new(Mutex::new(Vec::new()));
                let update_out_inner = update_out.clone();
                let _ = self.doc.observe_update_v1("put_content", move |_, event| {
                    let mut u = update_out_inner.lock().unwrap();
                    *u = event.update.to_vec();
                });

                let mut allocator = IdAllocator::new();
                let canonical: Vec<ComponentCanonical> = components
                    .into_iter()
                    .map(|c| {
                        let id = allocator.allocate(c.id);
                        match c.ty {
                            ComponentType::Text { content } => Component {
                                id,
                                ty: ComponentType::Text { content },
                                allow: None,
                            },
                            _ => Component {
                                id,
                                ty: ComponentType::Text {
                                    content: String::new(),
                                },
                                allow: None,
                            },
                        }
                    })
                    .collect();

                #[allow(deprecated)]
                serialized::serdoc_apply_to_doc(&self.doc, &canonical);
                let _ = self.doc.unobserve_update_v1("put_content");
                let bytes = update_out.lock().unwrap().clone();
                (stat_added, stat_removed, bytes)
            }
            _ => {
                return Err(Error::ApiError(ApiError::with_message(
                    ErrorCode::InvalidData,
                    "document content type does not match document kind".to_string(),
                )));
            }
        };

        if update_bytes.is_empty() {
            return Ok(());
        }

        if !self.dirty {
            self.last_change_flush = Instant::now();
        }
        self.dirty = true;
        self.dirty_authors.insert(author_id);
        self.dirty_added = self.dirty_added.saturating_add(stat_added);
        self.dirty_removed = self.dirty_removed.saturating_add(stat_removed);
        self.last_active = Instant::now();

        let _ = self.update_tx.send(DocumentEvent::Update {
            user_id: author_id,
            origin_conn_id: None,
            update: update_bytes,
        });

        Ok(())
    }

    /// apply a raw yrs v1 update with root-ref validation and 256 KiB plain limit enforcement
    #[message]
    pub fn apply_update(
        &mut self,
        author_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        update_bytes: Vec<u8>,
    ) -> Result<()> {
        if self.read_only {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        validate_update_root_refs(self.kind, &update_bytes)?;

        if self.kind == DocumentKind::Plain {
            let current_len = {
                let text = self.doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
                let txn = self.doc.transact();
                text.get_string(&txn).len()
            };

            if current_len.saturating_add(update_bytes.len()) > MAX_PLAIN_DOCUMENT_BYTES {
                // Verify exact post-apply byte size on a probe clone before mutating self.doc
                let probe = Doc::new();
                let probe_text = probe.get_or_insert_text(DOCUMENT_ROOT_NAME);
                let base_state = self
                    .doc
                    .transact()
                    .encode_state_as_update_v1(&StateVector::default());
                {
                    let mut ptxn = probe.transact_mut();
                    ptxn.apply_update(Update::decode_v1(&base_state)?)?;
                    ptxn.apply_update(Update::decode_v1(&update_bytes)?)?;
                }
                let resulting_len = probe_text.get_string(&probe.transact()).len();
                if resulting_len > MAX_PLAIN_DOCUMENT_BYTES {
                    return Err(Error::ApiError(ApiError::from_code(
                        ErrorCode::FileTooLarge,
                    )));
                }
            }
        }

        let update = Update::decode_v1(&update_bytes)
            .map_err(|_| Error::ApiError(ApiError::from_code(ErrorCode::InvalidData)))?;

        let stats = Arc::new(Mutex::new((0usize, 0usize)));
        let stats_inner = stats.clone();

        match self.kind {
            DocumentKind::Prose => {
                let xml = self.doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
                xml.observe_deep("deep_stats", move |txn, events| {
                    accumulate_deep_stats(txn, events, &stats_inner);
                });
            }
            DocumentKind::Plain => {
                let text = self.doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
                text.observe_deep("deep_stats", move |txn, events| {
                    accumulate_deep_stats(txn, events, &stats_inner);
                });
            }
        }

        {
            let mut txn = self.doc.transact_mut();
            txn.apply_update(update)?;
        }

        match self.kind {
            DocumentKind::Prose => {
                let xml = self.doc.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
                xml.unobserve_deep("deep_stats");
            }
            DocumentKind::Plain => {
                let text = self.doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
                text.unobserve_deep("deep_stats");
            }
        }

        let (stat_inserted, stat_deleted) = {
            let s = stats.lock().unwrap();
            (s.0 as u64, s.1 as u64)
        };

        debug!(
            document_id = %self.document_id,
            stat_inserted,
            stat_deleted,
            "applied document update"
        );

        if !self.dirty {
            self.last_change_flush = Instant::now();
        }
        self.dirty = true;
        self.dirty_authors.insert(author_id);
        self.dirty_added = self.dirty_added.saturating_add(stat_inserted);
        self.dirty_removed = self.dirty_removed.saturating_add(stat_deleted);
        self.last_active = Instant::now();

        let _ = self.update_tx.send(DocumentEvent::Update {
            user_id: author_id,
            origin_conn_id,
            update: update_bytes,
        });

        Ok(())
    }

    /// apply a Yjs update already persisted by a sync or merge change
    ///
    /// updates the live CRDT state and broadcasts the delta to subscribers
    /// without marking an otherwise-clean actor as dirty.
    #[message]
    pub fn apply_merged_update(&mut self, user_id: UserId, update_bytes: Vec<u8>) -> Result<()> {
        if update_bytes.is_empty() {
            return Ok(());
        }

        let update = Update::decode_v1(&update_bytes)
            .map_err(|_| Error::ApiError(ApiError::from_code(ErrorCode::InvalidData)))?;
        let before_sv = self.doc.transact().state_vector();
        {
            let mut txn = self.doc.transact_mut();
            txn.apply_update(update)?;
        }
        let after_sv = self.doc.transact().state_vector();

        if after_sv != before_sv {
            let diff = self.doc.transact().encode_diff_v1(&before_sv);
            self.last_active = Instant::now();
            let _ = self.update_tx.send(DocumentEvent::Update {
                user_id,
                origin_conn_id: None,
                update: diff,
            });
        }

        Ok(())
    }
}

impl DocumentHandle {
    pub(super) fn new(
        actor_ref: ActorRef<DocumentActor>,
        document_id: DocumentId,
        kind: DocumentKind,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Self {
        Self {
            actor_ref,
            document_id,
            kind,
            repo_id,
            bookmark_id,
        }
    }

    pub async fn subscribe(&self) -> Result<broadcast::Receiver<DocumentEvent>> {
        self.actor_ref
            .ask(Subscribe {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn set_read_only(&self, read_only: bool) -> Result<()> {
        self.actor_ref
            .ask(SetReadOnly { read_only })
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn get_content(&self) -> Result<DocumentContent> {
        self.actor_ref
            .ask(GetContent {})
            .await
            .map_err(|e| match e {
                kameo::error::SendError::HandlerError(err) => err,
                other => Error::Internal(other.to_string()),
            })
    }

    pub async fn put_content(&self, author_id: UserId, put: DocumentContentPut) -> Result<()> {
        self.actor_ref
            .ask(PutContent { author_id, put })
            .await
            .map_err(|e| match e {
                kameo::error::SendError::HandlerError(err) => err,
                other => Error::Internal(other.to_string()),
            })
    }

    pub async fn apply_update(
        &self,
        author_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        update_bytes: Vec<u8>,
    ) -> Result<()> {
        self.actor_ref
            .ask(ApplyUpdate {
                author_id,
                origin_conn_id,
                update_bytes,
            })
            .await
            .map_err(|e| match e {
                kameo::error::SendError::HandlerError(err) => err,
                other => Error::Internal(other.to_string()),
            })
    }

    pub async fn apply_merged_update(&self, user_id: UserId, update_bytes: Vec<u8>) -> Result<()> {
        self.actor_ref
            .ask(ApplyMergedUpdate {
                user_id,
                update_bytes,
            })
            .await
            .map_err(|e| match e {
                kameo::error::SendError::HandlerError(err) => err,
                other => Error::Internal(other.to_string()),
            })
    }

    pub async fn get_diff(&self, state_vector: StateVector) -> Result<Vec<u8>> {
        self.actor_ref
            .ask(GetDiff { state_vector })
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn get_snapshot(&self) -> Result<Vec<u8>> {
        self.actor_ref
            .ask(GetSnapshot {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn get_state_vector(&self) -> Result<Vec<u8>> {
        self.actor_ref
            .ask(GetStateVector {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn should_auto_flush(&self) -> Result<bool> {
        self.actor_ref
            .ask(ShouldAutoFlush {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn is_dirty(&self) -> Result<bool> {
        self.actor_ref
            .ask(IsDirty {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn should_unload(&self) -> Result<bool> {
        self.actor_ref
            .ask(ShouldUnload {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn take_dirty_snapshot(&self) -> Result<Option<DocumentDirtySnapshot>> {
        self.actor_ref
            .ask(TakeDirtySnapshot {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn restore_dirty(
        &self,
        authors: Vec<UserId>,
        stat_added: u64,
        stat_removed: u64,
    ) -> Result<()> {
        self.actor_ref
            .ask(RestoreDirty {
                authors,
                stat_added,
                stat_removed,
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn presence_upsert(
        &self,
        user_id: UserId,
        origin_conn_id: Option<ConnectionId>,
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    ) -> Result<()> {
        self.actor_ref
            .ask(BroadcastPresence {
                user_id,
                origin_conn_id,
                cursor_head,
                cursor_tail,
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn presence_delete(&self, user_id: UserId, conn_id: ConnectionId) -> Result<bool> {
        self.actor_ref
            .ask(PresenceDelete { user_id, conn_id })
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub async fn presence_list(
        &self,
    ) -> Result<
        Vec<(
            UserId,
            DocumentPosition,
            Option<DocumentPosition>,
            ConnectionId,
        )>,
    > {
        self.actor_ref
            .ask(PresenceGet {})
            .await
            .map_err(|e| Error::Internal(e.to_string()))
    }

    pub fn stop(&self) {
        let _ = self.actor_ref.kill();
    }
}

fn validate_update_root_refs(kind: DocumentKind, update_bytes: &[u8]) -> Result<()> {
    let update = Update::decode_v1(update_bytes)
        .map_err(|_| Error::ApiError(ApiError::from_code(ErrorCode::InvalidData)))?;

    let probe = Doc::new();
    match kind {
        DocumentKind::Prose => {
            probe.get_or_insert_xml_fragment(DOCUMENT_ROOT_NAME);
        }
        DocumentKind::Plain => {
            probe.get_or_insert_text(DOCUMENT_ROOT_NAME);
        }
    }

    {
        let mut ptxn = probe.transact_mut();
        ptxn.apply_update(update)?;
        let valid = ptxn.root_refs().all(|(name, out)| {
            name == DOCUMENT_ROOT_NAME
                && match kind {
                    DocumentKind::Prose => matches!(out, Out::YXmlFragment(_)),
                    DocumentKind::Plain => matches!(out, Out::YText(_)),
                }
        });
        if !valid {
            return Err(Error::ApiError(ApiError::with_message(
                ErrorCode::InvalidData,
                "invalid root reference for document".to_string(),
            )));
        }
    }

    Ok(())
}

fn accumulate_deep_stats(
    txn: &yrs::TransactionMut<'_>,
    events: &yrs::types::Events<'_>,
    stats: &Arc<Mutex<(usize, usize)>>,
) {
    let mut stats = stats.lock().unwrap();
    for e in events.iter() {
        match e {
            Event::Text(e) => {
                for change in e.delta(txn) {
                    match change {
                        Delta::Inserted(t, _) => stats.0 += get_update_len(t, txn),
                        Delta::Deleted(len) => stats.1 += (*len) as usize,
                        Delta::Retain(_, _) => {}
                    }
                }
            }
            Event::XmlText(e) => {
                for change in e.delta(txn) {
                    match change {
                        Delta::Inserted(t, _) => stats.0 += get_update_len(t, txn),
                        Delta::Deleted(len) => stats.1 += (*len) as usize,
                        Delta::Retain(_, _) => {}
                    }
                }
            }
            Event::XmlFragment(e) => {
                for change in e.delta(txn) {
                    match change {
                        yrs::types::Change::Added(values) => {
                            for v in values {
                                stats.0 += get_update_len(v, txn);
                            }
                        }
                        yrs::types::Change::Removed(len) => stats.1 += (*len) as usize,
                        yrs::types::Change::Retain(_) => {}
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::documents::util::plain_doc_snapshot;
    use kameo::actor::Spawn;

    fn spawn_plain_actor(initial: &str, read_only: bool) -> DocumentHandle {
        let doc = Doc::new();
        let text = doc.get_or_insert_text(DOCUMENT_ROOT_NAME);
        if !initial.is_empty() {
            let mut txn = doc.transact_mut();
            text.insert(&mut txn, 0, initial);
        }

        let doc_id = DocumentId::new();
        let repo_id = RepoId::new();
        let bm_id = BookmarkId::new();
        let (update_tx, _) = broadcast::channel(32);
        let now = Instant::now();

        let actor_ref = DocumentActor::spawn(DocumentActor {
            document_id: doc_id,
            kind: DocumentKind::Plain,
            read_only,
            doc,
            dirty: false,
            dirty_authors: HashSet::new(),
            dirty_added: 0,
            dirty_removed: 0,
            last_change_flush: now,
            last_active: now,
            update_tx,
            presence: HashMap::new(),
        });

        DocumentHandle::new(actor_ref, doc_id, DocumentKind::Plain, repo_id, bm_id)
    }

    #[tokio::test]
    async fn plain_actor_enforces_256k_limit_root_refs_and_read_only() {
        let handle = spawn_plain_actor("", false);
        let alice = UserId::new();

        // Reject > 256 KiB via put_content
        let oversized = "a".repeat(MAX_PLAIN_DOCUMENT_BYTES + 1);
        let err = handle
            .put_content(alice, DocumentContentPut::Plain { content: oversized })
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::ApiError(ApiError {
                code: ErrorCode::FileTooLarge,
                ..
            })
        ));

        // Reject > 256 KiB via raw yrs update without mutating actor state
        let big_update = plain_doc_snapshot(&"b".repeat(MAX_PLAIN_DOCUMENT_BYTES + 10));
        let err = handle
            .apply_update(alice, None, big_update)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::ApiError(ApiError {
                code: ErrorCode::FileTooLarge,
                ..
            })
        ));
        assert!(!handle.is_dirty().await.unwrap());

        // Reject update targeting a rogue root ref
        let rogue_doc = Doc::new();
        let rogue_text = rogue_doc.get_or_insert_text("evil_root");
        {
            let mut txn = rogue_doc.transact_mut();
            rogue_text.insert(&mut txn, 0, "nope");
        }
        let rogue_update = rogue_doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let err = handle
            .apply_update(alice, None, rogue_update)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::ApiError(ApiError {
                code: ErrorCode::InvalidData,
                ..
            })
        ));

        // Valid update succeeds, marks dirty, and can be snapshotted + restored
        let valid_update = plain_doc_snapshot("hello world");
        handle
            .apply_update(alice, None, valid_update)
            .await
            .unwrap();
        assert!(handle.is_dirty().await.unwrap());

        let dirty = handle.take_dirty_snapshot().await.unwrap().unwrap();
        assert!(!handle.is_dirty().await.unwrap());
        assert_eq!(dirty.authors, vec![alice]);
        assert!(dirty.stat_added >= 11);

        handle
            .restore_dirty(dirty.authors, dirty.stat_added, dirty.stat_removed)
            .await
            .unwrap();
        assert!(handle.is_dirty().await.unwrap());

        // Freeze read_only rejects further edits
        handle.set_read_only(true).await.unwrap();
        let err = handle
            .put_content(
                alice,
                DocumentContentPut::Plain {
                    content: "blocked".to_string(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::ApiError(ApiError {
                code: ErrorCode::BookmarkImmutable,
                ..
            })
        ));

        handle.stop();
    }

    #[tokio::test]
    async fn presence_delete_triggers_flush_only_when_last_subscriber_leaves_dirty() {
        let handle = spawn_plain_actor("", false);
        let alice = UserId::new();
        let conn1 = ConnectionId::new();
        let conn2 = ConnectionId::new();
        let mut rx = handle.subscribe().await.unwrap();

        let pos = DocumentPosition(b"0".to_vec());
        handle
            .presence_upsert(alice, Some(conn1), pos.clone(), None)
            .await
            .unwrap();
        handle
            .presence_upsert(alice, Some(conn2), pos.clone(), None)
            .await
            .unwrap();

        handle
            .put_content(
                alice,
                DocumentContentPut::Plain {
                    content: "hi".to_string(),
                },
            )
            .await
            .unwrap();

        // Drain the 2 Presence + 1 Update events
        let _ = rx.recv().await.unwrap();
        let _ = rx.recv().await.unwrap();
        let _ = rx.recv().await.unwrap();

        // First connection disconnects -> alice still has conn2, so no flush & no PresenceRemove
        assert!(!handle.presence_delete(alice, conn1).await.unwrap());
        assert!(rx.try_recv().is_err());

        // Last connection disconnects while dirty -> returns true & broadcasts PresenceRemove
        assert!(handle.presence_delete(alice, conn2).await.unwrap());
        assert!(matches!(
            rx.recv().await.unwrap(),
            DocumentEvent::PresenceRemove { user_id, .. } if user_id == alice
        ));

        // After taking dirty snapshot, apply_merged_update updates doc without marking dirty
        let _ = handle.take_dirty_snapshot().await.unwrap();
        let merged_update = plain_doc_snapshot(" merged");
        handle
            .apply_merged_update(alice, merged_update)
            .await
            .unwrap();
        assert!(!handle.is_dirty().await.unwrap());

        handle.stop();
    }
}
