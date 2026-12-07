//! collaborative document (CRDT) types and channel metadata

pub mod crdt;
pub mod serialized;

use lamprey_macros::record;

use crate::{
    util::registry::export_models,
    v1::types::{
        BookmarkId, ChannelId, DocumentId, MediaId, RepoId,
        components::{ComponentCanonical, ComponentCreate},
        misc::Time,
        repo::BookmarkSource,
        util::Diff,
    },
};

#[cfg(feature = "serde")]
use crate::v1::types::util::some_option;

pub use crdt::{DocumentPosition, DocumentStateVector, DocumentUpdate};

/// a single live collaborative CRDT buffer
///
/// backed by one `yrs::Doc` and identified globally by `id`.
#[record]
pub struct Document {
    /// unique identifier for this document
    pub id: DocumentId,

    /// CRDT root structure and editing mode for this document
    pub kind: DocumentKind,

    /// repo that owns this document
    ///
    /// used to resolve channel permissions and sync scopes.
    pub repo_id: RepoId,

    /// bookmark that this document belongs to
    pub bookmark_id: BookmarkId,

    /// whether edits to this document are rejected
    ///
    /// becomes true once the owning bookmark is merged or deleted, or when the file inode is deleted.
    pub read_only: bool,

    /// when this document was created
    pub created_at: Time,
}

#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum DocumentKind {
    /// rich prose
    ///
    /// backed by a yrs `XmlFragment` root named `"doc"`.
    Prose,

    /// plain text or source code
    ///
    /// backed by a yrs `YText` root named `"doc"`. limited to 256 KiB.
    Plain,
}

#[record]
#[serde(tag = "type")]
pub enum DocumentContent {
    Prose { components: Vec<ComponentCanonical> },
    Plain { content: String },
}

#[record]
#[serde(tag = "type")]
pub enum DocumentContentPut {
    Prose { components: Vec<ComponentCreate> },
    Plain { content: String },
}

/// parameters for getting a crdt diff
#[record(params)]
#[derive(Default)]
pub struct DocumentCrdtDiffParams {
    /// yrs state vector
    ///
    /// if omitted, returns the full document state.
    pub sv: Option<DocumentStateVector>,
}

#[record]
pub struct DocumentMediaAttach {
    pub media_id: MediaId,
}

/// channel metadata for a prose document channel
#[record]
pub struct ChannelDocument {
    pub repo_id: RepoId,
    pub default_bookmark_id: BookmarkId,
    pub default_document_id: DocumentId,

    /// whether this document is a draft
    ///
    /// drafts aren't shown publicly, and can only be seen by the user who created it.
    pub draft: bool,

    /// populated if this is archived
    ///
    /// hide this document in listings by default, and show a warning/notice banner on top.
    pub archived: Option<DocumentArchived>,

    /// whether this document is a reusable template
    pub template: bool,

    /// custom url path to put this at
    #[schema(required = false, max_length = 64)]
    #[validate(length(max = 64))]
    pub slug: Option<String>,

    /// if this document has been published
    pub published: Option<DocumentPublished>,
}

/// info about an archived document
#[record]
pub struct DocumentArchived {
    pub archived_at: Time,
    pub reason: Option<String>,
}

/// info about when a document was published
#[record]
pub struct DocumentPublished {
    /// when this document was published
    pub time: Time,

    /// the bookmark or change of the document that was published
    pub revision: BookmarkSource,

    /// published but doesnt show up in any search results
    #[serde(default)]
    pub unlisted: bool,
}

/// channel metadata for a wiki
#[record]
pub struct Wiki {
    /// whether to allow indexing by search engines
    #[serde(default)]
    pub allow_indexing: bool,

    /// the id of the document that should be used as the main/home/index page
    pub page_index: Option<ChannelId>,

    /// the id of the document that should be used as the 404/not found page
    pub page_notfound: Option<ChannelId>,
}

#[record]
#[derive(PartialEq, Eq)]
pub struct DocumentPatch {
    pub draft: Option<bool>,
    pub template: Option<bool>,
    #[serde(default, deserialize_with = "some_option")]
    pub archived: Option<Option<DocumentArchivedPatch>>,
    #[serde(default, deserialize_with = "some_option")]
    pub slug: Option<Option<String>>,
    #[serde(default, deserialize_with = "some_option")]
    pub published: Option<Option<DocumentPublishedPatch>>,
}

#[record]
#[derive(PartialEq, Eq)]
pub struct DocumentArchivedPatch {
    #[serde(default, deserialize_with = "some_option")]
    pub reason: Option<Option<String>>,
}

#[record]
#[derive(PartialEq, Eq)]
pub struct DocumentPublishedPatch {
    pub revision: Option<BookmarkSource>,
    #[serde(default)]
    pub unlisted: Option<bool>,
}

#[record]
#[derive(PartialEq, Eq)]
pub struct WikiPatch {
    pub allow_indexing: Option<bool>,

    #[serde(default, deserialize_with = "some_option")]
    pub page_index: Option<Option<ChannelId>>,

    #[serde(default, deserialize_with = "some_option")]
    pub page_notfound: Option<Option<ChannelId>>,
}

#[record(params)]
#[derive(Default)]
pub struct WikiGraphQuery {
    /// maximum number of documents to return
    pub limit: u16,

    /// feature/center on this document
    pub document_id: Option<ChannelId>,
}

#[record]
pub struct WikiGraph {
    pub links: Vec<(ChannelId, ChannelId)>,
    pub documents: Vec<WikiGraphDocument>,
}

#[record]
pub struct WikiGraphDocument {
    pub id: ChannelId,
    pub title: String,
    pub weight: u64,
}

// ===== Impls =====

impl Diff for DocumentArchivedPatch {
    type Target = DocumentArchived;

    fn changes(&self, other: &Self::Target) -> bool {
        if let Some(ref val) = self.reason {
            if val != &other.reason {
                return true;
            }
        }
        false
    }

    fn apply(self, mut other: Self::Target) -> Self::Target {
        if let Some(val) = self.reason {
            other.reason = val;
        }
        other
    }
}

impl Diff for DocumentPublishedPatch {
    type Target = DocumentPublished;

    fn changes(&self, other: &Self::Target) -> bool {
        if let Some(ref val) = self.revision {
            if val != &other.revision {
                return true;
            }
        }
        if let Some(val) = self.unlisted {
            if val != other.unlisted {
                return true;
            }
        }
        false
    }

    fn apply(self, mut other: Self::Target) -> Self::Target {
        if let Some(val) = self.revision {
            other.revision = val;
        }
        other.unlisted = self.unlisted.unwrap_or(other.unlisted);
        other
    }
}

impl Diff for DocumentPatch {
    type Target = ChannelDocument;

    fn changes(&self, other: &Self::Target) -> bool {
        if let Some(val) = self.draft {
            if val != other.draft {
                return true;
            }
        }
        if let Some(val) = self.template {
            if val != other.template {
                return true;
            }
        }
        if let Some(ref val) = self.slug {
            if val != &other.slug {
                return true;
            }
        }
        if match (&self.archived, &other.archived) {
            (None, _) => false,
            (Some(None), None) => false,
            (Some(None), Some(_)) => true,
            (Some(Some(a)), Some(b)) => a.changes(b),
            (Some(Some(_)), None) => true,
        } {
            return true;
        }
        if match (&self.published, &other.published) {
            (None, _) => false,
            (Some(None), None) => false,
            (Some(None), Some(_)) => true,
            (Some(Some(a)), Some(b)) => a.changes(b),
            (Some(Some(_)), None) => true,
        } {
            return true;
        }
        false
    }

    fn apply(self, mut other: Self::Target) -> Self::Target {
        if let Some(val) = self.draft {
            other.draft = val;
        }
        if let Some(val) = self.template {
            other.template = val;
        }
        if let Some(val) = self.slug {
            other.slug = val;
        }
        if let Some(Some(patch)) = self.archived {
            if let Some(orig) = other.archived {
                other.archived = Some(patch.apply(orig));
            }
        }
        if let Some(Some(patch)) = self.published {
            if let Some(orig) = other.published {
                other.published = Some(patch.apply(orig));
            }
        }
        other
    }
}

impl Diff for WikiPatch {
    type Target = Wiki;

    fn changes(&self, other: &Self::Target) -> bool {
        if let Some(val) = self.allow_indexing {
            if val != other.allow_indexing {
                return true;
            }
        }
        if let Some(ref val) = self.page_index {
            if val != &other.page_index {
                return true;
            }
        }
        if let Some(ref val) = self.page_notfound {
            if val != &other.page_notfound {
                return true;
            }
        }
        false
    }

    fn apply(self, mut other: Self::Target) -> Self::Target {
        if let Some(val) = self.allow_indexing {
            other.allow_indexing = val;
        }
        if let Some(val) = self.page_index {
            other.page_index = val;
        }
        if let Some(val) = self.page_notfound {
            other.page_notfound = val;
        }
        other
    }
}

export_models!(
    Document,
    DocumentKind,
    DocumentContent,
    DocumentContentPut,
    DocumentCrdtDiffParams,
    DocumentMediaAttach,
    ChannelDocument,
    DocumentArchived,
    DocumentPublished,
    Wiki,
    DocumentPatch,
    DocumentArchivedPatch,
    DocumentPublishedPatch,
    WikiPatch,
    WikiGraphQuery,
    WikiGraph,
    WikiGraphDocument,
    use crdt,
    use serialized,
);
