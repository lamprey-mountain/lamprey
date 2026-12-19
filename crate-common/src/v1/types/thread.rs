use std::collections::HashMap;

use lamprey_macros::record;

use crate::{
    util::registry::export_models,
    v1::types::{Channel, ChannelId, Message, MessageId, RoomMember, ThreadMemberMinimal, User},
};

/// Response for listing threads
#[record]
pub struct ThreadList {
    pub threads: Vec<Channel>,
    pub total: u64,
    pub cursor: Option<String>,

    /// Visible pins outside the first page. Not part of its cursor or total.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_threads: Vec<Channel>,

    #[serde(flatten)]
    pub enrichment: ThreadEnrichment,
}

/// Optional expansion of thread lists and channel search results.
#[record]
#[derive(Default, Copy)]
#[cfg_attr(feature = "utoipa", derive(::utoipa::IntoParams))]
pub struct ThreadInclude {
    /// Return user and room profiles for participants and message authors.
    pub include_users: Option<bool>,
    /// Return the first and last messages with the viewer's reactions.
    pub include_posts: Option<bool>,
}

/// Normalized previews shared by channel thread lists and channel search.
#[record]
#[derive(Default)]
pub struct ThreadEnrichment {
    /// Per-thread metadata, indexed by channel id.
    pub thread_info: HashMap<ChannelId, ThreadInfo>,
    /// First and last messages, included once each, without nested threads.
    pub messages: Vec<Message>,
    /// Member profiles for preview participants and message authors.
    pub room_members: Vec<RoomMember>,
    pub users: Vec<User>,
}

/// Additional channel metadata for a thread.
#[record]
#[derive(Default)]
pub struct ThreadInfo {
    /// ID of the first message. Absent if the Forum2 starter was removed, even when replies remain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_message_id: Option<MessageId>,

    /// ID of the last visible message, ignoring system events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_id: Option<MessageId>,

    /// Number of visible messages, including the starter but not system events.
    pub message_count: u64,

    /// A preview of current thread members.
    ///
    /// Members with more messages come first. Ties favor the most recent message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_members: Vec<ThreadMemberMinimal>,
}

export_models!(ThreadList, ThreadInfo, ThreadEnrichment, ThreadInclude);
