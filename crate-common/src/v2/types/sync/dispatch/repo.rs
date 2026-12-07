//! dispatch events for version-controlled repos

use lamprey_macros::record;

use crate::v1::types::{
    BookmarkId, FileId, RepoId,
    repo::{Bookmark, Change, File, Repo},
};

/// something happened in a repo
///
/// requires a subscription to the repo to receive.
#[record]
#[serde(tag = "type")]
pub enum DispatchRepo {
    RepoUpdate(RepoUpdate),
    BookmarkCreate(BookmarkCreate),
    BookmarkUpdate(BookmarkUpdate),
    BookmarkDelete(BookmarkDelete),
    FileCreate(FileCreate),
    FileUpdate(FileUpdate),
    FileDelete(FileDelete),
    ChangeCreate(ChangeCreate),
}

/// repo metadata was updated
///
/// sent when fields such as `default_bookmark_id` change.
#[record]
pub struct RepoUpdate {
    pub repo: Box<Repo>,
}

/// a bookmark was created
///
/// sent when a live branch is forked or a milestone is pinned.
#[record]
pub struct BookmarkCreate {
    pub bookmark: Box<Bookmark>,
}

/// a bookmark was updated
///
/// sent when a bookmark is renamed, made public, merged, or its `head_id` advances.
#[record]
pub struct BookmarkUpdate {
    pub bookmark: Box<Bookmark>,
}

/// a bookmark was deleted
#[record]
pub struct BookmarkDelete {
    pub repo_id: RepoId,
    pub bookmark_id: BookmarkId,
}

/// a file inode was created in a bookmark
#[record]
pub struct FileCreate {
    pub repo_id: RepoId,
    pub file: Box<File>,
}

/// a file inode was updated in a bookmark
///
/// sent when an inode is moved, renamed, or its content is replaced.
#[record]
pub struct FileUpdate {
    pub repo_id: RepoId,
    pub file: Box<File>,
}

/// a file inode was deleted from a bookmark
#[record]
pub struct FileDelete {
    pub repo_id: RepoId,
    pub bookmark_id: BookmarkId,
    pub file_id: FileId,
}

/// a new immutable change snapshot was recorded
#[record]
pub struct ChangeCreate {
    pub change: Box<Change>,
}

impl DispatchRepo {
    /// id of the repo this event happened in
    pub fn repo_id(&self) -> RepoId {
        match self {
            DispatchRepo::RepoUpdate(a) => a.repo.id,
            DispatchRepo::BookmarkCreate(a) => a.bookmark.repo_id,
            DispatchRepo::BookmarkUpdate(a) => a.bookmark.repo_id,
            DispatchRepo::BookmarkDelete(a) => a.repo_id,
            DispatchRepo::FileCreate(a) => a.repo_id,
            DispatchRepo::FileUpdate(a) => a.repo_id,
            DispatchRepo::FileDelete(a) => a.repo_id,
            DispatchRepo::ChangeCreate(a) => a.change.repo_id,
        }
    }
}
