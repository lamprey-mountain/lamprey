use lamprey_macros::endpoint;

/// Document get
///
/// Get metadata for a live CRDT document
#[endpoint(
    get,
    path = "/document/{document_id}",
    tags = ["document"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Document, description = "ok"),
)]
pub mod document_get {
    use crate::v1::types::DocumentId;
    use crate::v1::types::document::Document;

    pub struct Request {
        #[path]
        pub document_id: DocumentId,
    }

    pub struct Response {
        #[json]
        pub document: Document,
    }
}

/// Document CRDT diff
///
/// Get a binary yrs diff from an optional state vector.
/// If `sv` is omitted, returns the full document state.
#[endpoint(
    get,
    path = "/document/{document_id}/crdt",
    tags = ["document"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, description = "ok"),
)]
pub mod document_crdt_diff {
    use crate::util::body::Body;
    use crate::v1::types::DocumentId;
    use crate::v1::types::document::DocumentCrdtDiffParams;

    pub struct Request {
        #[path]
        pub document_id: DocumentId,

        #[query]
        pub params: DocumentCrdtDiffParams,
    }

    pub struct Response {
        #[header]
        pub content_type: String,

        #[body]
        pub data: Body,
    }
}

/// Document CRDT apply
///
/// Apply a raw binary yrs update to a live document
#[endpoint(
    patch,
    path = "/document/{document_id}/crdt",
    tags = ["document"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(NO_CONTENT, description = "ok"),
)]
pub mod document_crdt_apply {
    use crate::{util::body::Body, v1::types::DocumentId};

    pub struct Request {
        #[path]
        pub document_id: DocumentId,

        #[body]
        pub data: Body,
    }

    pub struct Response {}
}

/// Document content get
///
/// Get serialized live document content
#[endpoint(
    get,
    path = "/document/{document_id}/content",
    tags = ["document"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = DocumentContent, description = "ok"),
)]
pub mod document_content_get {
    use crate::v1::types::DocumentId;
    use crate::v1::types::document::DocumentContent;

    pub struct Request {
        #[path]
        pub document_id: DocumentId,
    }

    pub struct Response {
        #[json]
        pub content: DocumentContent,
    }
}

/// Document content put
///
/// Replace live document content with serialized content
#[endpoint(
    put,
    path = "/document/{document_id}/content",
    tags = ["document"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(NO_CONTENT, description = "ok"),
)]
pub mod document_content_put {
    use crate::v1::types::DocumentId;
    use crate::v1::types::document::DocumentContentPut;

    pub struct Request {
        #[path]
        pub document_id: DocumentId,

        #[json]
        pub content: DocumentContentPut,
    }

    pub struct Response {}
}

/// Document media attach
///
/// Attach a piece of media to a document.
/// Media is linked to the owning repo so it survives bookmark merges.
///
/// This **MUST** be called when uploading media to a prose document,
/// otherwise the media may be garbage collected.
#[endpoint(
    post,
    path = "/document/{document_id}/media",
    tags = ["document"],
    scopes = [Full],
    permissions_optional = [DocumentEdit, RedexEdit],
    response(NO_CONTENT, description = "successfully linked"),
)]
pub mod document_media_attach {
    use crate::v1::types::DocumentId;
    use crate::v1::types::document::DocumentMediaAttach;

    pub struct Request {
        #[path]
        pub document_id: DocumentId,

        #[json]
        pub body: DocumentMediaAttach,
    }

    pub struct Response {}
}

/// Wiki history
///
/// Query aggregated edit history for all documents in this wiki
#[endpoint(
    get,
    path = "/wiki/{channel_id}/history",
    tags = ["document"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = HistoryPagination, description = "ok"),
)]
pub mod wiki_history {
    use crate::v1::types::ChannelId;
    use crate::v1::types::repo::{HistoryPagination, HistoryParams};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub query: HistoryParams,
    }

    pub struct Response {
        #[json]
        pub history: HistoryPagination,
    }
}

/// Wiki graph (WIP)
///
/// Query links between documents in this wiki
#[endpoint(
    get,
    path = "/wiki/{channel_id}/graph",
    tags = ["document"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = WikiGraph, description = "ok"),
)]
pub mod wiki_graph {
    use crate::v1::types::ChannelId;
    use crate::v1::types::document::{WikiGraph, WikiGraphQuery};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub query: WikiGraphQuery,
    }

    pub struct Response {
        #[json]
        pub graph: WikiGraph,
    }
}
