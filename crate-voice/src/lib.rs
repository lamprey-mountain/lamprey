pub mod backend;
pub mod client;
pub mod error;
// TEMP: quic mesh experiment disabled for now
// pub mod mesh;
pub mod metrics;
pub mod server;
pub mod util;

// TEMP: old code, will be removed soon
// mod backbone_old;
// mod peer_old;
// mod sfu_old;

pub(crate) mod prelude {
    pub use crate::error::{Error, Result};
    pub use crate::util::{CallSlot, InboundSlot, OutboundSlot, PeerSlot};

    pub use futures::{SinkExt, Stream, StreamExt};
    pub use std::sync::Arc;

    pub use str0m::channel::ChannelId as SChannelId;
    pub use str0m::media::{
        Direction as SDirection, KeyframeRequestKind as SKeyframeRequestKind, Mid as SMid,
        Rid as SRid,
    };
    pub use str0m::{Event as SEvent, Input as SInput, Output as SOutput};
}

pub use server::sfu::Sfu;
