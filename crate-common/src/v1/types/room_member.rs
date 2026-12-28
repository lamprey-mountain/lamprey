use lamprey_macros::record;

use super::{RoleId, RoomId, User, UserId};

use crate::v1::types::{
    InviteCode,
    util::{Diff, Time},
};

use crate::util::registry::export_models;

#[cfg(feature = "serde")]
use crate::v1::types::util::{deserialize_sorted, deserialize_sorted_option, some_option};

// TODO: move to utils
fn bool_true() -> bool {
    true
}

/// a member in a room
#[record]
pub struct RoomMember {
    pub user_id: UserId,
    pub room_id: RoomId,
    // TODO: split out everything below into RoomMemberInfo? (or some better name)
    /// When this member joined the room
    pub joined_at: Time,

    /// aka nickname
    // TODO: rename to `nick`
    pub override_name: Option<String>,

    /// like nickname, but for your description/bio/about
    // TODO: remove. maybe replace with a room-specific "about me" without overriding your main bio/about me?
    pub override_description: Option<String>,
    // TODO: override_avatar
    // TODO: override_banner
    /// the roles that this member has
    #[serde(deserialize_with = "deserialize_sorted")]
    pub roles: Vec<RoleId>,

    /// how this member joined the room, moderator only. is None if the origin is unknown.
    // TODO: box
    pub origin: Option<RoomMemberOrigin>,

    /// whether this user is muted by a moderator
    pub mute: bool,

    /// whether this user is deafened by a moderator
    pub deaf: bool,

    /// temporarily prevent a member from communicating
    pub timeout_until: Option<Time>,
    // pub timeout: Option<Timeout>,
    /// whether this user is quarantined by automod
    pub quarantined: bool,
}

/// a room member's timeout
#[record]
#[derive(Default, PartialEq, Eq)]
pub struct Timeout {
    /// when this timeout expires
    pub expires_at: Option<Time>,

    /// moderator only reason for why this timeout exists
    ///
    /// same as the audit log reason
    pub reason: Option<String>,
}

#[record]
#[derive(Default)]
pub struct RoomMemberPut {
    #[schema(required = false, min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    pub override_name: Option<String>,

    #[schema(required = false, min_length = 1, max_length = 8192)]
    #[validate(length(min = 1, max = 8192))]
    pub override_description: Option<String>,
    // pub override_avatar: Option<String>,
    // maybe flair: Option<String> as a short bit of extra text by the name
    /// whether this user is muted by a moderator
    pub mute: bool,

    /// whether this user is deafened by a moderator
    pub deaf: bool,

    /// the roles that this member has
    #[serde(deserialize_with = "deserialize_sorted")]
    pub roles: Vec<RoleId>,

    /// temporarily prevent a member from communicating
    pub timeout_until: Option<Time>,
}

#[record]
#[derive(Default, Diff)]
#[diff(target = "RoomMember")]
pub struct RoomMemberUpdate {
    #[schema(min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub override_name: Option<Option<String>>,

    // NOTE: maybe i don't want to let moderators update this?
    // NOTE: it might also be useful to be able to have "shared notes" for
    // moderators, but idk if it should be here or somewhere else
    #[schema(min_length = 1, max_length = 8192)]
    #[validate(length(min = 1, max = 8192))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub override_description: Option<Option<String>>,

    /// whether this user is muted by a moderator
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,

    /// whether this user is deafened by a moderator
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deaf: Option<bool>,

    /// the roles that this member has
    #[serde(
        default,
        deserialize_with = "deserialize_sorted_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub roles: Option<Vec<RoleId>>,

    /// temporarily prevent a member from communicating
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub timeout_until: Option<Option<Time>>,
    // TODO: room member timeout_for
    // /// timeout for server time + this in milliseconds
    // ///
    // /// does nothing if the member is already timed out for longer than this would time them out for
    // ///
    // /// incompatible with timeout_until
    // pub timeout_for: Option<u64>,
}

#[record]
#[derive(PartialEq, Eq)]
#[serde(tag = "type")]
pub enum RoomMemberOrigin {
    /// joined via invite
    Invite {
        /// the invite code they joined with
        code: InviteCode,

        /// the user who created the invite
        inviter: UserId,
    },

    /// this is a bot that was installed
    BotInstall {
        /// the user who installed this bot
        user_id: UserId,
    },

    /// this is a puppet user and was added by a bridge
    Bridged {
        /// the bridge that owns this puppet
        bridge_id: UserId,
    },

    /// this is the room creator
    Creator,

    /// Upgraded from group dm
    GdmUpgrade,

    /// User joined public room directly
    PublicJoin,
}

// TODO: move prune types to a separate module
/// Room member prune
#[record]
pub struct PruneBegin {
    /// include users with these roles
    #[serde(default)]
    pub include_roles: Vec<RoleId>,

    /// prune users inactive for this many days
    #[validate(range(min = 1, max = 90))]
    pub days: u8,

    /// whether to return the number of pruned users in the response
    // endpoint 202 accepted if false, 200 ok if true
    #[serde(default = "bool_true")]
    pub calculate_total: bool,

    /// whether to actually prune or to
    #[serde(default = "bool_true")]
    pub dry_run: bool,
}

/// response for PruneBegin
#[record]
pub struct PruneResponse {
    /// number of pruned users
    pub pruned: u64,
}

#[record]
#[derive(PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::IntoParams))]
pub struct RoomMemberSearch {
    pub query: String,
    #[validate(range(min = 1, max = 100))]
    pub limit: Option<u16>,
}

#[record]
pub struct RoomMemberSearchResponse {
    pub room_members: Vec<RoomMember>,
    pub users: Vec<User>,
}

/// Query parameters for room member delete
#[record]
#[derive(Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::IntoParams))]
pub struct RoomMemberDeleteQuery {
    pub soft: bool,
}

impl RoomMember {
    /// remove fields that only moderators should see
    pub fn strip_private(&mut self) {
        self.origin = None;
    }

    pub fn apply_patch(&mut self, patch: RoomMemberUpdate) {
        if let Some(override_name) = patch.override_name {
            self.override_name = override_name;
        }
        if let Some(override_description) = patch.override_description {
            self.override_description = override_description;
        }
        if let Some(mute) = patch.mute {
            self.mute = mute;
        }
        if let Some(deaf) = patch.deaf {
            self.deaf = deaf;
        }
        if let Some(roles) = patch.roles {
            self.roles = roles;
        }
        if let Some(timeout_until) = patch.timeout_until {
            self.timeout_until = timeout_until;
        }
    }

    pub fn apply_put(&mut self, put: RoomMemberPut) {
        self.override_name = put.override_name;
        self.override_description = put.override_description;
        self.mute = put.mute;
        self.deaf = put.deaf;
        self.roles = put.roles;
        self.timeout_until = put.timeout_until;
    }
}

// TEMP: compat
pub use crate::v1::types::room_ban::*;

export_models!(
    RoomMember,
    RoomMemberPut,
    RoomMemberUpdate,
    RoomMemberOrigin,
    RoomMemberSearch,
    RoomMemberSearchResponse,
    RoomMemberDeleteQuery,
    Timeout,
    PruneBegin,
    PruneResponse,
);

#[cfg(all(test, feature = "serde"))]
#[test]
fn nickname_only_patch_distinguishes_omission_from_removal() {
    use serde_json::{json, to_value};

    let mut patch = RoomMemberUpdate::default();
    assert_eq!(to_value(&patch).unwrap(), json!({}));
    patch.override_name = Some(Some("fishko".into()));
    assert_eq!(to_value(&patch).unwrap(), json!({"override_name": "fishko"}));
    patch.override_name = Some(None);
    let body = to_value(&patch).unwrap();
    assert_eq!(body, json!({"override_name": null}));
    let decoded: RoomMemberUpdate = serde_json::from_value(body).unwrap();
    assert_eq!(decoded.override_name, Some(None));
    assert!(decoded.override_description.is_none());
    assert!(decoded.timeout_until.is_none());
}
