#[cfg(test)]
mod flush_tests;
mod history;
mod merge;
#[cfg(test)]
mod perm_tests;

use std::collections::{HashMap, HashSet};

use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::pagination::{PaginationQuery, PaginationResponse};
use common::v1::types::repo::{
    Bookmark, BookmarkCreate, BookmarkFlush, BookmarkListParams, BookmarkPatch, BookmarkSource,
    BookmarkState, Change, ChangeDetail, ChangeFile, ChangeFileContent, ChangeListParams,
    ChangeSource, File, FileContent, FileCreate, FilePatch, Repo, RepoKind, RepoOwner, RepoPatch,
};
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DocumentId, FileId, MessageSync, Permission, RepoId, UserId,
};
use common::v2::types::media::Media;
use common::v2::types::sync::dispatch::repo::{
    BookmarkCreate as DispatchBookmarkCreate, BookmarkDelete as DispatchBookmarkDelete,
    BookmarkUpdate as DispatchBookmarkUpdate, ChangeCreate as DispatchChangeCreate, DispatchRepo,
    FileCreate as DispatchFileCreate, FileDelete as DispatchFileDelete,
    FileUpdate as DispatchFileUpdate, RepoUpdate as DispatchRepoUpdate,
};
use lamprey_backend_core::types::permission::{CheckPermissions, Permissions2};
use lamprey_backend_data_postgres::{
    Data, DbBookmarkCreate, DbChangeCreate, DbChangeFile, DbChangeFileContent, DbFileUpdate,
    DbRepoFile, DbRepoFileContent,
};
use tokio::sync::broadcast;
use validator::Validate;

use crate::prelude::*;
use crate::services::documents::util::{
    content_from_snapshot, empty_doc_snapshot, validate_file_name,
};
use crate::services::documents::{DocumentDirtySnapshot, ServiceDocuments};

pub use history::group_changes;
pub use merge::{MergePlan, MergePlanError, PlannedContent, PlannedFile, plan_three_way_merge};

/// broadcast payload delivered on `StreamHeader::Repo`
#[derive(Clone, Debug)]
pub struct RepoBroadcastEvent {
    /// when `Some(creator_id)`, this event targets a private bookmark and must only be sent to that user
    pub private_owner: Option<UserId>,
    pub dispatch: DispatchRepo,
}

/// frozen content of a file at a specific immutable `Change`
#[derive(Debug, Clone)]
pub enum ChangeFileContentData {
    Document(DocumentContent),
    Media(Media),
    Directory,
}

/// extension helpers on `RepoOwner`
pub(crate) trait RepoOwnerExt {
    fn channel_id(&self) -> ChannelId;
}

impl RepoOwnerExt for RepoOwner {
    fn channel_id(&self) -> ChannelId {
        match *self {
            RepoOwner::Channel { channel_id } => channel_id,
            RepoOwner::Redex { channel_id, .. } => channel_id,
        }
    }
}

/// outcome of flushing a bookmark under its per-bookmark flush lock
#[derive(Debug, Clone)]
pub enum FlushBookmarkResult {
    /// new immutable change committed from dirty live state
    Flushed(Change),
    /// bookmark had no dirty changes; returns the head change observed under the lock
    Clean(Change),
    /// bookmark no longer exists
    Missing,
}

impl FlushBookmarkResult {
    /// return the head change id observed or created under the flush lock
    pub fn head_id(&self) -> Option<ChangeId> {
        match self {
            Self::Flushed(change) | Self::Clean(change) => Some(change.id),
            Self::Missing => None,
        }
    }
}

impl ServiceDocuments {
    /// subscribe to live VCS dispatch events for a repo
    pub fn subscribe_repo(&self, repo_id: RepoId) -> broadcast::Receiver<RepoBroadcastEvent> {
        self.repo_txs
            .entry(repo_id)
            .or_insert_with(|| broadcast::channel(128).0)
            .subscribe()
    }

    /// broadcast a repo dispatch event to all live `StreamHeader::Repo` subscribers
    pub(super) fn broadcast_repo(
        &self,
        repo_id: RepoId,
        private_owner: Option<UserId>,
        dispatch: DispatchRepo,
    ) {
        if let Some(tx) = self.repo_txs.get(&repo_id) {
            let _ = tx.send(RepoBroadcastEvent {
                private_owner,
                dispatch,
            });
        }
    }

    /// verify that `user_id` can view the repo's owning channel
    pub async fn authorize_repo_view(
        &self,
        user_id: UserId,
        repo_id: RepoId,
    ) -> Result<(Repo, Permissions2<CheckPermissions>)> {
        let mut rd = self.globals.begin_read().await?;
        let repo = rd.repo_get(repo_id).await?;
        drop(rd);

        let srv = self.globals.services();
        let perms = srv
            .perms
            .for_channel3(Some(user_id), repo.owner.channel_id())
            .await?
            .ensure_view()?;

        Ok((repo, perms))
    }

    /// verify that `user_id` can edit content inside a repo
    pub async fn authorize_repo_edit(
        &self,
        user_id: UserId,
        repo_id: RepoId,
    ) -> Result<(Repo, Permissions2<CheckPermissions>)> {
        let (repo, mut perms) = self.authorize_repo_view(user_id, repo_id).await?;
        ensure_repo_edit_perm(&repo.owner, &mut perms)?;
        Ok((repo, perms))
    }

    /// verify that `user_id` can view a specific bookmark (hiding private bookmarks of other users)
    pub async fn authorize_bookmark_read(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<(Repo, Bookmark)> {
        let (repo, _) = self.authorize_repo_view(user_id, repo_id).await?;
        let mut rd = self.globals.begin_read().await?;
        let bookmark = rd.bookmark_get(repo_id, bookmark_id).await?;
        drop(rd);

        if bookmark.private && bookmark.creator_id != user_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        Ok((repo, bookmark))
    }

    /// verify that `user_id` can view a specific immutable change (hiding changes only
    /// reachable from other users' private bookmarks)
    pub async fn authorize_change_read(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        change_id: ChangeId,
    ) -> Result<(Repo, Change)> {
        let (repo, _) = self.authorize_repo_view(user_id, repo_id).await?;
        let mut rd = self.globals.begin_read().await?;
        let change = rd.change_get(repo_id, change_id).await?;
        let visible = rd
            .change_is_visible_to_user(repo_id, change_id, user_id)
            .await?;
        drop(rd);

        if !visible {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownChange,
            )));
        }

        Ok((repo, change))
    }

    /// pre-validate a batch of initial root files before starting a transaction
    pub(crate) fn validate_initial_files(files: &[FileCreate]) -> Result<()> {
        let mut seen = HashSet::with_capacity(files.len());
        for file in files {
            file.validate()?;
            validate_file_name(&file.name)?;
            if file.parent_id.is_some() {
                return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
            }
            if !seen.insert(file.name.as_str()) {
                return Err(Error::BadRequest(
                    "a file with that name already exists in this folder".to_string(),
                ));
            }
        }
        Ok(())
    }

    /// seed initial files into a newly created `Files` repo inside the caller's transaction
    pub(crate) async fn seed_initial_files_in_tx(
        &self,
        txn: &mut dyn Data,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        base_head_id: ChangeId,
        files: &[FileCreate],
    ) -> Result<ChangeId> {
        let mut change_files = Vec::with_capacity(files.len());
        for file in files {
            let (repo_content, change_content) = self
                .materialize_file_content_in_tx(
                    txn,
                    user_id,
                    repo_id,
                    bookmark_id,
                    DocumentKind::Plain,
                    &file.content,
                )
                .await?;

            let file_id = FileId::new();
            txn.file_create(DbRepoFile {
                id: file_id,
                bookmark_id,
                parent_id: file.parent_id,
                name: file.name.clone(),
                content: repo_content,
            })
            .await?;

            change_files.push(DbChangeFile {
                id: file_id,
                parent_id: file.parent_id,
                name: file.name.clone(),
                content: change_content,
            });
        }

        let change = txn
            .change_create(DbChangeCreate {
                id: ChangeId::new(),
                repo_id,
                parents: vec![base_head_id],
                source: ChangeSource::Auto,
                authors: vec![user_id],
                creator_id: Some(user_id),
                summary: None,
                auto_summary: None,
                description: None,
                auto_description: None,
                stat_added: 0,
                stat_removed: 0,
                entrypoint_id: None,
                files: change_files,
            })
            .await?;

        txn.bookmark_advance_head(repo_id, bookmark_id, change.id)
            .await?;

        Ok(change.id)
    }

    /// verify that `user_id` can mutate a bookmark
    ///
    /// when `require_manage_for_others` is true, modifying another user's non-default bookmark
    /// requires `ThreadManage` for channel repos or `RedexManage` for redex repos
    pub async fn authorize_bookmark_edit(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        require_manage_for_others: bool,
    ) -> Result<(Repo, Bookmark)> {
        let (repo, mut perms) = self.authorize_repo_view(user_id, repo_id).await?;
        let mut rd = self.globals.begin_read().await?;
        let bookmark = rd.bookmark_get(repo_id, bookmark_id).await?;
        drop(rd);

        if bookmark.private && bookmark.creator_id != user_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        if require_manage_for_others
            && bookmark.creator_id != user_id
            && bookmark.id != repo.default_bookmark_id
        {
            ensure_repo_manage_perm(&repo.owner, &mut perms)?;
        } else {
            ensure_repo_edit_perm(&repo.owner, &mut perms)?;
        }

        Ok((repo, bookmark))
    }

    /// get repo metadata
    pub async fn repo_get(&self, user_id: UserId, repo_id: RepoId) -> Result<Repo> {
        let (repo, _) = self.authorize_repo_view(user_id, repo_id).await?;
        Ok(repo)
    }

    /// update repo metadata (such as `default_bookmark_id`)
    pub async fn repo_patch(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        patch: RepoPatch,
    ) -> Result<Repo> {
        let (mut repo, mut perms) = self.authorize_repo_view(user_id, repo_id).await?;
        ensure_repo_manage_perm(&repo.owner, &mut perms)?;

        if let Some(new_default_id) = patch.default_bookmark_id {
            if new_default_id != repo.default_bookmark_id {
                let mut txn = self.globals.begin().await?;
                repo = txn
                    .repo_update_default_bookmark(repo_id, new_default_id)
                    .await?;
                txn.commit().await?;

                self.broadcast_repo(
                    repo_id,
                    None,
                    DispatchRepo::RepoUpdate(DispatchRepoUpdate {
                        repo: Box::new(repo.clone()),
                    }),
                );

                // Refresh cached Channel.document (default_bookmark_id / default_document_id)
                if let RepoOwner::Channel { channel_id } = repo.owner {
                    let srv = self.globals.services();
                    srv.channels.invalidate(channel_id).await;
                    if let Ok(channel) = srv.channels.get(channel_id, None).await {
                        if let Some(room_id) = channel.room_id {
                            let _ = self
                                .globals
                                .messaging()
                                .broadcast_room(
                                    room_id,
                                    MessageSync::ChannelUpdate {
                                        channel: Box::new(channel),
                                    },
                                )
                                .await;
                        }
                    }
                }
            }
        }

        Ok(repo)
    }

    /// list visible bookmarks in a repo
    pub async fn bookmark_list(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        filter: BookmarkListParams,
        pagination: PaginationQuery<BookmarkId>,
    ) -> Result<PaginationResponse<Bookmark>> {
        let _ = self.authorize_repo_view(user_id, repo_id).await?;
        let mut rd = self.globals.begin_read().await?;
        rd.bookmark_list(repo_id, user_id, filter, pagination).await
    }

    /// get a single visible bookmark
    pub async fn bookmark_get(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<Bookmark> {
        let (_, bookmark) = self
            .authorize_bookmark_read(user_id, repo_id, bookmark_id)
            .await?;
        Ok(bookmark)
    }

    /// fork an `Active` bookmark or pin a `Pinned` milestone/tag
    pub async fn bookmark_create(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        req: BookmarkCreate,
    ) -> Result<Bookmark> {
        req.validate()?;
        let (repo, _) = self.authorize_repo_edit(user_id, repo_id).await?;

        let (head_id, parent_id, entrypoint_id) = match req.source {
            BookmarkSource::Bookmark {
                bookmark_id: src_id,
            } => {
                let (_, src_bm) = self
                    .authorize_bookmark_read(user_id, repo_id, src_id)
                    .await?;

                if !src_bm.state.is_immutable() {
                    let flush_source = if req.pinned {
                        ChangeSource::Auto
                    } else {
                        ChangeSource::Fork
                    };
                    let _ = self
                        .flush_bookmark(src_id, flush_source, Some(user_id), None, None)
                        .await?;
                }

                let mut rd = self.globals.begin_read().await?;
                let fresh_src = rd.bookmark_get(repo_id, src_id).await?;
                drop(rd);

                (
                    fresh_src.head_id,
                    Some(fresh_src.id),
                    fresh_src.entrypoint_id,
                )
            }
            BookmarkSource::Change { change_id } => {
                let mut rd = self.globals.begin_read().await?;
                let change = rd.change_get(repo_id, change_id).await?;
                drop(rd);
                (change.id, None, change.entrypoint_id)
            }
        };

        let state = if req.pinned {
            BookmarkState::Pinned
        } else {
            BookmarkState::Active
        };

        let bookmark_id = BookmarkId::new();
        let mut txn = self.globals.begin().await?;

        let mut bookmark = txn
            .bookmark_create(DbBookmarkCreate {
                id: bookmark_id,
                repo_id,
                creator_id: user_id,
                name: req.name,
                auto_name: req.auto_name,
                description: req.description,
                auto_description: req.auto_description,
                head_id,
                parent_id,
                private: req.private,
                state,
                entrypoint_id: if repo.kind == RepoKind::Files {
                    entrypoint_id
                } else {
                    None
                },
                thread_id: None,
            })
            .await?;

        if state == BookmarkState::Active {
            let doc_kind = match repo.kind {
                RepoKind::Prose => DocumentKind::Prose,
                RepoKind::Files => DocumentKind::Plain,
            };

            let source_files = txn.change_files(repo_id, head_id).await?;
            if repo.kind == RepoKind::Prose && source_files.is_empty() {
                let new_doc_id = DocumentId::new();
                txn.document_create(
                    new_doc_id,
                    DocumentKind::Prose,
                    repo_id,
                    bookmark_id,
                    Some(empty_doc_snapshot(DocumentKind::Prose)),
                )
                .await?;
                txn.file_create(DbRepoFile {
                    id: FileId::new(),
                    bookmark_id,
                    parent_id: None,
                    name: "doc".to_string(),
                    content: DbRepoFileContent::Document {
                        document_id: new_doc_id,
                    },
                })
                .await?;
            } else {
                let ordered = topo_sort_change_files(source_files);
                for cf in ordered {
                    let content = match cf.content {
                        DbChangeFileContent::Document { snapshot_id, .. } => {
                            let snap = txn.document_snapshot_get(snapshot_id).await?;
                            let new_doc_id = DocumentId::new();
                            txn.document_create(
                                new_doc_id,
                                doc_kind,
                                repo_id,
                                bookmark_id,
                                Some(snap.snapshot),
                            )
                            .await?;
                            DbRepoFileContent::Document {
                                document_id: new_doc_id,
                            }
                        }
                        DbChangeFileContent::Media { media_id } => {
                            DbRepoFileContent::Media { media_id }
                        }
                        DbChangeFileContent::Directory => DbRepoFileContent::Directory,
                    };

                    txn.file_create(DbRepoFile {
                        id: cf.id,
                        bookmark_id,
                        parent_id: cf.parent_id,
                        name: cf.name,
                        content,
                    })
                    .await?;
                }
            }

            // Re-read bookmark so `root_document_id` is populated for Prose repos
            bookmark = txn.bookmark_get(repo_id, bookmark_id).await?;
        }

        txn.commit().await?;

        let private_owner = bookmark.private.then_some(bookmark.creator_id);
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkCreate(DispatchBookmarkCreate {
                bookmark: Box::new(bookmark.clone()),
            }),
        );

        Ok(bookmark)
    }

    /// update editable metadata, visibility, or entrypoint on a bookmark
    pub async fn bookmark_patch(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        patch: BookmarkPatch,
    ) -> Result<Bookmark> {
        validate_optional_str(&patch.name, 256, "name")?;
        validate_optional_str(&patch.auto_name, 256, "auto_name")?;
        validate_optional_str(&patch.description, 4096, "description")?;
        validate_optional_str(&patch.auto_description, 4096, "auto_description")?;

        let (repo, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, true)
            .await?;

        if let Some(new_private) = patch.private {
            if new_private && !bookmark.private {
                return Err(Error::BadRequest(
                    "cannot make a public bookmark private".to_string(),
                ));
            }
        }

        if let Some(ref entrypoint_opt) = patch.entrypoint_id {
            if bookmark.state.is_immutable() {
                return Err(Error::ApiError(ApiError::from_code(
                    ErrorCode::BookmarkImmutable,
                )));
            }
            if repo.kind != RepoKind::Files {
                return Err(Error::BadRequest(
                    "entrypoint_id is only supported for Files repos".to_string(),
                ));
            }
            if let Some(file_id) = entrypoint_opt {
                let mut rd = self.globals.begin_read().await?;
                rd.file_get(bookmark_id, *file_id).await?;
                drop(rd);
            }
        }

        let became_public = bookmark.private && patch.private == Some(false);

        let mut txn = self.globals.begin().await?;
        let updated = txn.bookmark_update(repo_id, bookmark_id, patch).await?;
        let doc_ids: Vec<DocumentId> = if became_public {
            txn.file_list(bookmark_id)
                .await?
                .into_iter()
                .filter_map(|f| match f.content {
                    DbRepoFileContent::Document { document_id } => Some(document_id),
                    _ => None,
                })
                .collect()
        } else {
            vec![]
        };
        txn.commit().await?;

        for doc_id in doc_ids {
            self.invalidate_document_auth(doc_id).await;
        }

        let private_owner = updated.private.then_some(updated.creator_id);
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkUpdate(DispatchBookmarkUpdate {
                bookmark: Box::new(updated.clone()),
            }),
        );

        Ok(updated)
    }

    /// delete a non-default bookmark and freeze its live documents
    pub async fn bookmark_delete(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<()> {
        let (repo, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, true)
            .await?;

        if bookmark_id == repo.default_bookmark_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::CannotDeleteDefaultBookmark,
            )));
        }

        let mut txn = self.globals.begin().await?;
        let frozen_docs = txn.bookmark_delete(repo_id, bookmark_id).await?;
        txn.commit().await?;

        for doc_id in frozen_docs {
            if let Some((_, handle)) = self.handles.remove(&doc_id) {
                let _ = handle.set_read_only(true).await;
                handle.stop();
            }
            self.invalidate_document_auth(doc_id).await;
        }

        let private_owner = bookmark.private.then_some(bookmark.creator_id);
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkDelete(DispatchBookmarkDelete {
                repo_id,
                bookmark_id,
            }),
        );

        Ok(())
    }

    /// explicitly flush live edits on an `Active` bookmark into a `Manual` immutable `Change`
    pub async fn bookmark_flush(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        req: BookmarkFlush,
    ) -> Result<Change> {
        req.validate()?;
        let (_, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, false)
            .await?;

        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        match self
            .flush_bookmark(
                bookmark_id,
                ChangeSource::Manual,
                Some(user_id),
                req.summary,
                req.description,
            )
            .await?
        {
            FlushBookmarkResult::Flushed(change) | FlushBookmarkResult::Clean(change) => Ok(change),
            FlushBookmarkResult::Missing => Err(Error::NotFound),
        }
    }

    /// execute a flush operation while holding the per-bookmark flush lock
    pub(crate) async fn run_under_flush_lock<F, Fut>(
        &self,
        bookmark_id: BookmarkId,
        op: F,
    ) -> Result<FlushBookmarkResult>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<FlushBookmarkResult>>,
    {
        let flush_lock = self.flush_lock_for(bookmark_id);
        let _guard = flush_lock.lock().await;
        op().await
    }

    /// flush dirty live CRDT documents and tree changes for a bookmark into an immutable `Change`
    ///
    /// returns the head change observed under the flush lock even when the bookmark is clean.
    pub async fn flush_bookmark(
        &self,
        bookmark_id: BookmarkId,
        source: ChangeSource,
        trigger_user_id: Option<UserId>,
        summary: Option<String>,
        description: Option<String>,
    ) -> Result<FlushBookmarkResult> {
        self.run_under_flush_lock(bookmark_id, || async move {
            let mut rd = self.globals.begin_read().await?;
            let Some(bookmark) =
                classify_bookmark_lookup(rd.bookmark_get_by_id(bookmark_id).await)?
            else {
                return Ok(FlushBookmarkResult::Missing);
            };
            if bookmark.state.is_immutable() {
                let head_change = rd.change_get(bookmark.repo_id, bookmark.head_id).await?;
                return Ok(FlushBookmarkResult::Clean(head_change));
            }

            let repo = rd.repo_get(bookmark.repo_id).await?;
            let head_change = rd.change_get(repo.id, bookmark.head_id).await?;
            let live_files = rd.file_list(bookmark_id).await?;
            let prev_files = rd.change_files(repo.id, bookmark.head_id).await?;
            drop(rd);

            let taken_dirty = self.take_dirty_for_files(&live_files).await;

            let has_tree_diff = files_structurally_differ(&live_files, &prev_files)
                || (repo.kind == RepoKind::Files
                    && head_change.entrypoint_id != bookmark.entrypoint_id);
            let explicit_metadata =
                source == ChangeSource::Manual && (summary.is_some() || description.is_some());

            if taken_dirty.is_empty() && !has_tree_diff && !explicit_metadata {
                return Ok(FlushBookmarkResult::Clean(head_change));
            }

            let doc_kind = match repo.kind {
                RepoKind::Prose => DocumentKind::Prose,
                RepoKind::Files => DocumentKind::Plain,
            };
            let prev_map: HashMap<FileId, DbChangeFile> =
                prev_files.into_iter().map(|f| (f.id, f)).collect();

            let commit_res: Result<(Change, Bookmark)> = async {
                let mut txn = self.globals.begin().await?;
                let (change_files, mut authors, stat_added, stat_removed) =
                    build_change_files_in_tx(
                        &mut *txn,
                        doc_kind,
                        &live_files,
                        &prev_map,
                        &taken_dirty,
                    )
                    .await?;

                if authors.is_empty() {
                    if let Some(uid) = trigger_user_id {
                        authors.push(uid);
                    }
                }

                let creator_id = if source == ChangeSource::Auto {
                    None
                } else {
                    trigger_user_id
                };

                let change = txn
                    .change_create(DbChangeCreate {
                        id: ChangeId::new(),
                        repo_id: repo.id,
                        parents: vec![bookmark.head_id],
                        source,
                        authors,
                        creator_id,
                        summary,
                        auto_summary: None,
                        description,
                        auto_description: None,
                        stat_added,
                        stat_removed,
                        entrypoint_id: if repo.kind == RepoKind::Files {
                            bookmark.entrypoint_id
                        } else {
                            None
                        },
                        files: change_files,
                    })
                    .await?;

                let updated_bm = txn
                    .bookmark_advance_head(repo.id, bookmark.id, change.id)
                    .await?;

                txn.commit().await?;
                Ok((change, updated_bm))
            }
            .await;

            match commit_res {
                Ok((change, updated_bm)) => {
                    let private_owner = updated_bm.private.then_some(updated_bm.creator_id);
                    self.broadcast_repo(
                        repo.id,
                        private_owner,
                        DispatchRepo::ChangeCreate(DispatchChangeCreate {
                            change: Box::new(change.clone()),
                        }),
                    );
                    self.broadcast_repo(
                        repo.id,
                        private_owner,
                        DispatchRepo::BookmarkUpdate(DispatchBookmarkUpdate {
                            bookmark: Box::new(updated_bm),
                        }),
                    );
                    Ok(FlushBookmarkResult::Flushed(change))
                }
                Err(err) => {
                    self.restore_dirty_snapshots(taken_dirty).await;
                    Err(err)
                }
            }
        })
        .await
    }

    /// list all file inodes in an `Active` `Files` bookmark
    pub async fn file_list(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<Vec<File>> {
        let (repo, _) = self
            .authorize_bookmark_read(user_id, repo_id, bookmark_id)
            .await?;

        if repo.kind != RepoKind::Files {
            return Err(Error::BadRequest(
                "file-tree routes are only enabled for Files repos".to_string(),
            ));
        }

        let mut rd = self.globals.begin_read().await?;
        let db_files = rd.file_list(bookmark_id).await?;
        drop(rd);

        let mut files = Vec::with_capacity(db_files.len());
        for f in db_files {
            files.push(self.hydrate_repo_file(f).await?);
        }
        Ok(files)
    }

    /// create a file or directory inode in an `Active` `Files` bookmark
    pub async fn file_create(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        req: FileCreate,
    ) -> Result<File> {
        req.validate()?;
        validate_file_name(&req.name)?;

        let (repo, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, false)
            .await?;

        if repo.kind != RepoKind::Files {
            return Err(Error::BadRequest(
                "file-tree routes are only enabled for Files repos".to_string(),
            ));
        }
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let flush_lock = self.flush_lock_for(bookmark_id);
        let _guard = flush_lock.lock().await;

        let mut rd = self.globals.begin_read().await?;
        let bookmark = rd.bookmark_get(repo_id, bookmark_id).await?;
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }
        let existing_files = rd.file_list(bookmark_id).await?;
        let prev_files = rd.change_files(repo_id, bookmark.head_id).await?;
        drop(rd);

        if let Some(pid) = req.parent_id {
            if !existing_files.iter().any(|f| f.id == pid) {
                return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
            }
        }

        let taken_dirty = self.take_dirty_for_files(&existing_files).await;
        let prev_map: HashMap<FileId, DbChangeFile> =
            prev_files.into_iter().map(|f| (f.id, f)).collect();

        let commit_res: Result<(DbRepoFile, Change, Bookmark)> = async {
            let mut txn = self.globals.begin().await?;
            let (mut change_files, mut authors, stat_added, stat_removed) =
                build_change_files_in_tx(
                    &mut *txn,
                    DocumentKind::Plain,
                    &existing_files,
                    &prev_map,
                    &taken_dirty,
                )
                .await?;

            let (repo_content, change_content) = self
                .materialize_file_content_in_tx(
                    &mut *txn,
                    user_id,
                    repo_id,
                    bookmark_id,
                    DocumentKind::Plain,
                    &req.content,
                )
                .await?;

            let file_id = FileId::new();
            let created = txn
                .file_create(DbRepoFile {
                    id: file_id,
                    bookmark_id,
                    parent_id: req.parent_id,
                    name: req.name.clone(),
                    content: repo_content,
                })
                .await?;

            change_files.push(DbChangeFile {
                id: file_id,
                parent_id: req.parent_id,
                name: req.name,
                content: change_content,
            });

            if !authors.contains(&user_id) {
                authors.push(user_id);
                authors.sort();
            }

            let change = txn
                .change_create(DbChangeCreate {
                    id: ChangeId::new(),
                    repo_id,
                    parents: vec![bookmark.head_id],
                    source: ChangeSource::Auto,
                    authors,
                    creator_id: Some(user_id),
                    summary: None,
                    auto_summary: None,
                    description: None,
                    auto_description: None,
                    stat_added,
                    stat_removed,
                    entrypoint_id: bookmark.entrypoint_id,
                    files: change_files,
                })
                .await?;

            let updated_bm = txn
                .bookmark_advance_head(repo_id, bookmark_id, change.id)
                .await?;

            txn.commit().await?;
            Ok((created, change, updated_bm))
        }
        .await;

        let (created, change, updated_bm) = match commit_res {
            Ok(v) => v,
            Err(err) => {
                self.restore_dirty_snapshots(taken_dirty).await;
                return Err(err);
            }
        };

        let hydrated = self.hydrate_repo_file(created).await?;
        let private_owner = updated_bm.private.then_some(updated_bm.creator_id);

        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::FileCreate(DispatchFileCreate {
                repo_id,
                file: Box::new(hydrated.clone()),
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::ChangeCreate(DispatchChangeCreate {
                change: Box::new(change),
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkUpdate(DispatchBookmarkUpdate {
                bookmark: Box::new(updated_bm),
            }),
        );

        Ok(hydrated)
    }

    /// move, rename, or replace content on a file inode in an `Active` `Files` bookmark
    pub async fn file_patch(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        file_id: FileId,
        patch: FilePatch,
    ) -> Result<File> {
        patch.validate()?;
        if let Some(ref name) = patch.name {
            validate_file_name(name)?;
        }

        let (repo, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, false)
            .await?;

        if repo.kind != RepoKind::Files {
            return Err(Error::BadRequest(
                "file-tree routes are only enabled for Files repos".to_string(),
            ));
        }
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let flush_lock = self.flush_lock_for(bookmark_id);
        let _guard = flush_lock.lock().await;

        let mut rd = self.globals.begin_read().await?;
        let bookmark = rd.bookmark_get(repo_id, bookmark_id).await?;
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }
        let existing_files = rd.file_list(bookmark_id).await?;
        let prev_files = rd.change_files(repo_id, bookmark.head_id).await?;
        drop(rd);

        let old_file = existing_files
            .iter()
            .find(|f| f.id == file_id)
            .cloned()
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)))?;

        if let Some(Some(pid)) = patch.parent_id {
            if !existing_files.iter().any(|f| f.id == pid) {
                return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
            }
        }

        let taken_dirty = self.take_dirty_for_files(&existing_files).await;
        let prev_map: HashMap<FileId, DbChangeFile> =
            prev_files.into_iter().map(|f| (f.id, f)).collect();

        let commit_res: Result<(DbRepoFile, Option<DocumentId>, Change, Bookmark)> = async {
            let mut txn = self.globals.begin().await?;

            let mut replaced_doc_id = None;
            let (new_repo_content, new_change_content) =
                if let Some(ref content_create) = patch.content {
                    if let DbRepoFileContent::Document { document_id } = old_file.content {
                        txn.document_set_read_only(document_id, true).await?;
                        replaced_doc_id = Some(document_id);
                    }
                    let (rc, cc) = self
                        .materialize_file_content_in_tx(
                            &mut *txn,
                            user_id,
                            repo_id,
                            bookmark_id,
                            DocumentKind::Plain,
                            content_create,
                        )
                        .await?;
                    (Some(rc), Some(cc))
                } else {
                    (None, None)
                };

            let updated_file = txn
                .file_update(
                    bookmark_id,
                    file_id,
                    DbFileUpdate {
                        parent_id: patch.parent_id,
                        name: patch.name,
                        content: new_repo_content,
                    },
                )
                .await?;

            // Build resulting file list for the Change snapshot
            let other_files: Vec<DbRepoFile> = existing_files
                .iter()
                .filter(|f| f.id != file_id)
                .cloned()
                .collect();

            let (mut change_files, mut authors, mut stat_added, mut stat_removed) =
                build_change_files_in_tx(
                    &mut *txn,
                    DocumentKind::Plain,
                    &other_files,
                    &prev_map,
                    &taken_dirty,
                )
                .await?;

            let patched_change_content = if let Some(cc) = new_change_content {
                cc
            } else {
                let (mut single, single_authors, single_add, single_rem) =
                    build_change_files_in_tx(
                        &mut *txn,
                        DocumentKind::Plain,
                        std::slice::from_ref(&updated_file),
                        &prev_map,
                        &taken_dirty,
                    )
                    .await?;
                for a in single_authors {
                    if !authors.contains(&a) {
                        authors.push(a);
                    }
                }
                stat_added = stat_added.saturating_add(single_add);
                stat_removed = stat_removed.saturating_add(single_rem);
                single
                    .pop()
                    .expect("single file produces single change file")
                    .content
            };

            change_files.push(DbChangeFile {
                id: updated_file.id,
                parent_id: updated_file.parent_id,
                name: updated_file.name.clone(),
                content: patched_change_content,
            });

            if !authors.contains(&user_id) {
                authors.push(user_id);
            }
            authors.sort();

            let change = txn
                .change_create(DbChangeCreate {
                    id: ChangeId::new(),
                    repo_id,
                    parents: vec![bookmark.head_id],
                    source: ChangeSource::Auto,
                    authors,
                    creator_id: Some(user_id),
                    summary: None,
                    auto_summary: None,
                    description: None,
                    auto_description: None,
                    stat_added,
                    stat_removed,
                    entrypoint_id: bookmark.entrypoint_id,
                    files: change_files,
                })
                .await?;

            let updated_bm = txn
                .bookmark_advance_head(repo_id, bookmark_id, change.id)
                .await?;

            txn.commit().await?;
            Ok((updated_file, replaced_doc_id, change, updated_bm))
        }
        .await;

        let (updated_file, replaced_doc_id, change, updated_bm) = match commit_res {
            Ok(v) => v,
            Err(err) => {
                self.restore_dirty_snapshots(taken_dirty).await;
                return Err(err);
            }
        };

        if let Some(old_doc_id) = replaced_doc_id {
            if let Some((_, handle)) = self.handles.remove(&old_doc_id) {
                let _ = handle.set_read_only(true).await;
                handle.stop();
            }
            self.invalidate_document_auth(old_doc_id).await;
        }

        let hydrated = self.hydrate_repo_file(updated_file).await?;
        let private_owner = updated_bm.private.then_some(updated_bm.creator_id);

        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::FileUpdate(DispatchFileUpdate {
                repo_id,
                file: Box::new(hydrated.clone()),
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::ChangeCreate(DispatchChangeCreate {
                change: Box::new(change),
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkUpdate(DispatchBookmarkUpdate {
                bookmark: Box::new(updated_bm),
            }),
        );

        Ok(hydrated)
    }

    /// delete a file inode and its subtree from an `Active` `Files` bookmark
    pub async fn file_delete(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        file_id: FileId,
    ) -> Result<()> {
        let (repo, bookmark) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, false)
            .await?;

        if repo.kind != RepoKind::Files {
            return Err(Error::BadRequest(
                "file-tree routes are only enabled for Files repos".to_string(),
            ));
        }
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let flush_lock = self.flush_lock_for(bookmark_id);
        let _guard = flush_lock.lock().await;

        let mut rd = self.globals.begin_read().await?;
        let bookmark = rd.bookmark_get(repo_id, bookmark_id).await?;
        if bookmark.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }
        let existing_files = rd.file_list(bookmark_id).await?;
        let prev_files = rd.change_files(repo_id, bookmark.head_id).await?;
        drop(rd);

        if !existing_files.iter().any(|f| f.id == file_id) {
            return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
        }

        let taken_dirty = self.take_dirty_for_files(&existing_files).await;
        let prev_map: HashMap<FileId, DbChangeFile> =
            prev_files.into_iter().map(|f| (f.id, f)).collect();

        let commit_res: Result<(Vec<DocumentId>, Change, Bookmark)> = async {
            let mut txn = self.globals.begin().await?;
            let frozen_docs = txn.file_delete(bookmark_id, file_id).await?;
            let remaining_files = txn.file_list(bookmark_id).await?;

            // Clear entrypoint_id if the entrypoint inode was deleted
            let mut entrypoint_id = bookmark.entrypoint_id;
            if let Some(ep) = entrypoint_id {
                if !remaining_files.iter().any(|f| f.id == ep) {
                    entrypoint_id = None;
                    txn.bookmark_update(
                        repo_id,
                        bookmark_id,
                        BookmarkPatch {
                            name: None,
                            auto_name: None,
                            description: None,
                            auto_description: None,
                            private: None,
                            entrypoint_id: Some(None),
                        },
                    )
                    .await?;
                }
            }

            let (change_files, mut authors, stat_added, stat_removed) = build_change_files_in_tx(
                &mut *txn,
                DocumentKind::Plain,
                &remaining_files,
                &prev_map,
                &taken_dirty,
            )
            .await?;

            if !authors.contains(&user_id) {
                authors.push(user_id);
                authors.sort();
            }

            let change = txn
                .change_create(DbChangeCreate {
                    id: ChangeId::new(),
                    repo_id,
                    parents: vec![bookmark.head_id],
                    source: ChangeSource::Auto,
                    authors,
                    creator_id: Some(user_id),
                    summary: None,
                    auto_summary: None,
                    description: None,
                    auto_description: None,
                    stat_added,
                    stat_removed,
                    entrypoint_id,
                    files: change_files,
                })
                .await?;

            let updated_bm = txn
                .bookmark_advance_head(repo_id, bookmark_id, change.id)
                .await?;

            txn.commit().await?;
            Ok((frozen_docs, change, updated_bm))
        }
        .await;

        let (frozen_docs, change, updated_bm) = match commit_res {
            Ok(v) => v,
            Err(err) => {
                self.restore_dirty_snapshots(taken_dirty).await;
                return Err(err);
            }
        };

        for doc_id in frozen_docs {
            if let Some((_, handle)) = self.handles.remove(&doc_id) {
                let _ = handle.set_read_only(true).await;
                handle.stop();
            }
            self.invalidate_document_auth(doc_id).await;
        }

        let private_owner = updated_bm.private.then_some(updated_bm.creator_id);
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::FileDelete(DispatchFileDelete {
                repo_id,
                bookmark_id,
                file_id,
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::ChangeCreate(DispatchChangeCreate {
                change: Box::new(change),
            }),
        );
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkUpdate(DispatchBookmarkUpdate {
                bookmark: Box::new(updated_bm),
            }),
        );

        Ok(())
    }

    /// paginate raw immutable `Change` records reachable from a bookmark
    pub async fn change_list(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        params: ChangeListParams,
        pagination: PaginationQuery<ChangeId>,
    ) -> Result<PaginationResponse<Change>> {
        let (repo, _) = self.authorize_repo_view(user_id, repo_id).await?;
        let bookmark_id = params.bookmark_id.unwrap_or(repo.default_bookmark_id);
        let (_, bookmark) = self
            .authorize_bookmark_read(user_id, repo_id, bookmark_id)
            .await?;

        let mut rd = self.globals.begin_read().await?;
        rd.change_list(
            repo_id,
            bookmark.head_id,
            params.file_id,
            &params.source,
            pagination,
        )
        .await
    }

    /// get detailed metadata and frozen file tree for an immutable `Change`
    pub async fn change_get(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        change_id: ChangeId,
    ) -> Result<ChangeDetail> {
        let (_, change) = self
            .authorize_change_read(user_id, repo_id, change_id)
            .await?;
        let mut rd = self.globals.begin_read().await?;
        let db_files = rd.change_files(repo_id, change_id).await?;
        drop(rd);

        let mut files = Vec::with_capacity(db_files.len());
        for f in db_files {
            files.push(self.hydrate_change_file(f).await?);
        }

        Ok(ChangeDetail { change, files })
    }

    /// read frozen file content at a specific immutable `Change`
    pub async fn change_file_content(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        change_id: ChangeId,
        file_id: FileId,
    ) -> Result<ChangeFileContentData> {
        let (repo, _) = self
            .authorize_change_read(user_id, repo_id, change_id)
            .await?;
        let mut rd = self.globals.begin_read().await?;
        let cf = rd.change_file_get(repo_id, change_id, file_id).await?;

        match cf.content {
            DbChangeFileContent::Document { snapshot_id, .. } => {
                let snap = rd.document_snapshot_get(snapshot_id).await?;
                drop(rd);
                let doc_kind = match repo.kind {
                    RepoKind::Prose => DocumentKind::Prose,
                    RepoKind::Files => DocumentKind::Plain,
                };
                let content = content_from_snapshot(doc_kind, &snap.snapshot)?;
                Ok(ChangeFileContentData::Document(content))
            }
            DbChangeFileContent::Media { media_id } => {
                drop(rd);
                let item = self.globals.services().media.get(media_id).await?;
                Ok(ChangeFileContentData::Media((*item.media()).clone()))
            }
            DbChangeFileContent::Directory => Ok(ChangeFileContentData::Directory),
        }
    }

    /// hydrate a `DbRepoFile` into an API `File`
    pub(super) async fn hydrate_repo_file(&self, file: DbRepoFile) -> Result<File> {
        let content = match file.content {
            DbRepoFileContent::Document { document_id } => FileContent::Document { document_id },
            DbRepoFileContent::Media { media_id } => {
                let item = self.globals.services().media.get(media_id).await?;
                FileContent::Media {
                    media: (*item.media()).clone(),
                }
            }
            DbRepoFileContent::Directory => FileContent::Directory,
        };

        Ok(File {
            id: file.id,
            bookmark_id: file.bookmark_id,
            parent_id: file.parent_id,
            name: file.name,
            content,
        })
    }

    /// hydrate a `DbChangeFile` into an API `ChangeFile`
    pub(super) async fn hydrate_change_file(&self, file: DbChangeFile) -> Result<ChangeFile> {
        let content = match file.content {
            DbChangeFileContent::Document { document_id, .. } => {
                ChangeFileContent::Document { document_id }
            }
            DbChangeFileContent::Media { media_id } => {
                let item = self.globals.services().media.get(media_id).await?;
                ChangeFileContent::Media {
                    media: (*item.media()).clone(),
                }
            }
            DbChangeFileContent::Directory => ChangeFileContent::Directory,
        };

        Ok(ChangeFile {
            id: file.id,
            parent_id: file.parent_id,
            name: file.name,
            content,
        })
    }

    async fn take_dirty_for_files(
        &self,
        files: &[DbRepoFile],
    ) -> HashMap<DocumentId, DocumentDirtySnapshot> {
        let mut taken = HashMap::new();
        for f in files {
            if let DbRepoFileContent::Document { document_id } = f.content {
                if let Some(handle) = self.handles.get(&document_id).map(|h| h.value().clone()) {
                    if let Ok(Some(dirty)) = handle.take_dirty_snapshot().await {
                        taken.insert(document_id, dirty);
                    }
                }
            }
        }
        taken
    }

    async fn restore_dirty_snapshots(&self, taken: HashMap<DocumentId, DocumentDirtySnapshot>) {
        for (doc_id, dirty) in taken {
            if let Some(handle) = self.handles.get(&doc_id).map(|h| h.value().clone()) {
                let _ = handle
                    .restore_dirty(dirty.authors, dirty.stat_added, dirty.stat_removed)
                    .await;
            }
        }
    }
}

pub(super) fn ensure_repo_edit_perm(
    owner: &RepoOwner,
    perms: &mut Permissions2<CheckPermissions>,
) -> Result<()> {
    match owner {
        RepoOwner::Channel { .. } => {
            perms.needs(Permission::DocumentEdit).check()?;
        }
        RepoOwner::Redex { .. } => {
            perms.needs(Permission::RedexEdit).check()?;
        }
    }
    Ok(())
}

fn ensure_repo_manage_perm(
    owner: &RepoOwner,
    perms: &mut Permissions2<CheckPermissions>,
) -> Result<()> {
    match owner {
        RepoOwner::Channel { .. } => {
            perms.needs(Permission::ThreadManage).check()?;
        }
        RepoOwner::Redex { .. } => {
            perms.needs(Permission::RedexManage).check()?;
        }
    }
    Ok(())
}

async fn build_change_files_in_tx(
    txn: &mut dyn Data,
    doc_kind: DocumentKind,
    live_files: &[DbRepoFile],
    prev_map: &HashMap<FileId, DbChangeFile>,
    taken_dirty: &HashMap<DocumentId, DocumentDirtySnapshot>,
) -> Result<(Vec<DbChangeFile>, Vec<UserId>, u64, u64)> {
    let mut change_files = Vec::with_capacity(live_files.len());
    let mut author_set: HashSet<UserId> = HashSet::new();
    let mut stat_added = 0u64;
    let mut stat_removed = 0u64;

    for rf in live_files {
        let content = match rf.content {
            DbRepoFileContent::Document { document_id } => {
                if let Some(dirty) = taken_dirty.get(&document_id) {
                    let snap_id = txn
                        .document_snapshot_create(document_id, dirty.snapshot.clone())
                        .await?;
                    for a in &dirty.authors {
                        author_set.insert(*a);
                    }
                    stat_added = stat_added.saturating_add(dirty.stat_added);
                    stat_removed = stat_removed.saturating_add(dirty.stat_removed);
                    DbChangeFileContent::Document {
                        document_id,
                        snapshot_id: snap_id,
                    }
                } else if let Some(DbChangeFile {
                    content:
                        DbChangeFileContent::Document {
                            document_id: prev_doc_id,
                            snapshot_id,
                        },
                    ..
                }) = prev_map.get(&rf.id)
                {
                    if *prev_doc_id == document_id {
                        DbChangeFileContent::Document {
                            document_id,
                            snapshot_id: *snapshot_id,
                        }
                    } else {
                        let snap_id = match txn.document_snapshot_latest(document_id).await? {
                            Some(s) => s.id,
                            None => {
                                txn.document_snapshot_create(
                                    document_id,
                                    empty_doc_snapshot(doc_kind),
                                )
                                .await?
                            }
                        };
                        DbChangeFileContent::Document {
                            document_id,
                            snapshot_id: snap_id,
                        }
                    }
                } else {
                    let snap_id = match txn.document_snapshot_latest(document_id).await? {
                        Some(s) => s.id,
                        None => {
                            txn.document_snapshot_create(document_id, empty_doc_snapshot(doc_kind))
                                .await?
                        }
                    };
                    DbChangeFileContent::Document {
                        document_id,
                        snapshot_id: snap_id,
                    }
                }
            }
            DbRepoFileContent::Media { media_id } => DbChangeFileContent::Media { media_id },
            DbRepoFileContent::Directory => DbChangeFileContent::Directory,
        };

        change_files.push(DbChangeFile {
            id: rf.id,
            parent_id: rf.parent_id,
            name: rf.name.clone(),
            content,
        });
    }

    let mut authors: Vec<UserId> = author_set.into_iter().collect();
    authors.sort();

    Ok((change_files, authors, stat_added, stat_removed))
}

fn files_structurally_differ(live: &[DbRepoFile], prev: &[DbChangeFile]) -> bool {
    if live.len() != prev.len() {
        return true;
    }

    let prev_map: HashMap<FileId, &DbChangeFile> = prev.iter().map(|f| (f.id, f)).collect();
    for rf in live {
        let Some(cf) = prev_map.get(&rf.id) else {
            return true;
        };
        if rf.parent_id != cf.parent_id || rf.name != cf.name {
            return true;
        }
        let same_content = match (&rf.content, &cf.content) {
            (
                DbRepoFileContent::Document { document_id: a },
                DbChangeFileContent::Document { document_id: b, .. },
            ) => a == b,
            (
                DbRepoFileContent::Media { media_id: a },
                DbChangeFileContent::Media { media_id: b },
            ) => a == b,
            (DbRepoFileContent::Directory, DbChangeFileContent::Directory) => true,
            _ => false,
        };
        if !same_content {
            return true;
        }
    }

    false
}

fn topo_sort_change_files(files: Vec<DbChangeFile>) -> Vec<DbChangeFile> {
    let mut map: HashMap<FileId, DbChangeFile> = files.into_iter().map(|f| (f.id, f)).collect();
    let mut out = Vec::with_capacity(map.len());
    let mut placed: HashSet<FileId> = HashSet::new();

    while !map.is_empty() {
        let mut ready: Vec<FileId> = map
            .values()
            .filter(|f| f.parent_id.is_none_or(|pid| placed.contains(&pid)))
            .map(|f| f.id)
            .collect();

        if ready.is_empty() {
            // Fallback for malformed data: emit remaining deterministically
            let mut rest: Vec<FileId> = map.keys().copied().collect();
            rest.sort();
            for id in rest {
                if let Some(f) = map.remove(&id) {
                    out.push(f);
                }
            }
            break;
        }

        ready.sort();
        for id in ready {
            if let Some(f) = map.remove(&id) {
                placed.insert(id);
                out.push(f);
            }
        }
    }

    out
}

fn validate_optional_str(val: &Option<Option<String>>, max_len: usize, field: &str) -> Result<()> {
    if let Some(Some(s)) = val {
        if s.len() > max_len {
            return Err(Error::ApiError(ApiError::with_message(
                ErrorCode::InvalidData,
                format!("{field} exceeds maximum length of {max_len}"),
            )));
        }
    }
    Ok(())
}

/// map a bookmark lookup result into `Ok(None)` only for absence errors
pub(super) fn classify_bookmark_lookup<T>(res: Result<T>) -> Result<Option<T>> {
    match res {
        Ok(value) => Ok(Some(value)),
        Err(Error::NotFound) => Ok(None),
        Err(Error::ApiError(api)) if api.code == ErrorCode::UnknownBookmark => Ok(None),
        Err(err) => Err(err),
    }
}
