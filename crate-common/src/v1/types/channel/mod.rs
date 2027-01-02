use lamprey_macros::record;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "utoipa")]
use utoipa::{IntoParams, ToSchema};

#[cfg(feature = "validator")]
use validator::Validate;

use crate::util::registry::export_models;
use crate::v1::types::error::{ApiError, ErrorCode};
use crate::v1::types::federation::Remote;
use crate::v1::types::preferences::PreferencesChannel;
use crate::v1::types::util::Time;
use crate::v1::types::{ChannelVerId, PermissionOverwrite, util::Diff};
use crate::v1::types::{
    MediaId, MessageCreate, MessageId, MessageVerId, RoleId, TagId, ThreadMember, User,
};

#[cfg(feature = "serde")]
use crate::v1::types::util::some_option;

use super::ChannelId;

use super::calendar::{Calendar, CalendarPatch};
use super::document::{ChannelDocument, DocumentPatch, Wiki, WikiPatch};
use super::{RoomId, UserId};

/// default number of seconds after which inactive threads are auto-archived (3 days)
pub const DEFAULT_AUTO_ARCHIVE_DURATION: u64 = 72 * 60 * 60;

/// maximum number of threads that can be pinned to a `Forum` or `Forum2` channel
pub const MAX_PINNED_THREADS: usize = 4;

pub mod components;

/// A channel
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Deserialize))]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
#[cfg_attr(feature = "validator", derive(Validate))]
pub struct Channel {
    pub id: ChannelId,
    pub room_id: Option<RoomId>,
    pub creator_id: UserId,

    /// owner of the group dm
    pub owner_id: Option<UserId>,

    /// only updates when the channel itself is updated, not the stuff in the channel
    pub version_id: ChannelVerId,

    /// the name of this channel
    ///
    /// is `None` for dm channels, can be `None` for threads and document
    /// branches that have an auto name
    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, min_length = 1, max_length = 64)
    )]
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 64)))]
    pub name: Option<String>,

    // TODO: maybe rename this to topic? since most other platforms call it topic.
    // i guess i could also have topic and description be separate (short vs long)
    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, min_length = 1, max_length = 2048)
    )]
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 2048)))]
    pub description: Option<String>,

    /// automatically generated name
    #[cfg_attr(feature = "serde", serde(default))]
    pub auto_name: Option<String>,

    /// automatically generated description
    #[cfg_attr(feature = "serde", serde(default))]
    pub auto_description: Option<String>,

    /// url that this info channel should link to
    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, min_length = 1, max_length = 2048)
    )]
    #[cfg_attr(feature = "validator", validate(url, length(min = 1, max = 2048)))]
    pub url: Option<String>,

    /// type specific data for this channel
    #[cfg_attr(feature = "serde", serde(rename = "type"))]
    pub ty: ChannelType,

    /// number of people in this room
    pub member_count: u64,

    /// number of people who are online in this room
    pub online_count: u64,

    /// number of tags in this Forum, Forum2, Ticket, or Wiki channel
    #[cfg_attr(feature = "serde", serde(default))]
    pub tag_count: u64,

    /// tags that are applied to this thread or document
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 256)))]
    pub tags: Option<Vec<TagId>>,

    // TODO: rename to removed_at
    pub deleted_at: Option<Time>,
    pub archived_at: Option<Time>,

    /// whether this channel is locked and has restricted permissions
    ///
    /// a locked channel can only be interacted with (sending messages,
    /// (un)archiving, etc) by anyone who has any of
    ///
    /// - a role in allowed_roles
    /// - the `ChannelManage` permission
    /// - the `ThreadLock` or `ThreadManage` permission IF this channel is a thread
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub locked: Option<Locked>,

    /// the channel this channel is in, if any
    pub parent_id: Option<ChannelId>,

    /// the position of this channel in the navbar
    ///
    /// - lower numbers come first (0 is the first channel)
    /// - channels with the same position are tiebroken by id
    /// - channels without a position come last, ordered by newest first
    pub position: Option<u16>,

    /// permission overwrites for this channel
    pub permission_overwrites: Vec<PermissionOverwrite>,

    /// not safe for work
    #[cfg_attr(feature = "serde", serde(default))]
    pub nsfw: bool,

    /// monotonic sync sequence number, incremented on every action.
    /// used for incremental channel sync.
    #[cfg_attr(feature = "serde", serde(default))]
    pub latest_seq: ChannelSeq,

    pub last_version_id: Option<MessageVerId>,

    /// the id of the last message in this channel
    ///
    /// used for read marker handling. may be `None` if no message has been sent yet.
    ///
    /// this is monotonic and will only ever increase, even when messages are edited/deleted. this means this may not point to a valid/existing message.
    pub last_message_id: Option<MessageId>,

    pub message_count: Option<u64>,
    pub root_message_count: Option<u64>,
    pub last_pin_timestamp: Option<Time>,

    /// threads pinned in this channel, in display order
    ///
    /// only used by `Forum` and `Forum2` channels
    #[cfg_attr(feature = "serde", serde(default))]
    pub pinned_thread_ids: Vec<ChannelId>,

    /// bitrate, for voice channels. defaults to 65535 (64Kibps).
    #[cfg_attr(feature = "validator", validate(range(min = 8192)))]
    pub bitrate: Option<u64>,

    /// maximum number of users who can be in this voice channel
    #[cfg_attr(feature = "validator", validate(range(min = 1, max = 100)))]
    pub user_limit: Option<u64>,

    // NOTE: consider removing this, its not really being used?
    // the idea was that ignored/muted users could skip incrementing is_unread, but that would require each event to be separately filtered per user
    // individual filtering has some performance implications that i dont know if i want to take on
    pub is_unread: Option<bool>,
    pub last_read_id: Option<MessageId>,
    pub mention_count: Option<u64>,
    pub pins_read_at: Option<Time>,

    /// whether this dm or gdm channel is hidden for the current user
    ///
    /// a dm is hidden until a message is sent in it. users can hide a dm or gdm
    /// themselves, and it becomes visible again when it's opened or when a new
    /// message is sent. only used by `Dm` and `Gdm` channels.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub hidden: Option<bool>,

    pub preferences: Option<PreferencesChannel>,

    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub document: Option<ChannelDocument>,

    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub wiki: Option<Wiki>,

    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub calendar: Option<Calendar>,

    // #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    // pub voice: Option<ChannelVoice>,

    // #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    // pub broadcast: Option<ChannelBroadcast>,
    /// for dm and gdm channels, this is who the dm is with
    #[cfg_attr(feature = "serde", serde(default))]
    pub recipients: Vec<User>,

    /// for gdm channels, a custom icon
    pub icon: Option<MediaId>,

    /// whether users without ThreadManage can add other members to this thread
    #[cfg_attr(feature = "serde", serde(default))]
    pub invitable: bool,

    /// The user's thread member object, if the channel is a thread and the user is a member.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub thread_member: Option<Box<ThreadMember>>,

    /// when to automatically archive this thread due to inactivity, in seconds
    pub auto_archive_duration: Option<u64>,

    /// the default auto archive duration in seconds to copy to threads created in this channel
    pub default_auto_archive_duration: Option<u64>,

    /// minimum delay in seconds between creating new threads
    ///
    /// can only be set on channels with has_threads. must have ChannelManage permission to change.
    pub slowmode_thread: Option<u64>,

    /// minimum delay in seconds between creating new messages
    ///
    /// can only be set on channels with text. must have ChannelManage permission to change, or ThreadManage if this is a thread.
    pub slowmode_message: Option<u64>,

    /// default slowmode_message for new threads
    ///
    /// this value is copied, changing this wont change old threads. can only be set on channels with has_threads. must have ChannelManage permission to change.
    pub default_slowmode_message: Option<u64>,

    /// when the current user can create a new thread
    pub slowmode_thread_expire_at: Option<Time>,

    /// when the current user can create a new message
    pub slowmode_message_expire_at: Option<Time>,

    pub remote: Option<Remote<ChannelId>>,
    // TODO: add fields for forum channels
    // pub sorting: Option<ForumSorting>,
    // pub default_layout: Option<ForumLayout>,
}

#[cfg(feature = "serde")]
impl Serialize for Channel {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct ChannelView<'a> {
            id: ChannelId,
            #[serde(skip_serializing_if = "Option::is_none")]
            room_id: Option<RoomId>,
            creator_id: UserId,
            #[serde(skip_serializing_if = "Option::is_none")]
            owner_id: Option<UserId>,
            version_id: ChannelVerId,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            description: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            auto_name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            auto_description: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            url: Option<&'a str>,
            #[serde(rename = "type")]
            ty: ChannelType,
            member_count: u64,
            online_count: u64,

            #[serde(skip_serializing_if = "Option::is_none")]
            tag_count: Option<u64>,

            #[serde(skip_serializing_if = "Option::is_none")]
            tags: Option<&'a [TagId]>,

            #[serde(skip_serializing_if = "Option::is_none")]
            deleted_at: Option<Time>,
            #[serde(skip_serializing_if = "Option::is_none")]
            archived_at: Option<Time>,

            #[serde(skip_serializing_if = "Option::is_none")]
            locked: Option<&'a Locked>,

            #[serde(skip_serializing_if = "Option::is_none")]
            parent_id: Option<ChannelId>,

            #[serde(skip_serializing_if = "Option::is_none")]
            position: Option<u16>,

            #[serde(skip_serializing_if = "Option::is_none")]
            permission_overwrites: Option<&'a [PermissionOverwrite]>,

            #[serde(skip_serializing_if = "is_false")]
            nsfw: bool,

            #[serde(skip_serializing_if = "ChannelSeq::is_zero")]
            latest_seq: ChannelSeq,
            #[serde(skip_serializing_if = "Option::is_none")]
            last_version_id: Option<MessageVerId>,
            #[serde(skip_serializing_if = "Option::is_none")]
            last_message_id: Option<MessageId>,
            #[serde(skip_serializing_if = "Option::is_none")]
            last_pin_timestamp: Option<Time>,
            #[serde(skip_serializing_if = "is_empty")]
            pinned_thread_ids: &'a [ChannelId],
            #[serde(skip_serializing_if = "Option::is_none")]
            message_count: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            root_message_count: Option<u64>,

            #[serde(skip_serializing_if = "Option::is_none")]
            bitrate: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            user_limit: Option<u64>,

            #[serde(skip_serializing_if = "Option::is_none")]
            is_unread: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            last_read_id: Option<MessageId>,
            #[serde(skip_serializing_if = "Option::is_none")]
            mention_count: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            pins_read_at: Option<Time>,
            #[serde(skip_serializing_if = "Option::is_none")]
            hidden: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            preferences: Option<&'a PreferencesChannel>,

            #[serde(skip_serializing_if = "Option::is_none")]
            document: Option<&'a ChannelDocument>,
            #[serde(skip_serializing_if = "Option::is_none")]
            wiki: Option<&'a Wiki>,
            #[serde(skip_serializing_if = "Option::is_none")]
            calendar: Option<&'a Calendar>,

            #[serde(skip_serializing_if = "Option::is_none")]
            recipients: Option<&'a [User]>,

            #[serde(skip_serializing_if = "Option::is_none")]
            icon: Option<Option<MediaId>>,

            #[serde(skip_serializing_if = "is_false")]
            invitable: bool,

            #[serde(skip_serializing_if = "Option::is_none")]
            thread_member: Option<&'a ThreadMember>,

            #[serde(skip_serializing_if = "Option::is_none")]
            auto_archive_duration: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            default_auto_archive_duration: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            slowmode_thread: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            slowmode_message: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            default_slowmode_message: Option<u64>,

            #[serde(skip_serializing_if = "Option::is_none")]
            slowmode_thread_expire_at: Option<Time>,
            #[serde(skip_serializing_if = "Option::is_none")]
            slowmode_message_expire_at: Option<Time>,

            #[serde(skip_serializing_if = "Option::is_none")]
            remote: Option<Remote<ChannelId>>,
        }

        fn is_false(b: &bool) -> bool {
            !*b
        }

        fn is_empty<T>(slice: &&[T]) -> bool {
            slice.is_empty()
        }

        let view = ChannelView {
            id: self.id,
            room_id: self.room_id,
            creator_id: self.creator_id,
            owner_id: self.owner_id,
            version_id: self.version_id.clone(),
            name: self.name.as_deref(),
            description: self.description.as_deref(),
            auto_name: self.auto_name.as_deref(),
            auto_description: self.auto_description.as_deref(),
            url: if self.ty.has_url() {
                self.url.as_deref()
            } else {
                None
            },
            ty: self.ty,
            member_count: self.member_count,
            online_count: self.online_count,
            tag_count: if self.ty.has_tags() {
                Some(self.tag_count)
            } else {
                None
            },
            tags: if self.ty.is_taggable() {
                Some(self.tags.as_deref().unwrap_or(&[]))
            } else {
                None
            },
            deleted_at: self.deleted_at,
            archived_at: self.archived_at,
            locked: self.locked.as_ref(),
            parent_id: self.parent_id,
            position: self.position,
            permission_overwrites: if self.ty.has_permission_overwrites() {
                Some(&self.permission_overwrites)
            } else {
                None
            },
            nsfw: self.nsfw,
            latest_seq: self.latest_seq,
            last_version_id: self.last_version_id,
            last_message_id: self.last_message_id,
            last_pin_timestamp: self.last_pin_timestamp,
            pinned_thread_ids: if matches!(self.ty, ChannelType::Forum | ChannelType::Forum2) {
                &self.pinned_thread_ids
            } else {
                &[]
            },
            message_count: if self.has_text() {
                self.message_count
            } else {
                None
            },
            root_message_count: if self.has_text() {
                self.root_message_count
            } else {
                None
            },
            bitrate: if self.has_voice() { self.bitrate } else { None },
            user_limit: if self.has_voice() {
                self.user_limit
            } else {
                None
            },
            is_unread: self.is_unread,
            last_read_id: self.last_read_id.clone(),
            mention_count: self.mention_count,
            pins_read_at: self.pins_read_at,
            hidden: if matches!(self.ty, ChannelType::Dm | ChannelType::Gdm) {
                self.hidden
            } else {
                None
            },
            preferences: self.preferences.as_ref(),
            document: if self.has_document() {
                self.document.as_ref()
            } else {
                None
            },
            wiki: if self.has_wiki() {
                self.wiki.as_ref()
            } else {
                None
            },
            calendar: if self.has_calendar() {
                self.calendar.as_ref()
            } else {
                None
            },
            recipients: if self.has_recipients() {
                Some(&self.recipients)
            } else {
                None
            },
            icon: if self.has_icon() {
                Some(self.icon)
            } else {
                None
            },
            invitable: if self.is_thread() || self.ty == ChannelType::Gdm {
                self.invitable
            } else {
                false
            },
            thread_member: if self.is_thread() {
                self.thread_member.as_ref().map(|v| &**v)
            } else {
                None
            },
            auto_archive_duration: if self.is_thread() {
                self.auto_archive_duration
            } else {
                None
            },
            default_auto_archive_duration: if self.has_threads() {
                self.default_auto_archive_duration
            } else {
                None
            },
            slowmode_thread: if self.has_threads() {
                self.slowmode_thread
            } else {
                None
            },
            slowmode_message: if self.has_text() {
                self.slowmode_message
            } else {
                None
            },
            default_slowmode_message: if self.has_threads() {
                self.default_slowmode_message
            } else {
                None
            },
            slowmode_thread_expire_at: if self.has_threads() {
                self.slowmode_thread_expire_at
            } else {
                None
            },
            slowmode_message_expire_at: if self.has_text() {
                self.slowmode_message_expire_at
            } else {
                None
            },
            remote: self.remote.clone(),
        };

        view.serialize(serializer)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub enum ChannelType {
    /// instant messaging
    #[default]
    Text,

    /// announcement channel (like Text but with announcement-specific features)
    Announcement,

    /// a thread visible to anyone who can see the channel
    ThreadPublic,

    /// a thread with restricted visibility
    ///
    /// ## visibility
    ///
    /// private threads are visible to
    ///
    /// - thread members
    /// - users with the `ThreadManage` permission
    ///
    /// for everyone else, private threads do not appear at all
    ThreadPrivate,

    /// a thread used in forums, behaving identically to ThreadPublic
    ThreadForum2,

    /// instant messaging direct message
    Dm,

    /// instant messaging group direct message
    Gdm,

    /// thread only channel
    Forum,

    /// a call
    Voice,

    /// broadcast voice channel for many listeners
    Broadcast,

    /// category for grouping channels together
    Category,

    /// a calendar
    Calendar,

    /// experimental tree style long form chat history (like reddit or hackernews)
    Forum2,

    /// info channel without text/voice/threads
    Info,

    /// A channel for support tickets, where each thread is a private conversation.
    Ticket,

    /// a single document, either in the sidebar (eg. for rules) or in a wiki
    ///
    /// document channels dont count towards the channel or active thread cap (and won't be returned in Ready, when Ready gets more data)
    Document,

    /// a comment thread in a document
    ///
    /// `DocumentComment` channels belong to the `Document` channel, not
    /// `DocumentBranch`. however, the `ThreadCreate` message will be sent to
    /// only the branch's thread.
    DocumentComment,

    /// a branch thread in a document
    ///
    /// one `DocumentBranch` channel is created for each branch in a document
    DocumentBranch,

    /// a channel that holds documents
    Wiki,

    /// a channel that holds scripts
    Scripts,
    // TODO: make redexes channels (for v2, at least)
    // create table channel_redex (channel_id, ...)
    // /// an executable script
    // Redex,
    //
    // TODO: moderator notes per room members (similar to Forum?)
    // /// moderator notes per room members
    // ModeratorNotes
    //
    // TODO: moderator notes per room members (similar to ThreadPublic + user_id?)
    // /// moderator notes per room members
    // ModeratorNotesThread
}

#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "validator", derive(Validate))]
#[cfg_attr(feature = "utoipa", derive(ToSchema))]
pub struct ChannelCreate {
    /// the name of this channel
    ///
    /// only optional for dm channels and threads or document branches that have
    /// an auto name instead.
    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, max_length = 1, min_length = 64)
    )]
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 64)))]
    pub name: Option<String>,

    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, max_length = 1, min_length = 2048)
    )]
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 2048)))]
    pub description: Option<String>,

    /// automatically generated name
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub auto_name: Option<String>,

    /// automatically generated description
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub auto_description: Option<String>,

    #[cfg_attr(
        feature = "utoipa",
        schema(required = false, format = Uri, max_length = 1, min_length = 2048)
    )]
    #[cfg_attr(feature = "validator", validate(url, length(min = 1, max = 2048)))]
    pub url: Option<String>,

    pub icon: Option<MediaId>,

    /// The type of this channel
    #[cfg_attr(feature = "serde", serde(default, rename = "type"))]
    pub ty: ChannelType,

    /// tags to apply to this thread (overwrite, not append)
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 256)))]
    pub tags: Option<Vec<TagId>>,

    /// not safe for work
    #[cfg_attr(feature = "serde", serde(default))]
    pub nsfw: bool,

    /// the recipient(s) for this dm/gdm
    #[cfg_attr(feature = "validator", validate(length(min = 1, max = 10)))]
    pub recipients: Option<Vec<UserId>>,

    #[cfg_attr(feature = "validator", validate(range(min = 8192)))]
    pub bitrate: Option<u64>,

    #[cfg_attr(feature = "validator", validate(range(min = 1, max = 100)))]
    pub user_limit: Option<u64>,

    // required for threads
    pub parent_id: Option<ChannelId>,

    #[cfg_attr(feature = "serde", serde(default))]
    pub permission_overwrites: Vec<PermissionOverwrite>,

    /// whether users without ThreadManage can add other members to this thread or gdm
    ///
    /// defaults to `true`
    #[cfg_attr(feature = "serde", serde(default = "default_invitable"))]
    pub invitable: bool,

    pub auto_archive_duration: Option<u64>,

    /// default auto archive duration in seconds to copy to threads created in this channel
    ///
    /// if unset, defaults to [`DEFAULT_AUTO_ARCHIVE_DURATION`]. set to `null` to disable.
    #[cfg_attr(
        feature = "serde",
        serde(
            default,
            deserialize_with = "some_option",
            skip_serializing_if = "Option::is_none"
        )
    )]
    pub default_auto_archive_duration: Option<Option<u64>>,

    pub slowmode_thread: Option<u64>,

    pub slowmode_message: Option<u64>,

    pub default_slowmode_message: Option<u64>,

    /// the initial message for this thread
    ///
    /// required for Forum2 threads. cannot be used elsewhere.
    pub starter_message: Option<MessageCreate>,
}

#[record]
#[derive(Default)]
pub struct ChannelPatch {
    /// the name of this channel
    ///
    /// set to `null` to clear it, which is only allowed for threads and
    /// document branches that have an auto name.
    #[schema(required = false, min_length = 1, max_length = 64)]
    #[validate(length(min = 1, max = 64))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Option<String>>,

    #[schema(min_length = 1, max_length = 2048)]
    #[validate(length(min = 1, max = 2048))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<Option<String>>,

    /// automatically generated name
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_name: Option<Option<String>>,

    /// automatically generated description
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_description: Option<Option<String>>,

    #[
        schema(required = false, format = Uri, max_length = 1, min_length = 2048)
    ]
    #[validate(url, length(min = 1, max = 2048))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<Option<String>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub icon: Option<Option<MediaId>>,

    /// tags to apply to this thread (overwrite, not append)
    #[validate(length(min = 1, max = 256))]
    pub tags: Option<Vec<TagId>>,

    /// not safe for work
    pub nsfw: Option<bool>,

    #[validate(range(min = 8192))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub bitrate: Option<Option<u64>>,

    #[validate(range(min = 1, max = 100))]
    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub user_limit: Option<Option<u64>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner_id: Option<Option<UserId>>,

    pub ty: Option<ChannelType>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_id: Option<Option<ChannelId>>,

    pub archived: Option<bool>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub locked: Option<Option<Locked>>,

    pub invitable: Option<bool>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_archive_duration: Option<Option<u64>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_auto_archive_duration: Option<Option<u64>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub slowmode_thread: Option<Option<u64>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub slowmode_message: Option<Option<u64>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_slowmode_message: Option<Option<u64>>,

    /// pinned threads in this channel, in display order
    ///
    /// only valid for `Forum` and `Forum2` channels. requires `ThreadManage`.
    #[validate(length(max = 4))]
    pub pinned_thread_ids: Option<Vec<ChannelId>>,

    pub document: Option<DocumentPatch>,
    pub wiki: Option<WikiPatch>,
    pub calendar: Option<CalendarPatch>,
}

/// indicates that a channel is locked
#[record]
#[derive(Default, PartialEq, Eq)]
pub struct Locked {
    /// if present, the lock automatically expires and is removed at this time
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Time>,

    /// if present, users with these roles bypass the lock
    #[serde(default)]
    pub allow_roles: Vec<RoleId>,
}

/// reorder some channels
#[record]
pub struct ChannelReorder {
    /// the channels to reorder
    #[serde(default)]
    #[validate(length(min = 1, max = 1024))]
    pub channels: Vec<ChannelReorderItem>,
}

#[record]
pub struct ChannelReorderItem {
    pub id: ChannelId,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub position: Option<Option<u16>>,

    #[serde(
        default,
        deserialize_with = "some_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_id: Option<Option<ChannelId>>,
}

impl Diff for ChannelPatch {
    type Target = Channel;

    fn changes(&self, other: &Channel) -> bool {
        // Option<Option<String>> vs Option<String>
        if let Some(ref val) = self.name {
            if val != &other.name {
                return true;
            }
        }
        // Option<Option<String>> vs Option<String>
        if let Some(ref val) = self.description {
            if val != &other.description {
                return true;
            }
        }
        if let Some(ref val) = self.url {
            if val != &other.url {
                return true;
            }
        }
        if let Some(ref val) = self.icon {
            if val != &other.icon {
                return true;
            }
        }
        // Option<Vec<T>> vs Option<Vec<T>>
        if let Some(ref val) = self.tags {
            if other.tags.as_ref() != Some(val) {
                return true;
            }
        }
        if let Some(ref val) = self.pinned_thread_ids {
            if val != &other.pinned_thread_ids {
                return true;
            }
        }
        // Option<bool> vs bool
        if let Some(val) = self.nsfw {
            if val != other.nsfw {
                return true;
            }
        }
        if let Some(ref val) = self.bitrate {
            if val != &other.bitrate {
                return true;
            }
        }
        if let Some(ref val) = self.user_limit {
            if val != &other.user_limit {
                return true;
            }
        }
        if let Some(ref val) = self.owner_id {
            if val != &other.owner_id {
                return true;
            }
        }
        // Option<ChannelType> vs ChannelType
        if let Some(val) = self.ty {
            if val != other.ty {
                return true;
            }
        }
        if let Some(ref val) = self.parent_id {
            if val != &other.parent_id {
                return true;
            }
        }
        if let Some(ref val) = self.locked {
            if val != &other.locked {
                return true;
            }
        }
        if let Some(ref val) = self.auto_name {
            if val != &other.auto_name {
                return true;
            }
        }
        if let Some(ref val) = self.auto_description {
            if val != &other.auto_description {
                return true;
            }
        }
        if let Some(val) = self.invitable {
            if val != other.invitable {
                return true;
            }
        }
        // archived is special
        if self.archived.is_some_and(|a| a != other.is_archived()) {
            return true;
        }
        if let Some(ref val) = self.auto_archive_duration {
            if val != &other.auto_archive_duration {
                return true;
            }
        }
        if let Some(ref val) = self.default_auto_archive_duration {
            if val != &other.default_auto_archive_duration {
                return true;
            }
        }
        if let Some(ref val) = self.slowmode_thread {
            if val != &other.slowmode_thread {
                return true;
            }
        }
        if let Some(ref val) = self.slowmode_message {
            if val != &other.slowmode_message {
                return true;
            }
        }
        if let Some(ref val) = self.default_slowmode_message {
            if val != &other.default_slowmode_message {
                return true;
            }
        }
        if match (&self.document, &other.document) {
            (None, _) => false,
            (Some(_), None) => {
                // WARN: this should be invalid!
                false
            }
            (Some(a), Some(b)) => a.changes(b),
        } {
            return true;
        }
        if match (&self.wiki, &other.wiki) {
            (None, _) => false,
            (Some(_), None) => {
                // WARN: this should be invalid!
                false
            }
            (Some(a), Some(b)) => a.changes(b),
        } {
            return true;
        }
        if match (&self.calendar, &other.calendar) {
            (None, _) => false,
            (Some(_), None) => {
                // WARN: this should be invalid!
                false
            }
            (Some(a), Some(b)) => a.changes(b),
        } {
            return true;
        }
        false
    }

    fn apply(self, mut other: Self::Target) -> Self::Target {
        if let Some(val) = self.name {
            other.name = val;
        }
        if let Some(val) = self.description {
            other.description = val;
        }
        if let Some(val) = self.url {
            other.url = val;
        }
        if let Some(val) = self.icon {
            other.icon = val;
        }
        other.tags = self.tags.or(other.tags);
        if let Some(val) = self.pinned_thread_ids {
            other.pinned_thread_ids = val;
        }
        other.nsfw = self.nsfw.unwrap_or(other.nsfw);
        if let Some(val) = self.bitrate {
            other.bitrate = val;
        }
        if let Some(val) = self.user_limit {
            other.user_limit = val;
        }
        if let Some(val) = self.owner_id {
            other.owner_id = val;
        }
        other.ty = self.ty.unwrap_or(other.ty);
        if let Some(val) = self.parent_id {
            other.parent_id = val;
        }
        if let Some(val) = self.locked {
            other.locked = val;
        }
        if let Some(val) = self.auto_name {
            other.auto_name = val;
        }
        if let Some(val) = self.auto_description {
            other.auto_description = val;
        }
        other.invitable = self.invitable.unwrap_or(other.invitable);
        // NOTE: archived is special - it sets archived_at based on the bool value
        // this requires special handling beyond simple field assignment
        if let Some(val) = self.auto_archive_duration {
            other.auto_archive_duration = val;
        }
        if let Some(val) = self.default_auto_archive_duration {
            other.default_auto_archive_duration = val;
        }
        if let Some(val) = self.slowmode_thread {
            other.slowmode_thread = val;
        }
        if let Some(val) = self.slowmode_message {
            other.slowmode_message = val;
        }
        if let Some(val) = self.default_slowmode_message {
            other.default_slowmode_message = val;
        }
        if let Some(patch) = self.document {
            if let Some(orig) = other.document {
                other.document = Some(patch.apply(orig));
            }
        }
        if let Some(patch) = self.wiki {
            if let Some(orig) = other.wiki {
                other.wiki = Some(patch.apply(orig));
            }
        }
        if let Some(patch) = self.calendar {
            if let Some(orig) = other.calendar {
                other.calendar = Some(patch.apply(orig));
            }
        }
        other
    }
}

// PERF: add #[inline] to a lot of is_foo fns
impl Channel {
    /// remove private user data
    pub fn strip(self) -> Channel {
        Channel {
            is_unread: None,
            last_read_id: None,
            mention_count: None,
            pins_read_at: None,
            preferences: None,
            ..self
        }
    }

    #[deprecated]
    pub fn is_locked(&self) -> bool {
        if let Some(locked) = &self.locked {
            if let Some(until) = locked.until {
                if until <= Time::now_utc() {
                    return false;
                }
            }
            return true;
        }
        false
    }

    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    pub fn ensure_unarchived(&self) -> Result<(), ApiError> {
        if self.is_archived() {
            Err(ApiError::from_code(ErrorCode::ChannelArchived))
        } else {
            Ok(())
        }
    }

    pub fn is_removed(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn ensure_unremoved(&self) -> Result<(), ApiError> {
        if self.is_removed() {
            Err(ApiError::from_code(ErrorCode::ChannelRemoved))
        } else {
            Ok(())
        }
    }

    pub fn is_thread(&self) -> bool {
        self.ty.is_thread()
    }

    pub fn is_taggable(&self) -> bool {
        self.ty.is_taggable()
    }

    pub fn has_document(&self) -> bool {
        self.ty.has_document()
    }

    pub fn has_wiki(&self) -> bool {
        self.ty.has_wiki()
    }

    pub fn is_dm(&self) -> bool {
        self.ty.is_dm()
    }

    pub fn has_recipients(&self) -> bool {
        self.is_dm()
    }

    pub fn has_calendar(&self) -> bool {
        self.ty.has_calendar()
    }

    pub fn has_url(&self) -> bool {
        self.ty.has_url()
    }

    pub fn has_icon(&self) -> bool {
        self.ty.has_icon()
    }

    pub fn has_threads(&self) -> bool {
        self.ty.has_threads()
    }

    pub fn has_text(&self) -> bool {
        self.ty.has_text()
    }

    pub fn ensure_has_text(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_text()
    }

    pub fn has_voice(&self) -> bool {
        self.ty.has_voice()
    }

    pub fn ensure_has_voice(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_voice()
    }

    pub fn ensure_has_icon(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_icon()
    }

    pub fn ensure_is_thread(&self) -> Result<(), ApiError> {
        self.ty.ensure_is_thread()
    }

    pub fn ensure_has_calendar(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_calendar()
    }

    pub fn ensure_has_url(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_url()
    }

    pub fn ensure_has_threads(&self) -> Result<(), ApiError> {
        self.ty.ensure_has_threads()
    }
}

impl ChannelType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChannelType::Text => "Text",
            ChannelType::Announcement => "Announcement",
            ChannelType::ThreadPublic => "ThreadPublic",
            ChannelType::ThreadPrivate => "ThreadPrivate",
            ChannelType::ThreadForum2 => "ThreadForum2",
            ChannelType::Dm => "Dm",
            ChannelType::Gdm => "Gdm",
            ChannelType::Forum => "Forum",
            ChannelType::Voice => "Voice",
            ChannelType::Broadcast => "Broadcast",
            ChannelType::Category => "Category",
            ChannelType::Calendar => "Calendar",
            ChannelType::Forum2 => "Forum2",
            ChannelType::Info => "Info",
            ChannelType::Ticket => "Ticket",
            ChannelType::Document => "Document",
            ChannelType::DocumentComment => "DocumentComment",
            ChannelType::DocumentBranch => "DocumentBranch",
            ChannelType::Wiki => "Wiki",
            ChannelType::Scripts => "Scripts",
        }
    }

    pub fn is_thread(&self) -> bool {
        matches!(
            self,
            ChannelType::ThreadPublic
                | ChannelType::ThreadPrivate
                | ChannelType::ThreadForum2
                | ChannelType::DocumentComment
        )
    }

    /// whether this channel may be nameless, as long as it has an auto name
    pub fn can_be_nameless(&self) -> bool {
        self.is_thread() || matches!(self, ChannelType::DocumentBranch)
    }

    pub fn ensure_is_thread(&self) -> Result<(), ApiError> {
        if self.is_thread() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::InvalidThreadType))
        }
    }

    pub fn is_dm(&self) -> bool {
        matches!(self, ChannelType::Dm | ChannelType::Gdm)
    }

    pub fn has_members(&self) -> bool {
        matches!(
            self,
            ChannelType::ThreadPublic
                | ChannelType::ThreadPrivate
                | ChannelType::ThreadForum2
                | ChannelType::DocumentComment
                | ChannelType::DocumentBranch
                | ChannelType::Gdm
        )
    }

    pub fn has_text(&self) -> bool {
        matches!(
            self,
            ChannelType::ThreadPublic
                | ChannelType::ThreadPrivate
                | ChannelType::ThreadForum2
                | ChannelType::Text
                | ChannelType::Announcement
                | ChannelType::Dm
                | ChannelType::Gdm
                | ChannelType::Voice
                | ChannelType::Broadcast
                | ChannelType::DocumentComment
                | ChannelType::DocumentBranch
        )
    }

    pub fn ensure_has_text(&self) -> Result<(), ApiError> {
        if self.has_text() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::ChannelDoesntHaveText))
        }
    }

    /// whether public threads can be created inside this channel
    pub fn has_public_threads(&self) -> bool {
        matches!(
            self,
            ChannelType::Text
                | ChannelType::Announcement
                | ChannelType::Dm
                | ChannelType::Gdm
                | ChannelType::Forum
        )
    }

    /// whether this is a forum2 channel
    pub fn has_forum2_threads(&self) -> bool {
        matches!(self, ChannelType::Forum2)
    }

    /// whether private threads can be created inside this channel
    pub fn has_private_threads(&self) -> bool {
        matches!(
            self,
            ChannelType::Text | ChannelType::Dm | ChannelType::Gdm | ChannelType::Ticket
        )
    }

    pub fn has_threads(&self) -> bool {
        self.has_public_threads() || self.has_private_threads() || self.has_forum2_threads()
    }

    pub fn is_thread_only(&self) -> bool {
        matches!(
            self,
            ChannelType::Forum | ChannelType::Forum2 | ChannelType::Ticket
        )
    }

    pub fn ensure_has_threads(&self) -> Result<(), ApiError> {
        if self.has_threads() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::InvalidData))
        }
    }

    pub fn has_voice(&self) -> bool {
        matches!(self, ChannelType::Voice | ChannelType::Broadcast)
    }

    pub fn ensure_has_voice(&self) -> Result<(), ApiError> {
        if self.has_voice() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::ChannelDoesntHaveVoice))
        }
    }

    pub fn has_url(&self) -> bool {
        matches!(self, ChannelType::Info)
    }

    pub fn ensure_has_url(&self) -> Result<(), ApiError> {
        if self.has_url() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::InvalidData))
        }
    }

    /// for a thread or document to be taggable, it must be in a channel with has_tags
    pub fn is_taggable(&self) -> bool {
        matches!(
            self,
            ChannelType::ThreadPublic
                | ChannelType::ThreadPrivate
                | ChannelType::ThreadForum2
                | ChannelType::Document
        )
    }

    pub fn has_tags(&self) -> bool {
        matches!(
            self,
            ChannelType::Forum | ChannelType::Forum2 | ChannelType::Ticket | ChannelType::Wiki
        )
    }

    pub fn has_icon(&self) -> bool {
        matches!(self, ChannelType::Gdm)
    }

    pub fn ensure_has_icon(&self) -> Result<(), ApiError> {
        if self.has_icon() {
            Ok(())
        } else {
            Err(ApiError::from_code(ErrorCode::OnlyGdmCanHaveIcons))
        }
    }

    /// if voice connections in this channel act like calls
    pub fn has_call(&self) -> bool {
        matches!(self, ChannelType::Dm | ChannelType::Gdm)
    }

    pub fn has_document(&self) -> bool {
        matches!(self, ChannelType::Document)
    }

    pub fn has_wiki(&self) -> bool {
        matches!(self, ChannelType::Wiki)
    }

    pub fn has_calendar(&self) -> bool {
        matches!(self, ChannelType::Calendar)
    }

    pub fn has_scripts(&self) -> bool {
        matches!(self, ChannelType::Scripts)
    }

    pub fn ensure_has_calendar(&self) -> Result<(), ApiError> {
        if self.has_calendar() {
            Ok(())
        } else {
            // NOTE: Using a generic error as there isn't a specific one for calendar yet
            Err(ApiError::from_code(ErrorCode::InvalidData))
        }
    }

    pub fn ensure_has_scripts(&self) -> Result<(), ApiError> {
        if self.has_scripts() {
            Ok(())
        } else {
            // NOTE: Using a generic error as there isn't a specific one for scripts yet
            Err(ApiError::from_code(ErrorCode::InvalidData))
        }
    }

    pub fn has_permission_overwrites(&self) -> bool {
        !self.is_thread() || !matches!(self, ChannelType::Dm | ChannelType::Gdm)
    }

    pub fn can_change_to(self, other: ChannelType) -> bool {
        match (self, other) {
            (ChannelType::ThreadPublic, ChannelType::ThreadPrivate) => true,
            (ChannelType::ThreadPrivate, ChannelType::ThreadPublic) => true,
            (ChannelType::Text, ChannelType::Announcement) => true,
            (ChannelType::Announcement, ChannelType::Text) => true,
            _ => false,
        }
    }

    /// if the member list subscription logic should restrict the list to thread members (instead of filtering all room members)
    pub fn member_list_uses_thread_members(&self) -> bool {
        matches!(self, ChannelType::Dm | ChannelType::Gdm) || self.is_thread()
    }

    /// whether a channel of this type can be inside a channel of this other type. use None for top level rooms.
    pub fn can_be_in(&self, other: Option<ChannelType>) -> bool {
        match (self, other) {
            // text, dms, and gdm channels can have public or priate threads
            // NOTE: why can dms have private threads? i should probably prevent that, since the behavior can be confusing
            // TODO: dms being able to have threads could be useful, but could also be incredibly buggy. review thread handling code and make sure everything is ok.
            (ChannelType::ThreadPublic, Some(ChannelType::Text)) => true,
            (ChannelType::ThreadPublic, Some(ChannelType::Dm)) => true,
            (ChannelType::ThreadPublic, Some(ChannelType::Gdm)) => true,
            (ChannelType::ThreadPrivate, Some(ChannelType::Text)) => true,
            (ChannelType::ThreadPrivate, Some(ChannelType::Dm)) => true,
            (ChannelType::ThreadPrivate, Some(ChannelType::Gdm)) => true,

            // announcement channels can have public threads
            (ChannelType::ThreadPublic, Some(ChannelType::Announcement)) => true,

            // forum channels only have public threads
            (ChannelType::ThreadPublic, Some(ChannelType::Forum)) => true,

            // forum2 channels only have a special (public) thread type
            (ChannelType::ThreadForum2, Some(ChannelType::Forum2)) => true,

            // ticket channels only have private threads
            (ChannelType::ThreadPrivate, Some(ChannelType::Ticket)) => true,

            // rooms and categories can hold non-thread, non-dm channels
            (ChannelType::Text, Some(ChannelType::Category) | None) => true,
            (ChannelType::Announcement, Some(ChannelType::Category) | None) => true,
            (ChannelType::Forum, Some(ChannelType::Category) | None) => true,
            (ChannelType::Voice, Some(ChannelType::Category) | None) => true,
            (ChannelType::Broadcast, Some(ChannelType::Category) | None) => true,
            (ChannelType::Calendar, Some(ChannelType::Category) | None) => true,
            (ChannelType::Forum2, Some(ChannelType::Category) | None) => true,
            (ChannelType::Info, Some(ChannelType::Category) | None) => true,
            (ChannelType::Ticket, Some(ChannelType::Category) | None) => true,
            (ChannelType::Wiki, Some(ChannelType::Category) | None) => true,
            (ChannelType::Document, Some(ChannelType::Category) | None) => true,
            (ChannelType::Scripts, Some(ChannelType::Category) | None) => true,

            // categories can be in room top level
            (ChannelType::Category, None) => true,

            // documents can be in wikis, document comments can be in documents
            (ChannelType::Document, Some(ChannelType::Wiki)) => true,
            (ChannelType::DocumentComment, Some(ChannelType::Document)) => true,

            // everything else is invalid
            (_, _) => false,
        }
    }
}

/// Query parameters for channel list removed
#[derive(Debug, Default, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "utoipa", derive(ToSchema, IntoParams))]
#[cfg_attr(feature = "validator", derive(Validate))]
pub struct ChannelListRemovedQuery {
    pub parent_id: Option<ChannelId>,
}

// TEMP: reexport
pub use super::mirror::ChannelSeq;

export_models!(
    Channel,
    ChannelType,
    ChannelCreate,
    ChannelPatch,
    Locked,
    ChannelReorder,
    ChannelReorderItem,
    ChannelListRemovedQuery,
    use components,
);

#[cfg(feature = "serde")]
fn default_invitable() -> bool {
    true
}
