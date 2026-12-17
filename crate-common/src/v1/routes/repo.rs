use lamprey_macros::endpoint;

/// Repo get
///
/// Get metadata for a version-controlled repo
#[endpoint(
    get,
    path = "/repo/{repo_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Repo, description = "ok"),
)]
pub mod repo_get {
    use crate::v1::types::RepoId;
    use crate::v1::types::repo::Repo;

    pub struct Request {
        #[path]
        pub repo_id: RepoId,
    }

    pub struct Response {
        #[json]
        pub repo: Repo,
    }
}

/// Repo update
///
/// Update repo settings such as `default_bookmark_id`.
#[endpoint(
    patch,
    path = "/repo/{repo_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [ThreadManage, RedexManage],
    response(OK, body = Repo, description = "ok"),
)]
pub mod repo_update {
    use crate::v1::types::RepoId;
    use crate::v1::types::repo::{Repo, RepoPatch};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[json]
        pub patch: RepoPatch,
    }

    pub struct Response {
        #[json]
        pub repo: Repo,
    }
}

/// Repo bookmark list
///
/// List bookmarks in a repo, including active branches, merged branches, and
/// pinned tags.
#[endpoint(
    get,
    path = "/repo/{repo_id}/bookmark",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = PaginationResponse<Bookmark>, description = "ok"),
)]
pub mod repo_bookmark_list {
    use crate::v1::types::repo::{Bookmark, BookmarkListParams};
    use crate::v1::types::{BookmarkId, PaginationQuery, PaginationResponse, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[query]
        pub query: BookmarkListParams,

        #[query]
        pub pagination: PaginationQuery<BookmarkId>,
    }

    pub struct Response {
        #[json]
        pub bookmarks: PaginationResponse<Bookmark>,
    }
}

/// Repo bookmark create
///
/// Fork a live `Active` bookmark OR create a `Pinned` milestone/tag pointing at
/// a Change
#[endpoint(
    post,
    path = "/repo/{repo_id}/bookmark",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(CREATED, body = Bookmark, description = "ok"),
)]
pub mod repo_bookmark_create {
    use crate::v1::types::RepoId;
    use crate::v1::types::repo::{Bookmark, BookmarkCreate};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[json]
        pub bookmark: BookmarkCreate,
    }

    pub struct Response {
        #[json]
        pub bookmark: Bookmark,
    }
}

/// Repo bookmark get
#[endpoint(
    get,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Bookmark, description = "ok"),
)]
pub mod repo_bookmark_get {
    use crate::v1::types::repo::Bookmark;
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,
    }

    pub struct Response {
        #[json]
        pub bookmark: Bookmark,
    }
}

/// Repo bookmark update
///
/// Update bookmark metadata (`name`, `auto_name`, `description`,
/// `auto_description`, `private: false`). Also supports updating
/// `entrypoint_id` while the bookmark is `Active`.
#[endpoint(
    patch,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit, ThreadManage, RedexManage],
    response(OK, body = Bookmark, description = "ok"),
)]
pub mod repo_bookmark_update {
    use crate::v1::types::repo::{Bookmark, BookmarkPatch};
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[json]
        pub patch: BookmarkPatch,
    }

    pub struct Response {
        #[json]
        pub bookmark: Bookmark,
    }
}

/// Repo bookmark delete
///
/// Delete a non-default bookmark. Any live working documents owned by this
/// bookmark are marked read-only.
#[endpoint(
    delete,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit, ThreadManage, RedexManage],
    response(NO_CONTENT, description = "ok"),
)]
pub mod repo_bookmark_delete {
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,
    }

    pub struct Response {}
}

/// Repo bookmark sync
///
/// Pull changes from the parent or specified bookmark into this bookmark.
#[endpoint(
    post,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/sync",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit, ThreadManage, RedexManage],
    response(OK, body = Change, description = "ok"),
    response(CONFLICT, body = ApiError, description = "merge conflicts"),
)]
pub mod repo_bookmark_sync {
    use crate::v1::types::error::ApiError;
    use crate::v1::types::repo::{BookmarkSync, Change};
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[json]
        pub sync: BookmarkSync,
    }

    pub struct Response {
        #[json]
        pub change: Change,
    }
}

/// Repo bookmark merge
///
/// Merge this bookmark into its parent or specified target bookmark and mark
/// it `Merged`.
#[endpoint(
    post,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/merge",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit, ThreadManage, RedexManage],
    response(OK, body = Bookmark, description = "ok"),
    response(CONFLICT, body = ApiError, description = "merge conflicts"),
)]
pub mod repo_bookmark_merge {
    use crate::v1::types::error::ApiError;
    use crate::v1::types::repo::{Bookmark, BookmarkMerge};
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[json]
        pub merge: BookmarkMerge,
    }

    pub struct Response {
        #[json]
        pub bookmark: Bookmark,
    }
}

/// Repo bookmark flush
///
/// Explicitly flush live edits on a bookmark into a `Manual` immutable Change
#[endpoint(
    post,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/flush",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(CREATED, body = Change, description = "ok"),
)]
pub mod repo_bookmark_flush {
    use crate::v1::types::repo::{BookmarkFlush, Change};
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[json]
        pub flush: BookmarkFlush,
    }

    pub struct Response {
        #[json]
        pub change: Change,
    }
}

/// Repo file list
///
/// List hierarchical file inodes inside a bookmark.
/// Only available for `RepoKind::Files` repos.
#[endpoint(
    get,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/file",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Vec<File>, description = "ok"),
)]
pub mod repo_file_list {
    use crate::v1::types::repo::File;
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,
    }

    pub struct Response {
        #[json]
        pub files: Vec<File>,
    }
}

/// Repo file create
///
/// Create a file or directory inode in an `Active` bookmark
#[endpoint(
    post,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/file",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(CREATED, body = File, description = "ok"),
)]
pub mod repo_file_create {
    use crate::v1::types::repo::{File, FileCreate};
    use crate::v1::types::{BookmarkId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[json]
        pub file: FileCreate,
    }

    pub struct Response {
        #[json]
        pub file: File,
    }
}

/// Repo file update
///
/// Move, rename, or replace the content of an inode in an `Active` bookmark.
#[endpoint(
    patch,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/file/{file_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(OK, body = File, description = "ok"),
)]
pub mod repo_file_update {
    use crate::v1::types::repo::{File, FilePatch};
    use crate::v1::types::{BookmarkId, FileId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[path]
        pub file_id: FileId,

        #[json]
        pub patch: FilePatch,
    }

    pub struct Response {
        #[json]
        pub file: File,
    }
}

/// Repo file delete
///
/// Delete an inode and any descendants from an `Active` bookmark.
#[endpoint(
    delete,
    path = "/repo/{repo_id}/bookmark/{bookmark_id}/file/{file_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(NO_CONTENT, description = "ok"),
)]
pub mod repo_file_delete {
    use crate::v1::types::{BookmarkId, FileId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub bookmark_id: BookmarkId,

        #[path]
        pub file_id: FileId,
    }

    pub struct Response {}
}

/// Repo change list
///
/// List raw immutable changes for a repo.
#[endpoint(
    get,
    path = "/repo/{repo_id}/change",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = PaginationResponse<Change>, description = "ok"),
)]
pub mod repo_change_list {
    use crate::v1::types::repo::{Change, ChangeListParams};
    use crate::v1::types::{ChangeId, PaginationQuery, PaginationResponse, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[query]
        pub query: ChangeListParams,

        #[query]
        pub pagination: PaginationQuery<ChangeId>,
    }

    pub struct Response {
        #[json]
        pub changes: PaginationResponse<Change>,
    }
}

/// Repo history
///
/// Paginated immutable change history for a repo.
/// Changes are dynamically grouped or split via query parameters.
#[endpoint(
    get,
    path = "/repo/{repo_id}/history",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = HistoryPagination, description = "ok"),
)]
pub mod repo_history {
    use crate::v1::types::RepoId;
    use crate::v1::types::repo::{HistoryPagination, HistoryParams};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[query]
        pub query: HistoryParams,
    }

    pub struct Response {
        #[json]
        pub history: HistoryPagination,
    }
}

/// Repo change get
///
/// Get an immutable Change including its frozen file tree
#[endpoint(
    get,
    path = "/repo/{repo_id}/change/{change_id}",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = ChangeDetail, description = "ok"),
)]
pub mod repo_change_get {
    use crate::v1::types::repo::ChangeDetail;
    use crate::v1::types::{ChangeId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub change_id: ChangeId,
    }

    pub struct Response {
        #[json]
        pub change: ChangeDetail,
    }
}

/// Repo change file content
///
/// Read frozen serialized content of a document file at an immutable Change
#[endpoint(
    get,
    path = "/repo/{repo_id}/change/{change_id}/file/{file_id}/content",
    tags = ["repo"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = DocumentContent, description = "ok"),
)]
pub mod repo_change_file_content {
    use crate::v1::types::document::DocumentContent;
    use crate::v1::types::{ChangeId, FileId, RepoId};

    pub struct Request {
        #[path]
        pub repo_id: RepoId,

        #[path]
        pub change_id: ChangeId,

        #[path]
        pub file_id: FileId,
    }

    pub struct Response {
        #[json]
        pub content: DocumentContent,
    }
}
