pub mod permissions;
pub mod simulcast;
pub mod stun;

use slotmap::new_key_type;

// TODO: rename FooSlot -> FooKey
new_key_type! {
    /// slotmap key for a webrtc peer
    pub struct PeerSlot;

    /// slotmap key for an inbound track received from a publisher
    ///
    /// mids are local to each peer, `InboundSlot`s are shared within a call
    pub struct InboundSlot;

    /// slotmap key for an outbound track forwarded to a subscriber
    pub struct OutboundSlot;

    pub struct CallSlot;
}
