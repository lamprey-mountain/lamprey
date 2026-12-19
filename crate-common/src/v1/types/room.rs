use lamprey_macros::record;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(feature = "utoipa")]
use utoipa::ToSchema;

use crate::util::registry::export_models;
use crate::v1::types::{
    ChannelId, MediaId, Permission, RoomMember, UserId,
    error::{ApiError, ApiResult, ErrorCode},
    federation::Remote,
    notifications::preferences::NotifsRoom,
    preferences::PreferencesRoom,
    util::Diff,
};

#[cfg(feature = "serde")]
use crate::v1::types::util::some_option;

use super::{ids::RoomId, util::Time};

/// A room is a collection of members and acls in the form of roles. Each room
/// has an audit log to log administrative actions.
///
/// Default rooms, which most people are concerned with, contain threads, emoji,
/// and so on for instant messaging.
// chose this name arbitrarily, maybe should be renamed to something else.
// discord uses "guild", maybe if i do domain-name-per-room "zone" could work...
#[record]
pub struct Room {
    /// A unique identifier for this room
    pub id: RoomId,

    /// A monotonically increasing id that is updated every time this room is modified.
    pub version_id: Uuid,

    /// The owner of this room. Owners have full admin permissions which cannot be revoked.
    ///
    /// This almost always exists, but for legacy rooms may be null
    pub owner_id: Option<UserId>,

    #[schema(min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    pub name: String,

    #[schema(required = false, min_length = 1, max_length = 8192)]
    #[validate(length(min = 1, max = 8192))]
    pub description: Option<String>,

    pub icon: Option<MediaId>,

    #[schema(required = false)]
    pub banner: Option<MediaId>,

    #[serde(rename = "type")]
    pub room_type: RoomType,

    /// number of people in this room
    pub member_count: u64,

    /// number of people who are online in this room
    pub online_count: u64,

    /// number of active channels
    #[deprecated]
    pub channel_count: u64,

    /// number of emojis in room
    pub emoji_count: u64,

    // rooms can't be outright deleted, but some people might want to "clean up"
    // or "close" old rooms. archiving could be a good way to do that.
    pub archived_at: Option<Time>,

    /// anyone can view and join
    pub public: bool,

    pub deleted_at: Option<Time>,

    /// where member join messages will be sent
    pub welcome_channel_id: Option<ChannelId>,

    /// whether this room is read-only. permissions for all room members (including owner) will be masked to View and ViewAuditLog, similar to timing out a single user.
    pub quarantined: bool,
    pub preferences: Option<PreferencesRoom>,

    /// security configuration for this room
    pub security: RoomSecurity,

    /// automatically move afk people to this channel
    pub afk_channel_id: Option<ChannelId>,

    /// how long to wait before moving idle people to the afk channel, in milliseconds
    pub afk_channel_timeout: u64,

    /// if set, invites to this room cannot be used until this time has passed
    pub invites_paused_until: Option<Time>,

    /// features enabled for this room
    pub features: RoomFeatures,

    pub remote: Option<Remote<RoomId>>,
}

impl Room {
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    pub fn is_removed(&self) -> bool {
        self.deleted_at.is_some()
    }
}

#[record]
#[derive(Copy, PartialEq, Eq, Default)]
pub struct RoomSecurity {
    /// mfa must be enabled to access certain endpoints
    ///
    /// you don't need to do any ritual before accessing the endpoints aside
    /// from having multifactor authentication of any kind enabled.
    ///
    /// currently the only method of mfa available is totp
    pub require_mfa: bool,

    /// sudo mode must be active to access certain endpoints
    pub require_sudo: bool,
}

// NOTE: may be removed later, i dont see that much of a reason for this
/// a minimal preview of a room
#[record]
pub struct RoomPreview {
    pub id: RoomId,

    #[schema(min_length = 1, max_length = 64)]
    pub name: String,

    #[schema(required = false, min_length = 1, max_length = 8192)]
    pub description: Option<String>,

    pub icon: Option<MediaId>,

    #[schema(required = false)]
    pub banner: Option<MediaId>,

    /// number of people in this room
    pub member_count: u64,

    /// number of people who are online in this room
    pub online_count: u64,
    // TODO(?): room_type, channel_count, emoji_count, features, remote
}

/// User-specific room data
#[record]
pub struct RoomPrivate {
    pub notifications: NotifsRoom,

    /// resolved notifications for you
    pub permissions: Vec<Permission>,
    // TODO(?): room_member?
}

/// a list of rooms, along with the auth user's member object for each room
#[record]
pub struct RoomList {
    pub rooms: Vec<Room>,
    pub members: Vec<RoomMember>,
}

/// Data required to create a room
#[record]
#[derive(PartialEq, Eq)]
pub struct RoomCreate {
    #[schema(min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    pub name: String,

    #[schema(required = false, min_length = 1, max_length = 8192)]
    #[validate(length(min = 1, max = 8192))]
    pub description: Option<String>,

    pub icon: Option<MediaId>,

    #[schema(required = false)]
    pub banner: Option<MediaId>,

    pub public: Option<bool>,
    // /// the template to create this room from
    // pub snapshot: Option<RoomTemplateSnapshot>,
}

/// An update to a room
#[record]
#[derive(PartialEq, Eq, Default, Diff)]
pub struct RoomPatch {
    // TODO: make this some_option
    #[schema(min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    pub name: Option<String>,

    #[schema(required = false, min_length = 1, max_length = 8192)]
    #[validate(length(min = 1, max = 8192))]
    #[serde(default, deserialize_with = "some_option")]
    pub description: Option<Option<String>>,

    #[serde(default, deserialize_with = "some_option")]
    pub icon: Option<Option<MediaId>>,
    #[serde(default, deserialize_with = "some_option")]
    pub banner: Option<Option<MediaId>>,
    pub public: Option<bool>,

    /// where member join messages will be sent
    pub welcome_channel_id: Option<Option<ChannelId>>,
    /// automatically move afk people to this channel
    pub afk_channel_id: Option<Option<ChannelId>>,
    /// how long to wait before moving idle people to the afk channel, in milliseconds
    pub afk_channel_timeout: Option<u64>,
    /// if set, invites to this room cannot be used until this time has passed
    #[serde(default, deserialize_with = "some_option")]
    pub invites_paused_until: Option<Option<Time>>,
}

#[record]
pub struct RoomSecurityUpdate {
    pub require_mfa: Option<bool>,
    pub require_sudo: Option<bool>,
}

#[record]
#[derive(Default, Copy, PartialEq, Eq)]
pub enum RoomType {
    /// the default generic room type
    #[default]
    Default,

    /// server pseudo room
    Server,

    /// emoji pack room
    // TODO: rename to Pack
    Emoji,
    // NOTE: maybe make room templates their own room type?
    // /// template room
    // Template,
}

/// features enabled for this room
#[record]
#[derive(Copy, PartialEq, Eq, strum::EnumString, strum::Display)]
pub enum RoomFeature {
    /// can create and use script channels
    Scripts,

    /// can use experimental automod system
    Automod,

    /// can use experimental documents/wikis
    Documents,

    /// can create vanity invite codes
    Vanity,

    /// llm-based features
    ///
    /// - automatic title generation for threads
    /// - automatic summary generation for threads
    Llm,

    /// Allow all redexes in this room to use privileged APIs such as outbound fetch.
    /// Only a server administrator can change this feature.
    RedexTrusted,
    // /// can set discoverable
    // Discoverable,
}

// TODO: impl default (make default room features configurable?)
// TODO: impl bitflags version
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct RoomFeatures(pub Vec<RoomFeature>);

#[record]
#[derive(PartialEq, Eq)]
pub struct TransferOwnership {
    pub owner_id: UserId,
}

impl RoomType {
    /// whether channels can be manually created or removed
    pub fn are_channels_manageable(&self) -> bool {
        matches!(self, RoomType::Default)
    }

    /// whether members can be manually managed (added, removed, etc)
    pub fn are_members_manageable(&self) -> bool {
        matches!(self, RoomType::Default | RoomType::Emoji)
    }

    /// whether custom emoji can be manually created or removed
    pub fn has_emoji(&self) -> bool {
        matches!(self, RoomType::Default | RoomType::Emoji)
    }

    pub fn ensure_channels_manageable(&self) -> ApiResult<()> {
        if self.are_channels_manageable() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::RoomTypeNoChannels))
        }
    }

    pub fn ensure_members_manageable(&self) -> ApiResult<()> {
        if self.are_members_manageable() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::RoomTypeNoChannels))
        }
    }
}

impl RoomFeature {
    /// Whether this feature requires Admin on the server room, even to disable it.
    pub fn requires_server_admin(&self) -> bool {
        matches!(self, RoomFeature::RedexTrusted)
    }

    /// Whether server RoomManage alone can enable or disable this feature.
    pub fn can_server_operators_enable(&self) -> bool {
        !self.requires_server_admin()
    }

    /// whether room admins can enable/disable this feature
    pub fn can_room_admins_enable(&self) -> bool {
        matches!(self, RoomFeature::Automod | RoomFeature::Documents)
    }

    /// whether room editors can enable/disable this feature
    ///
    /// corresponds to Permission::RoomEdit
    pub fn can_room_editors_enable(&self) -> bool {
        false
    }
}

impl RoomFeatures {
    pub fn new(features: Vec<RoomFeature>) -> Self {
        Self(features)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

// TODO: move
pub use super::search::RoomSearchRequest as SearchRooms;

export_models!(
    Room,
    RoomSecurity,
    RoomPreview,
    RoomPrivate,
    RoomCreate,
    RoomPatch,
    RoomSecurityUpdate,
    RoomType,
    RoomFeature,
    RoomFeatures,
    RoomList,
    TransferOwnership,
);
