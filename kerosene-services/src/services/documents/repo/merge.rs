use std::collections::{HashMap, HashSet};

use common::v1::types::document::{DocumentContent, DocumentKind};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::repo::{
    Bookmark, BookmarkMerge, BookmarkState, BookmarkSync, Change, ChangeSource, FileContentCreate,
    MergeConflict, MergeFileResolution, MergeFileState, MergeSide, RepoKind,
};
use common::v1::types::{BookmarkId, ChangeId, DocumentId, FileId, MediaId, RepoId, UserId};
use common::v2::types::sync::dispatch::repo::{
    BookmarkUpdate, ChangeCreate, DispatchRepo, FileCreate as DispatchFileCreate,
    FileDelete as DispatchFileDelete, FileUpdate as DispatchFileUpdate,
};
use lamprey_backend_data_postgres::{
    DbChangeCreate, DbChangeFile, DbChangeFileContent, DbFileUpdate, DbRepoFile, DbRepoFileContent,
};
use uuid::Uuid;

use crate::prelude::*;
use crate::services::documents::ServiceDocuments;
use crate::services::documents::util::{
    MAX_PLAIN_DOCUMENT_BYTES, content_from_snapshot, empty_doc_snapshot, plain_doc_snapshot,
    validate_file_name,
};

/// planned per-inode merge outcome produced by `plan_three_way_merge`
#[derive(Debug, Clone)]
pub struct MergePlan {
    /// surviving inodes in topological order (parents before children)
    pub files: Vec<PlannedFile>,
    /// inodes removed from the target bookmark
    pub deleted_ids: Vec<FileId>,
}

#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub id: FileId,
    pub parent_id: Option<FileId>,
    pub name: String,
    pub content: PlannedContent,
}

#[derive(Debug, Clone)]
pub enum PlannedContent {
    /// keep target's existing content untouched
    KeepTarget(DbChangeFileContent),
    /// copy content from source onto a new target file
    CopyFromSource(DbChangeFileContent),
    /// overwrite target's existing file with source's content
    TakeSource {
        source: DbChangeFileContent,
        target: DbChangeFileContent,
    },
    /// merge two live CRDT documents cleanly via Yjs
    YjsMerge {
        source_doc_id: DocumentId,
        source_snapshot_id: Uuid,
        target_doc_id: DocumentId,
        target_snapshot_id: Uuid,
    },
    /// apply explicit user-provided resolution content
    Explicit(FileContentCreate),
}

#[derive(Debug)]
pub enum MergePlanError {
    Conflicts(Vec<MergeConflict>),
    Cycle,
}

impl ServiceDocuments {
    /// pull changes from a source bookmark (defaulting to `parent_id`) into `bookmark_id`
    pub async fn sync_bookmark(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        req: BookmarkSync,
    ) -> Result<Change> {
        let (repo, target_bm) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, true)
            .await?;

        if target_bm.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let source_bm_id = req
            .from_bookmark_id
            .or(target_bm.parent_id)
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::BookmarkHasNoParent)))?;

        if source_bm_id == bookmark_id {
            let mut rd = self.globals.begin_read().await?;
            return rd.change_get(repo_id, target_bm.head_id).await;
        }

        let (_, source_bm) = self
            .authorize_bookmark_read(user_id, repo_id, source_bm_id)
            .await?;

        // Flush live edits on both bookmarks before computing 3-way merge
        if !source_bm.state.is_immutable() {
            let _ = self
                .flush_bookmark(source_bm_id, ChangeSource::Auto, Some(user_id), None, None)
                .await?;
        }
        let _ = self
            .flush_bookmark(bookmark_id, ChangeSource::Auto, Some(user_id), None, None)
            .await?;

        // Re-read fresh heads after flushing
        let mut rd = self.globals.begin_read().await?;
        let source_bm = rd.bookmark_get(repo_id, source_bm_id).await?;
        let target_bm = rd.bookmark_get(repo_id, bookmark_id).await?;
        if source_bm.head_id == target_bm.head_id {
            return rd.change_get(repo_id, target_bm.head_id).await;
        }
        drop(rd);

        let (_updated, change) = self
            .execute_three_way_merge(
                user_id,
                &repo,
                &source_bm,
                &target_bm,
                ChangeSource::Sync,
                None,
                None,
                &req.resolutions,
            )
            .await?;

        Ok(change)
    }

    /// merge `bookmark_id` into a target bookmark (defaulting to `parent_id`) and mark it `Merged`
    pub async fn merge_bookmark(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        req: BookmarkMerge,
    ) -> Result<Bookmark> {
        let (repo, source_bm) = self
            .authorize_bookmark_edit(user_id, repo_id, bookmark_id, true)
            .await?;

        if bookmark_id == repo.default_bookmark_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::CannotMergeDefaultBookmark,
            )));
        }

        if source_bm.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let target_bm_id = req
            .target_bookmark_id
            .or(source_bm.parent_id)
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::BookmarkHasNoParent)))?;

        if target_bm_id == bookmark_id {
            return Err(Error::BadRequest(
                "cannot merge a bookmark into itself".to_string(),
            ));
        }

        // Caller must have permission to write to the target bookmark as well
        let (_, target_bm) = self
            .authorize_bookmark_edit(user_id, repo_id, target_bm_id, false)
            .await?;

        if target_bm.state.is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        // Flush live edits on both sides first
        let _ = self
            .flush_bookmark(bookmark_id, ChangeSource::Auto, Some(user_id), None, None)
            .await?;
        let _ = self
            .flush_bookmark(target_bm_id, ChangeSource::Auto, Some(user_id), None, None)
            .await?;

        let mut rd = self.globals.begin_read().await?;
        let source_bm = rd.bookmark_get(repo_id, bookmark_id).await?;
        let target_bm = rd.bookmark_get(repo_id, target_bm_id).await?;
        drop(rd);

        let _updated_target = self
            .execute_three_way_merge(
                user_id,
                &repo,
                &source_bm,
                &target_bm,
                ChangeSource::Merge,
                req.summary,
                req.description,
                &req.resolutions,
            )
            .await?;

        // Freeze the merged source bookmark and all of its live documents
        let mut txn = self.globals.begin().await?;
        let merged_source = txn
            .bookmark_set_state(repo_id, bookmark_id, BookmarkState::Merged)
            .await?;
        let frozen_docs = txn
            .document_set_read_only_by_bookmark(bookmark_id, true)
            .await?;
        txn.commit().await?;

        for doc_id in frozen_docs {
            if let Some(handle) = self.handles.get(&doc_id).map(|h| h.value().clone()) {
                let _ = handle.set_read_only(true).await;
            }
            self.invalidate_document_auth(doc_id).await;
        }

        let private_owner = merged_source.private.then_some(merged_source.creator_id);
        self.broadcast_repo(
            repo_id,
            private_owner,
            DispatchRepo::BookmarkUpdate(BookmarkUpdate {
                bookmark: Box::new(merged_source.clone()),
            }),
        );

        Ok(merged_source)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_three_way_merge(
        &self,
        user_id: UserId,
        repo: &common::v1::types::repo::Repo,
        source_bm: &Bookmark,
        target_bm: &Bookmark,
        change_source: ChangeSource,
        summary: Option<String>,
        description: Option<String>,
        resolutions: &[MergeFileResolution],
    ) -> Result<(Bookmark, Change)> {
        let flush_lock = self.flush_lock_for(target_bm.id);
        let _guard = flush_lock.lock().await;

        let mut rd = self.globals.begin_read().await?;
        let base_change_id = rd
            .change_lca(repo.id, source_bm.head_id, target_bm.head_id)
            .await?;
        let base_files = match base_change_id {
            Some(id) => rd.change_files(repo.id, id).await?,
            None => vec![],
        };
        let source_files = rd.change_files(repo.id, source_bm.head_id).await?;
        let target_files = rd.change_files(repo.id, target_bm.head_id).await?;
        let current_target_repo_files = rd.file_list(target_bm.id).await?;
        drop(rd);

        if repo.kind == RepoKind::Files {
            for res in resolutions {
                if let Some(state) = &res.state {
                    validate_file_name(&state.name)?;
                }
            }
        }

        let plan = plan_three_way_merge(&base_files, &source_files, &target_files, resolutions)
            .map_err(|err| match err {
                MergePlanError::Conflicts(conflicts) => Error::ApiError(ApiError {
                    conflicts,
                    ..ApiError::from_code(ErrorCode::MergeConflict)
                }),
                MergePlanError::Cycle => Error::ApiError(ApiError::from_code(ErrorCode::FileCycle)),
            })?;

        let existing_target_map: HashMap<FileId, DbRepoFile> = current_target_repo_files
            .into_iter()
            .map(|f| (f.id, f))
            .collect();

        let doc_kind = match repo.kind {
            RepoKind::Prose => DocumentKind::Prose,
            RepoKind::Files => DocumentKind::Plain,
        };

        // Reject explicit resolutions that would blank an existing non-empty Document inode
        let mut needed_snaps: HashSet<Uuid> = HashSet::new();
        for pf in &plan.files {
            if let PlannedContent::Explicit(create_content) = &pf.content {
                if resolution_is_blank(create_content) {
                    for side in [&target_files, &source_files] {
                        if let Some(DbChangeFile {
                            content: DbChangeFileContent::Document { snapshot_id, .. },
                            ..
                        }) = side.iter().find(|f| f.id == pf.id)
                        {
                            needed_snaps.insert(*snapshot_id);
                        }
                    }
                }
            }
        }
        let mut snapshot_non_empty: HashMap<Uuid, bool> = HashMap::new();
        if !needed_snaps.is_empty() {
            let mut rd = self.globals.begin_read().await?;
            for snap_id in needed_snaps {
                let snap = rd.document_snapshot_get(snap_id).await?;
                snapshot_non_empty
                    .insert(snap_id, snapshot_is_non_empty(doc_kind, &snap.snapshot)?);
            }
            drop(rd);
        }
        validate_merge_plan_resolutions(&plan, &source_files, &target_files, |snap_id| {
            Ok(snapshot_non_empty.get(&snap_id).copied().unwrap_or(false))
        })?;

        // Resolve content for every planned file (including Yjs merges & explicit media/text resolutions)
        let mut txn = self.globals.begin().await?;
        let mut new_repo_files: Vec<DbRepoFile> = Vec::with_capacity(plan.files.len());
        let mut new_change_files: Vec<DbChangeFile> = Vec::with_capacity(plan.files.len());
        let mut created_ids: HashSet<FileId> = HashSet::new();
        let mut updated_ids: HashSet<FileId> = HashSet::new();
        let mut merged_doc_broadcasts: Vec<(DocumentId, Vec<u8>)> = Vec::new();

        for pf in &plan.files {
            let existing = existing_target_map.get(&pf.id);
            let (repo_content, change_content) = match &pf.content {
                PlannedContent::KeepTarget(cf) => match cf {
                    DbChangeFileContent::Document {
                        document_id,
                        snapshot_id,
                    } => (
                        DbRepoFileContent::Document {
                            document_id: *document_id,
                        },
                        DbChangeFileContent::Document {
                            document_id: *document_id,
                            snapshot_id: *snapshot_id,
                        },
                    ),
                    DbChangeFileContent::Media { media_id } => (
                        DbRepoFileContent::Media {
                            media_id: *media_id,
                        },
                        DbChangeFileContent::Media {
                            media_id: *media_id,
                        },
                    ),
                    DbChangeFileContent::Directory => {
                        (DbRepoFileContent::Directory, DbChangeFileContent::Directory)
                    }
                },
                PlannedContent::CopyFromSource(cf) => match cf {
                    DbChangeFileContent::Document { snapshot_id, .. } => {
                        let snap = txn.document_snapshot_get(*snapshot_id).await?;
                        let new_doc_id = DocumentId::new();
                        txn.document_create(new_doc_id, doc_kind, repo.id, target_bm.id, None)
                            .await?;
                        let new_snap_id = txn
                            .document_snapshot_create(new_doc_id, snap.snapshot)
                            .await?;
                        (
                            DbRepoFileContent::Document {
                                document_id: new_doc_id,
                            },
                            DbChangeFileContent::Document {
                                document_id: new_doc_id,
                                snapshot_id: new_snap_id,
                            },
                        )
                    }
                    DbChangeFileContent::Media { media_id } => (
                        DbRepoFileContent::Media {
                            media_id: *media_id,
                        },
                        DbChangeFileContent::Media {
                            media_id: *media_id,
                        },
                    ),
                    DbChangeFileContent::Directory => {
                        (DbRepoFileContent::Directory, DbChangeFileContent::Directory)
                    }
                },
                PlannedContent::TakeSource { source, target } => match (source, target) {
                    (
                        DbChangeFileContent::Document {
                            snapshot_id: s_snap_id,
                            ..
                        },
                        DbChangeFileContent::Document {
                            document_id: t_doc_id,
                            ..
                        },
                    ) => {
                        let s_snap = txn.document_snapshot_get(*s_snap_id).await?;
                        let merged_snap = self
                            .compute_merged_snapshot(
                                &mut *txn,
                                *t_doc_id,
                                doc_kind,
                                &s_snap.snapshot,
                            )
                            .await?;
                        let new_snap_id =
                            txn.document_snapshot_create(*t_doc_id, merged_snap).await?;
                        merged_doc_broadcasts.push((*t_doc_id, s_snap.snapshot));
                        (
                            DbRepoFileContent::Document {
                                document_id: *t_doc_id,
                            },
                            DbChangeFileContent::Document {
                                document_id: *t_doc_id,
                                snapshot_id: new_snap_id,
                            },
                        )
                    }
                    (
                        DbChangeFileContent::Document {
                            snapshot_id: s_snap_id,
                            ..
                        },
                        _,
                    ) => {
                        let s_snap = txn.document_snapshot_get(*s_snap_id).await?;
                        let new_doc_id = DocumentId::new();
                        txn.document_create(new_doc_id, doc_kind, repo.id, target_bm.id, None)
                            .await?;
                        let new_snap_id = txn
                            .document_snapshot_create(new_doc_id, s_snap.snapshot)
                            .await?;
                        (
                            DbRepoFileContent::Document {
                                document_id: new_doc_id,
                            },
                            DbChangeFileContent::Document {
                                document_id: new_doc_id,
                                snapshot_id: new_snap_id,
                            },
                        )
                    }
                    (DbChangeFileContent::Media { media_id }, _) => (
                        DbRepoFileContent::Media {
                            media_id: *media_id,
                        },
                        DbChangeFileContent::Media {
                            media_id: *media_id,
                        },
                    ),
                    (DbChangeFileContent::Directory, _) => {
                        (DbRepoFileContent::Directory, DbChangeFileContent::Directory)
                    }
                },
                PlannedContent::YjsMerge {
                    source_snapshot_id,
                    target_doc_id,
                    ..
                } => {
                    let s_snap = txn.document_snapshot_get(*source_snapshot_id).await?;
                    let merged_snap = self
                        .compute_merged_snapshot(
                            &mut *txn,
                            *target_doc_id,
                            doc_kind,
                            &s_snap.snapshot,
                        )
                        .await?;
                    let new_snap_id = txn
                        .document_snapshot_create(*target_doc_id, merged_snap)
                        .await?;
                    merged_doc_broadcasts.push((*target_doc_id, s_snap.snapshot));
                    (
                        DbRepoFileContent::Document {
                            document_id: *target_doc_id,
                        },
                        DbChangeFileContent::Document {
                            document_id: *target_doc_id,
                            snapshot_id: new_snap_id,
                        },
                    )
                }
                PlannedContent::Explicit(create_content) => {
                    self.materialize_file_content_in_tx(
                        &mut *txn,
                        user_id,
                        repo.id,
                        target_bm.id,
                        doc_kind,
                        create_content,
                    )
                    .await?
                }
            };

            if existing.is_none() {
                created_ids.insert(pf.id);
            } else {
                updated_ids.insert(pf.id);
            }

            new_repo_files.push(DbRepoFile {
                id: pf.id,
                bookmark_id: target_bm.id,
                parent_id: pf.parent_id,
                name: pf.name.clone(),
                content: repo_content,
            });
            new_change_files.push(DbChangeFile {
                id: pf.id,
                parent_id: pf.parent_id,
                name: pf.name.clone(),
                content: change_content,
            });
        }

        // Apply target repo_file mutations atomically (delete -> park existing -> create -> finalize moves)
        let mut frozen_docs = Vec::new();
        for del_id in &plan.deleted_ids {
            if existing_target_map.contains_key(del_id) {
                if let Ok(docs) = txn.file_delete(target_bm.id, *del_id).await {
                    frozen_docs.extend(docs);
                }
            }
        }

        // Park surviving existing files at temporary root names to avoid swap/move collisions
        for rf in &new_repo_files {
            if existing_target_map.contains_key(&rf.id) {
                let tmp_name = format!(".__merge_tmp_{}", rf.id);
                txn.file_update(
                    target_bm.id,
                    rf.id,
                    DbFileUpdate {
                        parent_id: Some(None),
                        name: Some(tmp_name),
                        content: None,
                    },
                )
                .await?;
            }
        }

        // Insert new files and move/update existing files in topological order (parents before children)
        for rf in &new_repo_files {
            if existing_target_map.contains_key(&rf.id) {
                txn.file_update(
                    target_bm.id,
                    rf.id,
                    DbFileUpdate {
                        parent_id: Some(rf.parent_id),
                        name: Some(rf.name.clone()),
                        content: Some(rf.content.clone()),
                    },
                )
                .await?;
            } else {
                txn.file_create(rf.clone()).await?;
            }
        }

        let surviving_ids: HashSet<FileId> = new_repo_files.iter().map(|f| f.id).collect();
        let entrypoint_id = target_bm
            .entrypoint_id
            .filter(|id| surviving_ids.contains(id))
            .or_else(|| {
                source_bm
                    .entrypoint_id
                    .filter(|id| surviving_ids.contains(id))
            });

        let change = txn
            .change_create(DbChangeCreate {
                id: ChangeId::new(),
                repo_id: repo.id,
                parents: vec![target_bm.head_id, source_bm.head_id],
                source: change_source,
                authors: vec![user_id],
                creator_id: Some(user_id),
                summary,
                auto_summary: None,
                description,
                auto_description: None,
                stat_added: 0,
                stat_removed: 0,
                entrypoint_id,
                files: new_change_files,
            })
            .await?;

        let updated_target = txn
            .bookmark_advance_head(repo.id, target_bm.id, change.id)
            .await?;

        txn.commit().await?;

        // Apply merged updates to any currently loaded target DocumentActors after DB commit
        for (doc_id, update_bytes) in merged_doc_broadcasts {
            if let Some(handle) = self.handles.get(&doc_id).map(|h| h.value().clone()) {
                if let Err(err) = handle.apply_merged_update(user_id, update_bytes).await {
                    tracing::warn!(
                        document_id = %doc_id,
                        error = %err,
                        "failed to push merged update to live document actor; unloading"
                    );
                    if let Some((_, h)) = self.handles.remove(&doc_id) {
                        h.stop();
                    }
                }
            }
        }

        // Freeze unloaded/loaded actors for deleted documents
        for doc_id in frozen_docs {
            if let Some((_, handle)) = self.handles.remove(&doc_id) {
                let _ = handle.set_read_only(true).await;
                handle.stop();
            }
            self.invalidate_document_auth(doc_id).await;
        }

        // Broadcast repo dispatches
        let private_owner = updated_target.private.then_some(updated_target.creator_id);

        if repo.kind == RepoKind::Files {
            for del_id in &plan.deleted_ids {
                if existing_target_map.contains_key(del_id) {
                    self.broadcast_repo(
                        repo.id,
                        private_owner,
                        DispatchRepo::FileDelete(DispatchFileDelete {
                            repo_id: repo.id,
                            bookmark_id: target_bm.id,
                            file_id: *del_id,
                        }),
                    );
                }
            }
            for rf in &new_repo_files {
                let is_created = created_ids.contains(&rf.id);
                let is_changed = is_created
                    || existing_target_map.get(&rf.id).is_some_and(|old| {
                        old.parent_id != rf.parent_id
                            || old.name != rf.name
                            || old.content != rf.content
                    });
                if is_changed {
                    if let Ok(hydrated) = self.hydrate_repo_file(rf.clone()).await {
                        if is_created {
                            self.broadcast_repo(
                                repo.id,
                                private_owner,
                                DispatchRepo::FileCreate(DispatchFileCreate {
                                    repo_id: repo.id,
                                    file: Box::new(hydrated),
                                }),
                            );
                        } else if updated_ids.contains(&rf.id) {
                            self.broadcast_repo(
                                repo.id,
                                private_owner,
                                DispatchRepo::FileUpdate(DispatchFileUpdate {
                                    repo_id: repo.id,
                                    file: Box::new(hydrated),
                                }),
                            );
                        }
                    }
                }
            }
        }

        self.broadcast_repo(
            repo.id,
            private_owner,
            DispatchRepo::ChangeCreate(ChangeCreate {
                change: Box::new(change.clone()),
            }),
        );
        self.broadcast_repo(
            repo.id,
            private_owner,
            DispatchRepo::BookmarkUpdate(BookmarkUpdate {
                bookmark: Box::new(updated_target.clone()),
            }),
        );

        Ok((updated_target, change))
    }

    /// helper to turn a `FileContentCreate` into `(DbRepoFileContent, DbChangeFileContent)` inside a tx
    pub(super) async fn materialize_file_content_in_tx(
        &self,
        txn: &mut dyn lamprey_backend_data_postgres::Data,
        user_id: UserId,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        doc_kind: DocumentKind,
        create: &FileContentCreate,
    ) -> Result<(DbRepoFileContent, DbChangeFileContent)> {
        match create {
            FileContentCreate::Empty => {
                let doc_id = DocumentId::new();
                let snap_bytes = empty_doc_snapshot(doc_kind);
                txn.document_create(doc_id, doc_kind, repo_id, bookmark_id, None)
                    .await?;
                let snap_id = txn.document_snapshot_create(doc_id, snap_bytes).await?;
                Ok((
                    DbRepoFileContent::Document {
                        document_id: doc_id,
                    },
                    DbChangeFileContent::Document {
                        document_id: doc_id,
                        snapshot_id: snap_id,
                    },
                ))
            }
            FileContentCreate::Text { content } => {
                if content.len() > MAX_PLAIN_DOCUMENT_BYTES {
                    return Err(Error::ApiError(ApiError::from_code(
                        ErrorCode::FileTooLarge,
                    )));
                }
                let doc_id = DocumentId::new();
                let snap_bytes = plain_doc_snapshot(content);
                txn.document_create(doc_id, DocumentKind::Plain, repo_id, bookmark_id, None)
                    .await?;
                let snap_id = txn.document_snapshot_create(doc_id, snap_bytes).await?;
                Ok((
                    DbRepoFileContent::Document {
                        document_id: doc_id,
                    },
                    DbChangeFileContent::Document {
                        document_id: doc_id,
                        snapshot_id: snap_id,
                    },
                ))
            }
            FileContentCreate::Media { media_reference } => {
                let media_id: MediaId = match media_reference {
                    common::v2::types::media::MediaReference::Media { media_id } => *media_id,
                    _ => {
                        return Err(Error::ApiError(ApiError::with_message(
                            ErrorCode::InvalidData,
                            "only uploaded media references are supported".to_string(),
                        )));
                    }
                };
                let srv = self.globals.services();
                let media_item = srv.media.get(media_id).await?;
                let media = media_item.media();

                let imported_text = if media.size <= MAX_PLAIN_DOCUMENT_BYTES as u64 {
                    // Verify caller owns the upload (or media is already linked to this repo) before importing
                    let can_use = media.user_id == Some(user_id)
                        || txn.media_link_select(media_id).await?.iter().any(|l| {
                            l.link_type == lamprey_backend_data_postgres::MediaLinkType::Repo
                                && l.target_id == *repo_id
                        });
                    if !can_use {
                        return Err(Error::ApiError(ApiError::with_message(
                            ErrorCode::InvalidData,
                            "you are not the media uploader".to_string(),
                        )));
                    }
                    let bytes = media_item.download_bytes().await?;
                    crate::services::documents::util::classify_plain_text(&bytes).map(str::to_owned)
                } else {
                    None
                };

                if let Some(text) = imported_text {
                    let doc_id = DocumentId::new();
                    let snap_bytes = plain_doc_snapshot(&text);
                    txn.document_create(doc_id, DocumentKind::Plain, repo_id, bookmark_id, None)
                        .await?;
                    let snap_id = txn.document_snapshot_create(doc_id, snap_bytes).await?;
                    Ok((
                        DbRepoFileContent::Document {
                            document_id: doc_id,
                        },
                        DbChangeFileContent::Document {
                            document_id: doc_id,
                            snapshot_id: snap_id,
                        },
                    ))
                } else {
                    let mut linker = crate::services::media::MediaLinker::new(user_id);
                    linker
                        .create(common::v2::types::media::MediaLinkType::Repo { repo_id })
                        .media(&media);
                    linker
                        .write(txn)
                        .await
                        .map_err(|e| Error::from(kerosene_core::error::ServerError::from(e)))?;
                    Ok((
                        DbRepoFileContent::Media { media_id },
                        DbChangeFileContent::Media { media_id },
                    ))
                }
            }
            FileContentCreate::Directory => {
                Ok((DbRepoFileContent::Directory, DbChangeFileContent::Directory))
            }
        }
    }
}

/// pure 3-way inode tree merger with deterministic conflict detection and topological ordering
pub fn plan_three_way_merge(
    base: &[DbChangeFile],
    source: &[DbChangeFile],
    target: &[DbChangeFile],
    resolutions: &[MergeFileResolution],
) -> std::result::Result<MergePlan, MergePlanError> {
    let base_map: HashMap<FileId, &DbChangeFile> = base.iter().map(|f| (f.id, f)).collect();
    let source_map: HashMap<FileId, &DbChangeFile> = source.iter().map(|f| (f.id, f)).collect();
    let target_map: HashMap<FileId, &DbChangeFile> = target.iter().map(|f| (f.id, f)).collect();
    let res_map: HashMap<FileId, &Option<MergeFileState>> =
        resolutions.iter().map(|r| (r.file_id, &r.state)).collect();

    let mut all_ids: Vec<FileId> = base_map
        .keys()
        .chain(source_map.keys())
        .chain(target_map.keys())
        .chain(res_map.keys())
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    all_ids.sort();

    let mut surviving: HashMap<FileId, PlannedFile> = HashMap::new();
    let mut deleted_ids: Vec<FileId> = Vec::new();
    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let mut conflict_ids: HashSet<FileId> = HashSet::new();

    for file_id in all_ids {
        if let Some(res_state) = res_map.get(&file_id) {
            match res_state {
                None => {
                    deleted_ids.push(file_id);
                }
                Some(state) => {
                    surviving.insert(
                        file_id,
                        PlannedFile {
                            id: file_id,
                            parent_id: state.parent_id,
                            name: state.name.clone(),
                            content: PlannedContent::Explicit(state.content.clone()),
                        },
                    );
                }
            }
            continue;
        }

        let b = base_map.get(&file_id).copied();
        let s = source_map.get(&file_id).copied();
        let t = target_map.get(&file_id).copied();

        match (b, s, t) {
            (None, None, None) => {}
            (Some(_), None, None) => {
                deleted_ids.push(file_id);
            }
            (None, Some(s), None) => {
                surviving.insert(
                    file_id,
                    PlannedFile {
                        id: file_id,
                        parent_id: s.parent_id,
                        name: s.name.clone(),
                        content: PlannedContent::CopyFromSource(s.content.clone()),
                    },
                );
            }
            (None, None, Some(t)) => {
                surviving.insert(
                    file_id,
                    PlannedFile {
                        id: file_id,
                        parent_id: t.parent_id,
                        name: t.name.clone(),
                        content: PlannedContent::KeepTarget(t.content.clone()),
                    },
                );
            }
            (Some(b), None, Some(t)) => {
                if change_file_eq(b, t) {
                    deleted_ids.push(file_id);
                } else {
                    conflict_ids.insert(file_id);
                    conflicts.push(MergeConflict::ModifyDelete {
                        file_id,
                        name: t.name.clone(),
                        deleted_in: MergeSide::Source,
                    });
                }
            }
            (Some(b), Some(s), None) => {
                if change_file_eq(b, s) {
                    deleted_ids.push(file_id);
                } else {
                    conflict_ids.insert(file_id);
                    conflicts.push(MergeConflict::ModifyDelete {
                        file_id,
                        name: s.name.clone(),
                        deleted_in: MergeSide::Target,
                    });
                }
            }
            (b, Some(s), Some(t)) => {
                let s_loc = (s.parent_id, s.name.as_str());
                let t_loc = (t.parent_id, t.name.as_str());
                let b_loc = b.map(|b| (b.parent_id, b.name.as_str()));

                let resolved_loc = if s_loc == t_loc {
                    Some((t.parent_id, t.name.clone()))
                } else if b_loc == Some(s_loc) {
                    Some((t.parent_id, t.name.clone()))
                } else if b_loc == Some(t_loc) {
                    Some((s.parent_id, s.name.clone()))
                } else {
                    conflict_ids.insert(file_id);
                    conflicts.push(MergeConflict::MoveConflict {
                        file_id,
                        source_parent_id: s.parent_id,
                        source_name: s.name.clone(),
                        target_parent_id: t.parent_id,
                        target_name: t.name.clone(),
                    });
                    None
                };

                let content_name = resolved_loc
                    .as_ref()
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| t.name.clone());

                let resolved_content = if change_content_eq(&s.content, &t.content) {
                    Some(PlannedContent::KeepTarget(t.content.clone()))
                } else if b.is_some_and(|b| change_content_eq(&s.content, &b.content)) {
                    Some(PlannedContent::KeepTarget(t.content.clone()))
                } else if b.is_some_and(|b| change_content_eq(&t.content, &b.content)) {
                    Some(PlannedContent::TakeSource {
                        source: s.content.clone(),
                        target: t.content.clone(),
                    })
                } else {
                    match (&s.content, &t.content) {
                        (
                            DbChangeFileContent::Document {
                                document_id: source_doc_id,
                                snapshot_id: source_snapshot_id,
                            },
                            DbChangeFileContent::Document {
                                document_id: target_doc_id,
                                snapshot_id: target_snapshot_id,
                            },
                        ) => Some(PlannedContent::YjsMerge {
                            source_doc_id: *source_doc_id,
                            source_snapshot_id: *source_snapshot_id,
                            target_doc_id: *target_doc_id,
                            target_snapshot_id: *target_snapshot_id,
                        }),
                        _ => {
                            conflict_ids.insert(file_id);
                            conflicts.push(MergeConflict::ContentConflict {
                                file_id,
                                name: content_name,
                            });
                            None
                        }
                    }
                };

                if let (Some((parent_id, name)), Some(content)) = (resolved_loc, resolved_content) {
                    surviving.insert(
                        file_id,
                        PlannedFile {
                            id: file_id,
                            parent_id,
                            name,
                            content,
                        },
                    );
                }
            }
        }
    }

    // Check for surviving children placed under a deleted parent
    let mut dangling_parents: Vec<FileId> = surviving
        .values()
        .filter_map(|f| f.parent_id)
        .filter(|pid| !surviving.contains_key(pid) && !conflict_ids.contains(pid))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    dangling_parents.sort();

    for pid in dangling_parents {
        let deleted_in = if !source_map.contains_key(&pid) {
            MergeSide::Source
        } else {
            MergeSide::Target
        };
        let name = base_map
            .get(&pid)
            .or_else(|| target_map.get(&pid))
            .or_else(|| source_map.get(&pid))
            .map(|f| f.name.clone())
            .unwrap_or_default();
        conflicts.push(MergeConflict::ModifyDelete {
            file_id: pid,
            name,
            deleted_in,
        });
    }

    // Check for (parent_id, name) collisions among distinct surviving inodes
    let mut by_loc: HashMap<(Option<FileId>, String), Vec<FileId>> = HashMap::new();
    for f in surviving.values() {
        by_loc
            .entry((f.parent_id, f.name.clone()))
            .or_default()
            .push(f.id);
    }

    let mut loc_keys: Vec<(Option<FileId>, String)> = by_loc.keys().cloned().collect();
    loc_keys.sort();
    for key in loc_keys {
        let mut ids = by_loc.remove(&key).unwrap();
        if ids.len() > 1 {
            ids.sort();
            let source_file_id = ids
                .iter()
                .copied()
                .find(|id| source_map.contains_key(id) && !target_map.contains_key(id))
                .unwrap_or(ids[0]);
            let target_file_id = ids
                .iter()
                .copied()
                .find(|id| *id != source_file_id)
                .unwrap_or(ids[1]);
            conflicts.push(MergeConflict::NameCollision {
                parent_id: key.0,
                name: key.1,
                source_file_id,
                target_file_id,
            });
        }
    }

    if !conflicts.is_empty() {
        return Err(MergePlanError::Conflicts(conflicts));
    }

    // Topological sort + cycle detection
    let ordered = topo_sort_files(surviving)?;

    Ok(MergePlan {
        files: ordered,
        deleted_ids,
    })
}

fn topo_sort_files(
    mut map: HashMap<FileId, PlannedFile>,
) -> std::result::Result<Vec<PlannedFile>, MergePlanError> {
    let mut out = Vec::with_capacity(map.len());
    let mut placed: HashSet<FileId> = HashSet::new();

    while !map.is_empty() {
        let mut ready: Vec<FileId> = map
            .values()
            .filter(|f| f.parent_id.is_none_or(|pid| placed.contains(&pid)))
            .map(|f| f.id)
            .collect();

        if ready.is_empty() {
            return Err(MergePlanError::Cycle);
        }

        ready.sort();
        for id in ready {
            if let Some(f) = map.remove(&id) {
                placed.insert(id);
                out.push(f);
            }
        }
    }

    Ok(out)
}

fn change_file_eq(a: &DbChangeFile, b: &DbChangeFile) -> bool {
    a.parent_id == b.parent_id && a.name == b.name && change_content_eq(&a.content, &b.content)
}

fn change_content_eq(a: &DbChangeFileContent, b: &DbChangeFileContent) -> bool {
    match (a, b) {
        (
            DbChangeFileContent::Document {
                snapshot_id: sa, ..
            },
            DbChangeFileContent::Document {
                snapshot_id: sb, ..
            },
        ) => sa == sb,
        (
            DbChangeFileContent::Media { media_id: ma },
            DbChangeFileContent::Media { media_id: mb },
        ) => ma == mb,
        (DbChangeFileContent::Directory, DbChangeFileContent::Directory) => true,
        _ => false,
    }
}

/// check whether a resolution content payload produces an empty document
fn resolution_is_blank(content: &FileContentCreate) -> bool {
    match content {
        FileContentCreate::Empty => true,
        FileContentCreate::Text { content } => content.is_empty(),
        FileContentCreate::Media { .. } | FileContentCreate::Directory => false,
    }
}

/// check whether a persisted document snapshot contains non-empty content
fn snapshot_is_non_empty(doc_kind: DocumentKind, bytes: &[u8]) -> Result<bool> {
    Ok(match content_from_snapshot(doc_kind, bytes)? {
        DocumentContent::Plain { content } => !content.is_empty(),
        DocumentContent::Prose { components } => !components.is_empty(),
    })
}

/// reject explicit merge resolutions that would blank an existing non-empty document inode
pub fn validate_merge_plan_resolutions<F>(
    plan: &MergePlan,
    source_files: &[DbChangeFile],
    target_files: &[DbChangeFile],
    mut is_snapshot_non_empty: F,
) -> Result<()>
where
    F: FnMut(Uuid) -> Result<bool>,
{
    let source_map: HashMap<FileId, &DbChangeFile> =
        source_files.iter().map(|f| (f.id, f)).collect();
    let target_map: HashMap<FileId, &DbChangeFile> =
        target_files.iter().map(|f| (f.id, f)).collect();

    for pf in &plan.files {
        let PlannedContent::Explicit(create_content) = &pf.content else {
            continue;
        };
        if !resolution_is_blank(create_content) {
            continue;
        }

        for existing in [
            target_map.get(&pf.id).copied(),
            source_map.get(&pf.id).copied(),
        ]
        .into_iter()
        .flatten()
        {
            if let DbChangeFileContent::Document { snapshot_id, .. } = existing.content {
                if is_snapshot_non_empty(snapshot_id)? {
                    return Err(Error::ApiError(ApiError::with_message(
                        ErrorCode::MergeConflict,
                        format!(
                            "merge resolution for file {} would blank an existing non-empty document",
                            pf.id
                        ),
                    )));
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_file(id: FileId, parent_id: Option<FileId>, name: &str, snap: Uuid) -> DbChangeFile {
        DbChangeFile {
            id,
            parent_id,
            name: name.to_string(),
            content: DbChangeFileContent::Document {
                document_id: DocumentId::new(),
                snapshot_id: snap,
            },
        }
    }

    fn media_file(
        id: FileId,
        parent_id: Option<FileId>,
        name: &str,
        media_id: MediaId,
    ) -> DbChangeFile {
        DbChangeFile {
            id,
            parent_id,
            name: name.to_string(),
            content: DbChangeFileContent::Media { media_id },
        }
    }

    #[test]
    fn clean_yjs_merge_and_rename_on_opposite_sides() {
        let f1 = FileId::new();
        let s0 = Uuid::now_v7();
        let s_src = Uuid::now_v7();
        let s_tgt = Uuid::now_v7();

        let base = vec![doc_file(f1, None, "old.js", s0)];
        let source = vec![doc_file(f1, None, "new.js", s_src)];
        let target = vec![doc_file(f1, None, "old.js", s_tgt)];

        let plan = plan_three_way_merge(&base, &source, &target, &[]).unwrap();
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].name, "new.js");
        assert!(matches!(
            plan.files[0].content,
            PlannedContent::YjsMerge { .. }
        ));
    }

    #[test]
    fn detects_all_four_merge_conflict_variants_and_resolves_explicitly() {
        // 1. NameCollision: two distinct files created with same name
        let f_src = FileId::new();
        let f_tgt = FileId::new();
        let res = plan_three_way_merge(
            &[],
            &[doc_file(f_src, None, "dup.js", Uuid::now_v7())],
            &[doc_file(f_tgt, None, "dup.js", Uuid::now_v7())],
            &[],
        );
        assert!(matches!(
            res,
            Err(MergePlanError::Conflicts(ref c))
                if matches!(c.as_slice(), [MergeConflict::NameCollision { name, .. }] if name == "dup.js")
        ));

        // Resolve NameCollision by renaming f_src
        let resolved = plan_three_way_merge(
            &[],
            &[doc_file(f_src, None, "dup.js", Uuid::now_v7())],
            &[doc_file(f_tgt, None, "dup.js", Uuid::now_v7())],
            &[MergeFileResolution {
                file_id: f_src,
                state: Some(MergeFileState {
                    parent_id: None,
                    name: "dup-2.js".to_string(),
                    content: FileContentCreate::Empty,
                }),
            }],
        )
        .unwrap();
        assert_eq!(resolved.files.len(), 2);

        // 2. MoveConflict: same inode renamed differently on both sides
        let f_move = FileId::new();
        let snap = Uuid::now_v7();
        let res = plan_three_way_merge(
            &[doc_file(f_move, None, "a.js", snap)],
            &[doc_file(f_move, None, "b.js", snap)],
            &[doc_file(f_move, None, "c.js", snap)],
            &[],
        );
        assert!(matches!(
            res,
            Err(MergePlanError::Conflicts(ref c))
                if matches!(c.as_slice(), [MergeConflict::MoveConflict { file_id, .. }] if *file_id == f_move)
        ));

        // 3. ModifyDelete: deleted in source, edited in target
        let f_md = FileId::new();
        let res = plan_three_way_merge(
            &[doc_file(f_md, None, "a.js", Uuid::now_v7())],
            &[],
            &[doc_file(f_md, None, "a.js", Uuid::now_v7())],
            &[],
        );
        assert!(matches!(
            res,
            Err(MergePlanError::Conflicts(ref c))
                if matches!(
                    c.as_slice(),
                    [MergeConflict::ModifyDelete { file_id, deleted_in: MergeSide::Source, .. }]
                    if *file_id == f_md
                )
        ));

        // 3b. ModifyDelete via child added under a deleted parent
        let dir_id = FileId::new();
        let child_id = FileId::new();
        let dir = DbChangeFile {
            id: dir_id,
            parent_id: None,
            name: "src".to_string(),
            content: DbChangeFileContent::Directory,
        };
        let res = plan_three_way_merge(
            &[dir.clone()],
            &[],
            &[
                dir,
                doc_file(child_id, Some(dir_id), "new.js", Uuid::now_v7()),
            ],
            &[],
        );
        assert!(matches!(
            res,
            Err(MergePlanError::Conflicts(ref c))
                if matches!(c.as_slice(), [MergeConflict::ModifyDelete { file_id, .. }] if *file_id == dir_id)
        ));

        // 4. ContentConflict: both sides replaced media blob differently
        let f_media = FileId::new();
        let res = plan_three_way_merge(
            &[media_file(f_media, None, "logo.png", MediaId::new())],
            &[media_file(f_media, None, "logo.png", MediaId::new())],
            &[media_file(f_media, None, "logo.png", MediaId::new())],
            &[],
        );
        assert!(matches!(
            res,
            Err(MergePlanError::Conflicts(ref c))
                if matches!(c.as_slice(), [MergeConflict::ContentConflict { file_id, .. }] if *file_id == f_media)
        ));
    }

    #[test]
    fn rejects_blanking_resolution_with_409_conflict() {
        let f_src = FileId::new();
        let f_tgt = FileId::new();
        let non_empty_snap = Uuid::now_v7();
        let empty_snap = Uuid::now_v7();

        let non_empty_bytes = plain_doc_snapshot("export default 1;");
        let empty_bytes = empty_doc_snapshot(DocumentKind::Plain);
        assert!(snapshot_is_non_empty(DocumentKind::Plain, &non_empty_bytes).unwrap());
        assert!(!snapshot_is_non_empty(DocumentKind::Plain, &empty_bytes).unwrap());

        let snap_lookup = |id: Uuid| -> Result<bool> {
            if id == non_empty_snap {
                snapshot_is_non_empty(DocumentKind::Plain, &non_empty_bytes)
            } else {
                snapshot_is_non_empty(DocumentKind::Plain, &empty_bytes)
            }
        };

        // 1. NameCollision rename with Explicit(Empty) on a non-empty source document -> 409 Conflict
        let source = vec![doc_file(f_src, None, "dup.js", non_empty_snap)];
        let target = vec![doc_file(f_tgt, None, "dup.js", non_empty_snap)];
        let plan = plan_three_way_merge(
            &[],
            &source,
            &target,
            &[MergeFileResolution {
                file_id: f_src,
                state: Some(MergeFileState {
                    parent_id: None,
                    name: "dup-renamed.js".to_string(),
                    content: FileContentCreate::Empty,
                }),
            }],
        )
        .unwrap();
        let err = validate_merge_plan_resolutions(&plan, &source, &target, snap_lookup)
            .expect_err("expected 409 conflict when blanking non-empty document");
        assert!(matches!(
            err,
            Error::ApiError(ref api)
                if api.code == ErrorCode::MergeConflict
                    && api.code.status() == http::StatusCode::CONFLICT
        ));

        // 2. MoveConflict with Explicit(Text("")) on a non-empty document -> 409 Conflict
        let f_move = FileId::new();
        let base_m = vec![doc_file(f_move, None, "a.js", non_empty_snap)];
        let src_m = vec![doc_file(f_move, None, "b.js", non_empty_snap)];
        let tgt_m = vec![doc_file(f_move, None, "c.js", non_empty_snap)];
        let plan_m = plan_three_way_merge(
            &base_m,
            &src_m,
            &tgt_m,
            &[MergeFileResolution {
                file_id: f_move,
                state: Some(MergeFileState {
                    parent_id: None,
                    name: "b.js".to_string(),
                    content: FileContentCreate::Text {
                        content: String::new(),
                    },
                }),
            }],
        )
        .unwrap();
        let err_m = validate_merge_plan_resolutions(&plan_m, &src_m, &tgt_m, snap_lookup)
            .expect_err("expected 409 conflict when blanking move-conflicted document");
        assert!(matches!(
            err_m,
            Error::ApiError(ref api)
                if api.code == ErrorCode::MergeConflict
                    && api.code.status() == http::StatusCode::CONFLICT
        ));

        // 3. Preserving real text content on rename succeeds
        let plan_ok = plan_three_way_merge(
            &[],
            &source,
            &target,
            &[MergeFileResolution {
                file_id: f_src,
                state: Some(MergeFileState {
                    parent_id: None,
                    name: "dup-renamed.js".to_string(),
                    content: FileContentCreate::Text {
                        content: "export default 1;".to_string(),
                    },
                }),
            }],
        )
        .unwrap();
        validate_merge_plan_resolutions(&plan_ok, &source, &target, snap_lookup).unwrap();

        // 4. Explicit(Empty) on an already-empty document succeeds
        let empty_source = vec![doc_file(f_src, None, "dup.js", empty_snap)];
        let plan_empty_ok = plan_three_way_merge(
            &[],
            &empty_source,
            &target,
            &[MergeFileResolution {
                file_id: f_src,
                state: Some(MergeFileState {
                    parent_id: None,
                    name: "dup-renamed.js".to_string(),
                    content: FileContentCreate::Empty,
                }),
            }],
        )
        .unwrap();
        validate_merge_plan_resolutions(&plan_empty_ok, &empty_source, &target, snap_lookup)
            .unwrap();

        // 5. Explicit delete (state: None) of a non-empty document is allowed
        let plan_del = plan_three_way_merge(
            &[],
            &source,
            &target,
            &[MergeFileResolution {
                file_id: f_src,
                state: None,
            }],
        )
        .unwrap();
        validate_merge_plan_resolutions(&plan_del, &source, &target, snap_lookup).unwrap();
    }
}
