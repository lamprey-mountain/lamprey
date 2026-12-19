use lamprey_macros::record;

use crate::{
    util::registry::export_models,
    v1::types::{Channel, MessageId, RoomMember, ThreadMemberMinimal, User},
};

/// Thread list
///
/// Response for listing threads
#[record]
pub struct ThreadList {
    pub threads: Vec<Channel>,
    pub total: u64,
    pub cursor: Option<String>,

    /// room members for each thread member in preview_members
    pub room_members: Vec<RoomMember>,

    /// users for each thread member in preview_members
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

export_models!(ThreadList, ThreadInfo);
