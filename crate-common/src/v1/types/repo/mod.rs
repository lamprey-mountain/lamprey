//! version control (repo) types for documents and multi-file projects

use lamprey_macros::record;

use crate::{
    util::registry::export_models,
    v1::types::{
        BookmarkId, ChangeId, ChannelId, DocumentId, FileId, RedexId, RepoId, RoomMember,
        ThreadMember, User, UserId, misc::Time,
    },
    v2::types::media::{Media, MediaReference},
};

#[cfg(feature = "serde")]
use crate::v1::types::util::some_option;

/// a version-controlled container of documents and files
#[record]
pub struct Repo {
    pub id: RepoId,
    pub kind: RepoKind,
    pub owner: RepoOwner,

    /// primary active bookmark
    ///
    /// this bookmark cannot be deleted.
    pub default_bookmark_id: BookmarkId,
    pub created_at: Time,
}

#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum RepoKind {
    /// single implicit root prose file
    ///
    /// file-tree routes are disabled for prose repos.
    Prose,

    /// hierarchical multi-file tree
    ///
    /// supports plain documents, media blobs, and directories.
    Files,
}

#[record]
#[serde(tag = "type")]
#[derive(PartialEq, Eq)]
pub enum RepoOwner {
    Channel {
        channel_id: ChannelId,
    },

    Redex {
        channel_id: ChannelId,
        redex_id: RedexId,
    },
}

/// a bookmark pointing into a repo's change history
///
/// subsumes live collaborative branches (`Active`), merged branches (`Merged`),
/// and pinned tags (`Pinned`).
#[record]
pub struct Bookmark {
    pub id: BookmarkId,
    pub repo_id: RepoId,
    pub creator_id: UserId,

    /// optional user-provided name
    ///
    /// duplicates are allowed. name is editable even when immutable.
    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub name: Option<String>,

    /// automatically generated name
    ///
    /// behaves the same as `Channel.auto_name`.
    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub auto_name: Option<String>,

    /// optional description
    ///
    /// editable even when immutable.
    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub description: Option<String>,

    /// automatically generated description
    ///
    /// behaves the same as `Channel.auto_description`.
    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub auto_description: Option<String>,

    /// latest immutable change snapshot on this bookmark
    ///
    /// frozen once `state.is_immutable()` is true.
    pub head_id: ChangeId,

    /// parent bookmark this was forked from
    ///
    /// unset for the original root bookmark or bookmarks created directly from a change.
    pub parent_id: Option<BookmarkId>,

    /// whether this bookmark is private
    ///
    /// private bookmarks are only visible to `creator_id` until made public.
    pub private: bool,

    pub state: BookmarkState,

    /// what file to use as a redex's entrypoint
    ///
    /// survives renames. defaults to a root file named `"index.js"` if unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint_id: Option<FileId>,

    /// optional discussion thread
    ///
    /// decoupled from `BookmarkId`.
    pub thread_id: Option<ChannelId>,

    /// convenience shortcut to the root document for prose repos
    ///
    /// populated when `RepoKind::Prose` and `state == BookmarkState::Active`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_document_id: Option<DocumentId>,

    pub created_at: Time,
}

#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum BookmarkState {
    /// live collaborative workspace
    ///
    /// documents are editable and `head_id` advances as new changes are created.
    Active,

    /// merged into another bookmark
    ///
    /// `head_id` and working documents are frozen.
    Merged,

    /// a named version (like a git tag)
    ///
    /// `head_id` is frozen and this bookmark has no live working documents.
    Pinned,
}

/// hierarchical inode inside an `Active` bookmark
///
/// any inode, including files, may have child inodes.
#[record]
pub struct File {
    pub id: FileId,
    pub bookmark_id: BookmarkId,

    /// parent inode
    ///
    /// unset for items at the repo root. any inode, including files, may be a parent.
    pub parent_id: Option<FileId>,

    /// file or directory name
    ///
    /// single path segment with no `/`
    // NOTE: should this be unique per `(bookmark_id, parent_id, name)` or should duplicates be allowed?
    #[schema(min_length = 1, max_length = 256)]
    #[validate(length(min = 1, max = 256))]
    pub name: String,

    pub content: FileContent,
}

/// content stored inside a file inode
#[record]
#[serde(tag = "type")]
pub enum FileContent {
    /// live collaborative CRDT document
    ///
    /// edited in real time via `document_id`.
    Document { document_id: DocumentId },

    /// immutable media blob
    ///
    /// used for binary assets and files exceeding the 256 KiB plain document limit.
    Media { media: Media },

    /// empty directory node
    ///
    /// has no content of its own and exists only to group child inodes.
    Directory,
}

/// an immutable snapshot of all files in a repo
#[record]
pub struct Change {
    pub id: ChangeId,
    pub repo_id: RepoId,

    /// parent changes in the history graph
    ///
    /// empty for the initial root change, 1 for linear snapshots, and 2 for sync or merge snapshots.
    pub parents: Vec<ChangeId>,

    pub source: ChangeSource,

    /// every user who contributed edits since the parent change
    pub authors: Vec<UserId>,

    /// user who explicitly triggered this change
    ///
    /// unset for automatic changes.
    pub creator_id: Option<UserId>,

    #[schema(required = false, max_length = 256)]
    pub summary: Option<String>,

    #[schema(required = false, max_length = 256)]
    pub auto_summary: Option<String>,

    #[schema(required = false, max_length = 4096)]
    pub description: Option<String>,

    #[schema(required = false, max_length = 4096)]
    pub auto_description: Option<String>,

    pub stat_added: u64,
    pub stat_removed: u64,

    /// entrypoint inode frozen at snapshot time
    ///
    /// only populated for `RepoKind::Files`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint_id: Option<FileId>,

    pub created_at: Time,
}

/// what triggered the creation of a change
#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum ChangeSource {
    /// empty root change
    ///
    /// created automatically with every repo.
    Initial,

    /// automatic checkpoint
    ///
    /// created periodically while actively edited, as well as on disconnect and shutdown.
    Auto,

    /// explicitly flushed by a user
    Manual,

    /// created automatically before forking
    Fork,

    /// created as a "merge commit" when merging changes into this bookmark
    Sync,

    /// created as a "merge commit" when merging changes into another bookmark
    Merge,

    /// created automatically before deploying a redex
    Deploy,
}

/// detailed view of an immutable change including its frozen file tree
#[record]
pub struct ChangeDetail {
    #[serde(flatten)]
    pub change: Change,
    pub files: Vec<ChangeFile>,
}

#[record]
pub struct ChangeFile {
    pub id: FileId,
    pub parent_id: Option<FileId>,
    pub name: String,
    pub content: ChangeFileContent,
}

#[record]
#[serde(tag = "type")]
pub enum ChangeFileContent {
    /// frozen snapshot of a document
    ///
    /// fetch content via `/repo/{repo_id}/change/{change_id}/file/{file_id}/content`.
    Document { document_id: DocumentId },

    /// immutable media blob frozen at this change
    Media { media: Media },

    /// empty directory node
    Directory,
}

/// grouped range of changes for history views
///
/// how changes are grouped or split is controlled on demand via `ChangeListParams`.
#[record]
pub struct ChangeGroup {
    /// oldest change in this group
    pub start_change_id: ChangeId,

    /// newest change in this group
    ///
    /// equals `start_change_id` for single-change groups.
    pub end_change_id: ChangeId,

    pub start_time: Time,
    pub end_time: Time,

    /// distinct change sources represented in this group
    pub sources: Vec<ChangeSource>,

    pub authors: Vec<UserId>,
    pub stat_added: u64,
    pub stat_removed: u64,
    pub change_count: u32,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_description: Option<String>,
}

/// paginated grouped history response
#[record]
pub struct HistoryPagination {
    pub changes: Vec<ChangeGroup>,
    pub users: Vec<User>,
    pub room_members: Vec<RoomMember>,
    pub thread_members: Vec<ThreadMember>,

    /// cursor for the next page of history
    ///
    /// present if more history is available.
    pub cursor: Option<String>,
}

/// a tree or media conflict encountered during sync or merge
///
/// returned in `409 Conflict` responses when syncing or merging multi-file bookmarks.
#[record]
#[serde(tag = "type")]
pub enum MergeConflict {
    /// two different inodes ended up with the same `(parent_id, name)`
    NameCollision {
        parent_id: Option<FileId>,
        name: String,
        source_file_id: FileId,
        target_file_id: FileId,
    },

    /// same inode was renamed or moved differently on both sides
    MoveConflict {
        file_id: FileId,
        source_parent_id: Option<FileId>,
        source_name: String,
        target_parent_id: Option<FileId>,
        target_name: String,
    },

    /// one side deleted the inode while the other modified it
    ///
    /// also triggered if children were added under a deleted inode.
    ModifyDelete {
        file_id: FileId,
        name: String,
        deleted_in: MergeSide,
    },

    /// incompatible content modifications on both sides
    ///
    /// triggered when both sides replaced a media blob or changed the content variant
    /// between `Document`, `Media`, and `Directory`.
    ContentConflict { file_id: FileId, name: String },
}

#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum MergeSide {
    Source,
    Target,
}

/// explicit resulting state for a conflicting inode
#[record]
pub struct MergeFileResolution {
    pub file_id: FileId,

    /// resulting inode state
    ///
    /// set to `None` to delete this inode from the merged tree, or `Some` for the exact resulting state.
    pub state: Option<MergeFileState>,
}

#[record]
pub struct MergeFileState {
    pub parent_id: Option<FileId>,

    #[schema(min_length = 1, max_length = 256)]
    #[validate(length(min = 1, max = 256))]
    pub name: String,

    pub content: FileContentCreate,
}

// ===== Request / Patch / Query Types =====

#[record]
pub struct RepoPatch {
    pub default_bookmark_id: Option<BookmarkId>,
}

#[record(params)]
#[derive(Default, PartialEq, Eq)]
pub struct BookmarkListParams {
    #[serde(default)]
    pub state: Vec<BookmarkState>,
}

#[record]
pub struct BookmarkCreate {
    /// starting point for the new bookmark
    ///
    /// forks from an existing bookmark (flushing first if `Active`) or starts from an immutable change.
    pub source: BookmarkSource,

    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub name: Option<String>,

    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub auto_name: Option<String>,

    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub description: Option<String>,

    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub auto_description: Option<String>,

    #[serde(default)]
    pub private: bool,

    /// whether to create a tag instead of a live branch
    ///
    /// when true, creates a `Pinned` bookmark with no live documents.
    /// when false, creates an `Active` collaborative branch.
    #[serde(default)]
    pub pinned: bool,
}

#[record]
#[serde(tag = "type")]
#[derive(Copy, PartialEq, Eq)]
pub enum BookmarkSource {
    Bookmark { bookmark_id: BookmarkId },
    Change { change_id: ChangeId },
}

#[record]
pub struct BookmarkPatch {
    #[schema(required = false, max_length = 256)]
    #[serde(default, deserialize_with = "some_option")]
    pub name: Option<Option<String>>,

    #[schema(required = false, max_length = 256)]
    #[serde(default, deserialize_with = "some_option")]
    pub auto_name: Option<Option<String>>,

    #[schema(required = false, max_length = 4096)]
    #[serde(default, deserialize_with = "some_option")]
    pub description: Option<Option<String>>,

    #[schema(required = false, max_length = 4096)]
    #[serde(default, deserialize_with = "some_option")]
    pub auto_description: Option<Option<String>>,

    /// visibility toggle for private bookmarks
    ///
    /// only allowed to transition from `true` to `false`.
    pub private: Option<bool>,

    /// entrypoint inode override
    ///
    /// only allowed while `state == BookmarkState::Active`.
    #[serde(default, deserialize_with = "some_option")]
    pub entrypoint_id: Option<Option<FileId>>,
}

#[record]
#[derive(Default)]
pub struct BookmarkSync {
    /// source bookmark to pull changes from
    ///
    /// defaults to `parent_id`.
    pub from_bookmark_id: Option<BookmarkId>,

    #[serde(default)]
    pub resolutions: Vec<MergeFileResolution>,
}

#[record]
#[derive(Default)]
pub struct BookmarkMerge {
    /// destination bookmark to merge into
    ///
    /// defaults to `parent_id`.
    pub target_bookmark_id: Option<BookmarkId>,

    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub summary: Option<String>,

    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub description: Option<String>,

    #[serde(default)]
    pub resolutions: Vec<MergeFileResolution>,
}

#[record]
#[derive(Default)]
pub struct BookmarkFlush {
    #[schema(required = false, max_length = 256)]
    #[validate(length(max = 256))]
    pub summary: Option<String>,

    #[schema(required = false, max_length = 4096)]
    #[validate(length(max = 4096))]
    pub description: Option<String>,
}

#[record]
pub struct FileCreate {
    pub parent_id: Option<FileId>,

    #[schema(min_length = 1, max_length = 256)]
    #[validate(length(min = 1, max = 256))]
    pub name: String,

    pub content: FileContentCreate,
}

#[record]
#[serde(tag = "type")]
pub enum FileContentCreate {
    /// empty plain document
    Empty,

    /// seeded plain document
    ///
    /// content must be at most 256 KiB.
    Text {
        content: String,
    },

    /// uploaded media file
    ///
    /// auto-imported as a plain document if valid UTF-8 with no NUL bytes and at most 256 KiB.
    /// otherwise stored as immutable media.
    Media {
        #[serde(flatten)]
        media_reference: MediaReference,
    },

    Directory,
}

#[record]
pub struct FilePatch {
    /// move to another parent inode
    ///
    /// moves that would create a cycle are rejected.
    #[serde(default, deserialize_with = "some_option")]
    pub parent_id: Option<Option<FileId>>,

    #[schema(required = false, min_length = 1, max_length = 256)]
    #[validate(length(min = 1, max = 256))]
    pub name: Option<String>,

    pub content: Option<FileContentCreate>,
}

#[record(params)]
#[derive(Default)]
pub struct ChangeListParams {
    /// bookmark whose changes to list
    ///
    /// defaults to `default_bookmark_id`.
    pub bookmark_id: Option<BookmarkId>,

    /// only include changes that touched this inode
    pub file_id: Option<FileId>,

    #[serde(default)]
    pub source: Vec<ChangeSource>,
}

#[record(params)]
#[derive(Default)]
pub struct HistoryParams {
    /// bookmark whose history to walk
    ///
    /// defaults to `default_bookmark_id`.
    pub bookmark_id: Option<BookmarkId>,

    /// only include changes that touched this inode
    pub file_id: Option<FileId>,

    #[serde(default)]
    pub source: Vec<ChangeSource>,

    /// split group whenever the author changes
    pub by_author: Option<bool>,

    /// split group whenever a pinned tag bookmark points at a change
    pub by_tag: Option<bool>,

    /// split group whenever a redex deploy points at a change
    pub by_deploy: Option<bool>,

    /// group changes within every n seconds
    pub by_time: Option<u32>,

    /// split group every n changes
    pub by_changes: Option<u32>,

    /// continue listing history from here
    pub cursor: Option<String>,

    /// maximum number of items to return
    pub limit: Option<u16>,
}

// ===== Impls =====

impl BookmarkState {
    /// whether this bookmark's content and `head_id` are frozen
    ///
    /// metadata (`name`, `auto_name`, `description`, `auto_description`) may still be edited.
    pub fn is_immutable(self) -> bool {
        matches!(self, Self::Merged | Self::Pinned)
    }

    /// whether this bookmark may be deleted
    ///
    /// the repo's `default_bookmark_id` is never deletable.
    pub fn is_deletable(self) -> bool {
        matches!(self, Self::Active | Self::Merged | Self::Pinned)
    }
}

export_models!(
    Repo,
    RepoKind,
    RepoOwner,
    Bookmark,
    BookmarkState,
    File,
    FileContent,
    Change,
    ChangeSource,
    ChangeDetail,
    ChangeFile,
    ChangeFileContent,
    ChangeGroup,
    HistoryPagination,
    MergeConflict,
    MergeSide,
    MergeFileResolution,
    MergeFileState,
    RepoPatch,
    BookmarkListParams,
    BookmarkCreate,
    BookmarkSource,
    BookmarkPatch,
    BookmarkSync,
    BookmarkMerge,
    BookmarkFlush,
    FileCreate,
    FileContentCreate,
    FilePatch,
    ChangeListParams,
    HistoryParams,
);
