use lamprey_macros::record;

use crate::util::registry::export_models;
use crate::v1::types::misc::Time;
use crate::v1::types::redex::Deploy;
use crate::v1::types::repo::FileCreate;
use crate::v1::types::{BookmarkId, ChannelId, RedexId, RepoId, UserId};

/// some code that can run
#[record]
pub struct Redex {
    pub id: RedexId,

    /// a short lowercase identifier
    ///
    /// used for this redex's http subdomain
    pub shortname: String,

    pub channel_id: ChannelId,
    pub repo_id: RepoId,
    pub default_bookmark_id: BookmarkId,
    pub format: RedexFormat,
    pub creator_id: UserId,
    pub created_at: Time,
    pub deleted_at: Option<Time>,
    pub latest_deploy: Option<Deploy>,

    /// the capabilities that were granted to this redex
    pub permissions: Vec<RedexPermission>,

    /// detected inputs for this script
    pub handlers: Vec<RedexHandler>,
    // TODO: pub signatures: Vec<ScriptSignature>,
    // TODO: autoupdate info: fetch error, error count, retry update at
}

/// validation and deployment status of a redex deploy
#[record]
#[serde(tag = "type")]
#[derive(PartialEq, Eq, strum::IntoStaticStr)]
pub enum RedexStatus {
    /// this deploy is being processed and validated
    Processing,

    /// this deploy is runnable
    Valid,

    /// this deploy failed validation or extraction
    Invalid { code: String, message: String },
}

/// the format of a redex
// TODO: rename to RedexLanguage
#[record]
#[derive(Copy, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
pub enum RedexFormat {
    /// javascript via quickjs
    ///
    /// uses [rquickjs](https://lib.rs/crates/rquickjs) bindings
    // may use v8 isolates in the future
    Javascript,

    /// webassembly script (either wasm or wat)
    ///
    /// uses [wasmtime](https://lib.rs/crates/wasmtime) bindings
    Webassembly,
}

/// request body for creating a new redex
#[record]
pub struct RedexCreate {
    pub format: RedexFormat,

    /// optional initial files to populate the default bookmark with
    ///
    /// if non-empty, an initial deploy is automatically created.
    #[serde(default)]
    pub files: Vec<FileCreate>,
}

/// request body for updating a redex
#[record]
pub struct RedexUpdate {
    pub format: Option<RedexFormat>,
}

/// the valid inputs to this script
#[record]
pub struct RedexHandler {
    /// unique identifier for this input
    pub id: String,

    /// human readable label
    pub label: String,

    #[serde(flatten)]
    pub ty: RedexHandlerType,

    /// the capabilities this script wants
    pub capibilities: Vec<RedexCapability>,
}

#[record]
#[serde(tag = "type")]
#[derive(strum::IntoStaticStr)]
pub enum RedexHandlerType {
    /// a manual trigger/button
    Manual,

    /// an http server
    Http,

    /// an api event (MessageSync)
    Event,
}

/// a capability this script requires
///
/// can also be viewed as an effect that running this script may cause
///
/// logging is considered pure
#[record]
#[serde(tag = "type")]
pub enum RedexCapability {
    /// can spawn new runs
    RunSpawn,

    /// can manage all runs
    RunManage,

    /// can do http requests over the network
    Http {
        /// the hosts to allow http requests to
        ///
        /// if None, allow requests to all hosts
        #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
        allow: Option<Vec<String>>,
    },

    /// can store things in persistent storage
    Storage,

    /// can access environment secrets
    Secrets {
        /// the secrets to allow access to
        ///
        /// if None, allow requests to all secrets
        #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
        allow: Option<Vec<String>>,
    },
}

/// a permission granted to this redex
#[record]
pub struct RedexPermission {
    pub capability: RedexCapability,
    pub grant: RedexPermissionGrant,
}

#[record]
#[derive(Default)]
pub enum RedexPermissionGrant {
    Allow,
    Deny,

    #[default]
    Prompt,
}

/// a redex signature
// probably use ed25519, copy federation
#[record]
pub struct RedexSignature {
    pub signature: String,
    // key, ids, etc
}

impl RedexFormat {
    pub fn as_str(&self) -> &'static str {
        self.into()
    }
}

export_models!(
    Redex,
    RedexStatus,
    RedexFormat,
    RedexCreate,
    RedexUpdate,
    RedexHandler,
    RedexHandlerType,
    RedexCapability,
    RedexPermission,
    RedexPermissionGrant,
    RedexSignature,
);
