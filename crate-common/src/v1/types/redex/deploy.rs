use lamprey_macros::record;

use crate::util::registry::export_models;
use crate::v1::types::misc::Time;
use crate::v1::types::redex::metadata::RedexMetadata;
use crate::v1::types::redex::{RedexFormat, RedexHandler, RedexStatus};
use crate::v1::types::{BookmarkId, ChangeId, DeployId, RedexId, UserId};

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

/// source for creating a deploy
#[record]
#[serde(tag = "type")]
#[derive(Copy, PartialEq, Eq)]
pub enum DeploySource {
    Bookmark { bookmark_id: BookmarkId },
    Change { change_id: ChangeId },
    Deploy { deploy_id: DeployId },
}

/// request body for deploying a redex
#[record]
pub struct DeployCreate {
    /// bookmark, immutable change, or prior deploy to deploy (defaults to `default_bookmark_id`)
    pub source: Option<DeploySource>,

    /// whether to process extraction asynchronously
    #[serde(default)]
    pub process_async: bool,
}

/// query parameters for deleting a deploy
#[record(params)]
#[derive(Copy, Default, PartialEq, Eq)]
pub struct DeployDeleteQuery {
    /// forcibly stop running evals belonging to this deploy
    #[serde(default)]
    pub force: bool,
}

export_models!(Deploy, DeployCreate, DeployDeleteQuery, DeploySource);
