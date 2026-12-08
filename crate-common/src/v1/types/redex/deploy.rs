use lamprey_macros::record;

use crate::util::registry::export_models;
use crate::v1::types::misc::Time;
use crate::v1::types::redex::metadata::RedexMetadata;
use crate::v1::types::redex::{RedexFormat, RedexHandler, RedexStatus};
use crate::v1::types::repo::BookmarkSource;
use crate::v1::types::{ChangeId, DeployId, RedexId, UserId};

/// an immutable deployment of a redex pinned to a specific repo change
#[record]
pub struct Deploy {
    pub id: DeployId,
    pub redex_id: RedexId,

    /// immutable repo change pinned by this deploy
    pub change_id: ChangeId,
    pub format: RedexFormat,
    pub metadata: RedexMetadata,
    pub status: RedexStatus,
    pub handlers: Vec<RedexHandler>,
    pub creator_id: UserId,
    pub created_at: Time,
    pub deleted_at: Option<Time>,
}

/// request body for deploying a redex
#[record]
pub struct DeployCreate {
    /// bookmark or immutable change to deploy (defaults to `default_bookmark_id`)
    pub source: Option<BookmarkSource>,

    /// whether to process extraction asynchronously
    #[serde(default)]
    pub process_async: bool,
}

export_models!(Deploy, DeployCreate);
