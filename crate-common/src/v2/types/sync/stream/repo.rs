//! a subscription to a repo's bookmarks, files, and changes

use lamprey_macros::record;

use crate::v2::types::{
    RepoId,
    sync::{dispatch::repo::DispatchRepo, stream::StreamProtocol},
};

pub struct Protocol;

#[record]
pub struct Initial {
    /// the id of the repo to subscribe to
    pub repo_id: RepoId,
}

#[record]
#[serde(tag = "op")]
pub enum Command {
    // no commands
}

#[record]
#[serde(tag = "op")]
pub enum Event {
    /// a repo state update
    Dispatch { inner: Box<DispatchRepo> },

    /// confirmation that the client is now subscribed to the repo
    Subscribed,
}

impl StreamProtocol for Protocol {
    type Initial = Initial;
    type Command = Command;
    type Event = Event;
}
