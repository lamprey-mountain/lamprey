//! a connection to a live CRDT document

use lamprey_macros::record;

use crate::{
    v1::types::document::{DocumentPosition, DocumentStateVector, DocumentUpdate},
    v2::types::{DocumentId, UserId, sync::stream::StreamProtocol},
};

pub struct Protocol;

#[record]
pub struct Initial {
    /// the id of the document to subscribe to
    pub document_id: DocumentId,

    /// initial state vector
    ///
    /// if unset, the server will send the full state of the document
    pub state_vector: Option<DocumentStateVector>,
}

#[record]
#[serde(tag = "op")]
pub enum Command {
    /// edit a document
    Edit { update: DocumentUpdate },

    /// update your presence in this document
    Presence {
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    },
}

#[record]
#[serde(tag = "op")]
pub enum Event {
    /// edit a document
    Edit {
        user_id: UserId,

        /// the encoded update to this document
        update: DocumentUpdate,
    },

    /// update user presence in this document
    Presence {
        user_id: UserId,
        cursor_head: DocumentPosition,
        cursor_tail: Option<DocumentPosition>,
    },

    /// a collaborator disconnected or unsubscribed from this document
    PresenceRemove { user_id: UserId },

    /// confirmation that the client is now subscribed to the document
    ///
    /// sent after the initial `Edit` containing the current document state
    /// has been sent. clients should wait for this event before sending
    /// `Presence` or `Edit` messages to avoid "not subscribed" errors.
    Subscribed,
}

impl StreamProtocol for Protocol {
    type Initial = Initial;
    type Command = Command;
    type Event = Event;
}
