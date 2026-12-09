use common::v1::types::voice::{MediaKind, TrackKey, TrackMetadata2};

use crate::prelude::*;

/// the current state of an inbound webrtc track
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackState {
    /// track exists but needs to be created
    Pending,

    /// we have it in our local sdp, needs to be sent to peer
    Negotiating(SMid),

    /// data can be sent through this track
    Open(SMid),

    /// this track is going to be closed
    Closing(SMid),
}

/// the lifecycle state of an outbound webrtc track
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundState {
    /// track needs to be added in the next local sdp offer
    Pending,

    /// track was added in an in-flight local sdp offer, waiting for the peer's answer
    NegotiatingOpen(SMid),

    /// track was added in an in-flight local sdp offer, then cancelled before the answer arrived:
    /// - if the peer answers the offer, transition to [`OutboundState::PendingClose`]
    /// - if a colliding peer offer rolls back our offer, drop the track immediately
    CancellingOpen(SMid),

    /// track is negotiated and open for forwarding media
    Open(SMid),

    /// track is negotiated open and needs `stop_media` in the next local sdp offer
    PendingClose(SMid),

    /// `stop_media` was sent in an in-flight local sdp offer, waiting for the peer's answer:
    /// - if the peer answers the offer, remove the track and its mapping
    /// - if a colliding peer offer rolls back our offer, transition back to [`OutboundState::PendingClose`]
    NegotiatingClose(SMid),
}

/// info about a track that the sfu is receiving
// formerly called Track
pub struct Inbound {
    pub publisher: PeerSlot,
    pub metadata: TrackMetadata2,
    pub state: TrackState,
    /// selected simulcast layer rid when the publisher sends simulcast without layer switching
    pub active_rid: Option<SRid>,
}

/// info about a track that the sfu is forwarding to a peer
// formerly called Sink
pub struct Outbound {
    pub subscriber: PeerSlot,
    pub source: InboundSlot,
    pub state: OutboundState,
}

impl TrackState {
    pub fn mid(&self) -> Option<SMid> {
        match self {
            TrackState::Pending => None,
            TrackState::Negotiating(mid) => Some(*mid),
            TrackState::Open(mid) => Some(*mid),
            TrackState::Closing(mid) => Some(*mid),
        }
    }
}

impl OutboundState {
    pub fn mid(&self) -> Option<SMid> {
        match self {
            OutboundState::Pending => None,
            OutboundState::NegotiatingOpen(mid)
            | OutboundState::CancellingOpen(mid)
            | OutboundState::Open(mid)
            | OutboundState::PendingClose(mid)
            | OutboundState::NegotiatingClose(mid) => Some(*mid),
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, OutboundState::Open(_))
    }
}

impl Inbound {
    /// whether this track should always be subscribed
    // NOTE: im not sure if this is a good idea or not. this feels like it could retrospectively be a strange edge case.
    pub fn is_implicit(&self) -> bool {
        self.metadata.kind == MediaKind::Audio && self.metadata.key == TrackKey::User
    }

    /// returns the metadata for this track
    #[inline]
    pub fn metadata(&self) -> &TrackMetadata2 {
        // TODO: have actual track ids instead of keying by (mid, user_id) (and sometimes (kind, key)) (?)
        &self.metadata
    }

    /// get the kind of this media track
    #[inline]
    pub fn kind(&self) -> MediaKind {
        self.metadata.kind
    }
}
