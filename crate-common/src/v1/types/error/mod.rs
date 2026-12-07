//! api errors

mod codes;
mod http_conversions;

use lamprey_macros::record;
use thiserror::Error;

use crate::util::registry::export_models;
use crate::v1::types::{
    Permission, application::Scope, redex::error::RedexError, repo::MergeConflict,
};

pub type ApiResult<T> = Result<T, ApiError>;

pub use codes::ErrorCode;

/// an error that may be returned from the api
#[record]
pub struct ApiError {
    /// human readable error message
    pub message: String,

    /// error code
    pub code: ErrorCode,

    /// errors in the request body
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ErrorField>,

    /// required room permissions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_permissions: Vec<Permission>,

    /// required server permissions
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_permissions_server: Vec<Permission>,

    /// missing oauth scopes that are required
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_scopes: Vec<Scope>,

    /// unacknowledged warnings
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Warning>,

    /// moderator-set message for automod
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automod_message: Option<String>,

    /// ratelimit that you ran into
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ratelimit: Option<Ratelimit>,

    /// errors with your script
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script: Vec<RedexError>,

    /// merge or sync conflicts in a repo
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<MergeConflict>,
}

/// warnings that require forcing
///
/// generally, this means you must pass ?force=true in the url. if you like to
/// live life on the edge, you can always pass ?force.
// maybe require header instead? `X-Force: Warning1, Warning2`
#[record]
pub enum Warning {
    /// this role is applied to one or more room member
    RoleNotEmpty,

    /// this tag is applied to one or more post
    TagNotEmpty,
    // this will revoke view access to existing thread members
    // this will revoke view access to existing rsvpers
    // this will remove all permission overwrites and sync access with parent channel
}

/// an error that may be returned from the sync websocket
#[record]
#[derive(Copy, Error, PartialEq, Eq)]
pub enum SyncErrorCode {
    /// invalid sequence number (connection may be too old)
    #[error("invalid sequence number (connection may be too old)")]
    InvalidSeq,

    /// connection expired and can no longer be resumed. start a new connection.
    #[error("connection expired")]
    ConnectionExpired,

    /// you were sent a `Ping` but didn't respond with a `Pong` in time
    #[error("you were sent a `Ping` but didn't respond with a `Pong` in time")]
    Timeout,

    /// you didn't authenticate in time
    #[error("you didn't authenticate in time")]
    AuthTimeout,

    /// you tried to do something that you can't do
    #[error("you tried to do something that you can't do")]
    Unauthorized,

    /// you tried to do something before sending a `Hello` or `Resume`
    #[error("you tried to do something before sending a `Hello` or `Resume`")]
    Unauthenticated,

    /// you tried to send a `Hello` or `Resume` but were already authenticated
    #[error("you tried to send a `Hello` or `Resume` but were already authenticated")]
    AlreadyAuthenticated,

    /// the token sent in `Hello` or `Resume` is invalid
    #[error("the token sent in `Hello` or `Resume` is invalid")]
    AuthFailure,

    /// you sent invalid data that i couldn't decode
    ///
    /// make sure you're encoding payloads correctly, eg. for uncompressed websocket utf-8 json in a text frame
    #[error("invalid data")]
    InvalidData,

    /// the message you are trying to send is too big
    #[error("too big")]
    TooBig,
    // TODO: shard errors
    // TODO: webhook transport errors
}

/// a field that has an error
#[record]
pub struct ErrorField {
    /// path to this field inside the request object
    pub key: Vec<String>,

    /// human readable error message
    // TODO: remove this, generate from `ty`?
    // re-add { message: String } to ErrorFieldType::Other
    pub message: String,

    #[serde(flatten)]
    pub ty: ErrorFieldType,
}

/// the type of error in the field
#[record]
#[serde(rename = "type")]
pub enum ErrorFieldType {
    /// this field was required but not specified
    Required,

    /// the specified number is out of range
    // NOTE: should these be usize?
    Range { min: Option<u64>, max: Option<u64> },

    /// the specified string or array length is out of range
    // NOTE: should these be usize?
    Length { min: Option<u64>, max: Option<u64> },

    /// the incorrect type was passed
    Type { got: String, expected: String },

    /// some other validation error
    Other,
}

#[record]
pub struct Ratelimit {
    /// how many seconds to wait until retrying
    pub retry_after: f64,

    /// opaque identifier for the bucket that was hit
    pub bucket: String,

    /// maximum number of requests allowed in this bucket
    pub limit: u32,

    /// number of requests remaining in this bucket
    pub remaining: u32,

    /// what this bucket is scoped to
    pub scope: RatelimitScope,
}

/// what a ratelimit bucket is scoped to
#[record]
#[derive(Copy, PartialEq, Eq, strum::AsRefStr, strum::Display, strum::EnumString)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum RatelimitScope {
    /// server-wide
    Global,

    /// shared between users, eg. per ip address
    Shared,

    /// per user
    User,

    /// per session
    Session,
}

impl ErrorFieldType {
    /// construct a `ErrorFieldType::Length`
    pub fn length(min: u64, max: u64) -> Self {
        Self::Length {
            min: Some(min),
            max: Some(max),
        }
    }
}

impl ApiError {
    // TODO: pub fn with_message<S: Into<String>>(code: ErrorCode, message: S) -> Self {
    #[inline]
    pub fn with_message(code: ErrorCode, message: String) -> Self {
        Self {
            message,
            ..Self::from_code(code)
        }
    }

    #[inline]
    pub fn from_code(code: ErrorCode) -> Self {
        Self {
            message: code.to_string(),
            code,
            fields: vec![],
            required_permissions: vec![],
            required_permissions_server: vec![],
            required_scopes: vec![],
            warnings: vec![],
            automod_message: None,
            ratelimit: None,
            script: vec![],
            conflicts: vec![],
        }
    }

    /// prefix all fields with a path for nested validation
    pub fn nested(self, path: &[String]) -> Self {
        Self {
            fields: self
                .fields
                .into_iter()
                .map(|mut err| {
                    let mut key = path.to_vec();
                    key.extend(err.key);
                    err.key = key;
                    err
                })
                .collect(),
            ..self
        }
    }
}

impl From<ErrorCode> for ApiError {
    fn from(value: ErrorCode) -> Self {
        Self::from_code(value)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ApiError {}

impl SyncErrorCode {
    /// get the websocket close code for this error
    pub fn code(&self) -> u16 {
        match self {
            SyncErrorCode::InvalidData => 1007,
            SyncErrorCode::TooBig => 1009,
            SyncErrorCode::ConnectionExpired => 4009,
            SyncErrorCode::Unauthorized => 3003,
            SyncErrorCode::Unauthenticated => 3000,
            SyncErrorCode::Timeout => 3008,
            SyncErrorCode::AuthTimeout => 4003,
            SyncErrorCode::AuthFailure => 4004,
            SyncErrorCode::AlreadyAuthenticated => 4005,
            SyncErrorCode::InvalidSeq => 4007,
        }
    }

    /// whether the server will disconnect
    #[inline]
    pub fn will_disconnect(&self) -> bool {
        matches!(self, Self::TooBig | Self::InvalidData | Self::Timeout) || !self.can_resume()
    }

    /// whether the client can resume
    ///
    /// if false, the client has to start over again
    #[inline]
    pub fn can_resume(&self) -> bool {
        !matches!(self, Self::InvalidSeq | Self::ConnectionExpired)
    }
}

export_models!(
    ApiError,
    Warning,
    SyncErrorCode,
    ErrorField,
    ErrorFieldType,
    Ratelimit,
    RatelimitScope,
    use codes,
);
