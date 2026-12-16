//! a subscription to a redex's evals and logs
//!
//! allows receiving redex eval and log events. a repo/document subscription is
//! used separately to subscribe to the redex's files and content.

use lamprey_macros::record;

use crate::v1::types::redex::{Eval, EvalLogEntry};
use crate::v2::types::{EvalId, RedexId, sync::stream::StreamProtocol};

pub struct Protocol;

#[record]
pub struct Initial {
    /// the id of the redex to subscribe to
    pub redex_id: RedexId,
}

#[record]
#[serde(tag = "op")]
pub enum Command {
    // no commands
}

#[record]
#[serde(tag = "op")]
pub enum Event {
    /// confirmation that the client is now subscribed to the redex
    Subscribed,

    /// a new eval was started for this redex
    EvalCreate { eval: Box<Eval> },

    /// an eval's status or summary was updated
    EvalUpdate { eval: Box<Eval> },

    /// a new log entry was emitted by an eval of this redex
    LogCreate {
        eval_id: EvalId,
        entry: EvalLogEntry,
    },
}

impl StreamProtocol for Protocol {
    type Initial = Initial;
    type Command = Command;
    type Event = Event;
}
