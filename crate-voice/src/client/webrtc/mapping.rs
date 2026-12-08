use crate::prelude::SMid;
use crate::util::{InboundSlot, OutboundSlot};
use std::collections::HashMap;

/// mappings between ids local to this peer and shared sfu identifiers
///
/// inbound and outbound tracks live in separate slotmaps and are kept in separate maps
/// so their keys cannot collide.
#[derive(Debug, Clone, Default)]
pub struct Mapping {
    inbound_track_to_mid: HashMap<InboundSlot, SMid>,
    inbound_mid_to_track: HashMap<SMid, InboundSlot>,
    outbound_track_to_mid: HashMap<OutboundSlot, SMid>,
    outbound_mid_to_track: HashMap<SMid, OutboundSlot>,
}

impl Mapping {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_inbound(&mut self, mid: SMid, track: InboundSlot) {
        self.remove_inbound_by_mid(mid);
        self.remove_inbound_by_track(track);
        self.inbound_mid_to_track.insert(mid, track);
        self.inbound_track_to_mid.insert(track, mid);
    }

    pub fn remove_inbound_by_mid(&mut self, mid: SMid) -> Option<InboundSlot> {
        let track = self.inbound_mid_to_track.remove(&mid)?;
        self.inbound_track_to_mid.remove(&track);
        Some(track)
    }

    pub fn remove_inbound_by_track(&mut self, track: InboundSlot) -> Option<SMid> {
        let mid = self.inbound_track_to_mid.remove(&track)?;
        self.inbound_mid_to_track.remove(&mid);
        Some(mid)
    }

    pub fn lookup_inbound_mid(&self, track: InboundSlot) -> Option<SMid> {
        self.inbound_track_to_mid.get(&track).copied()
    }

    pub fn lookup_inbound_track(&self, mid: SMid) -> Option<InboundSlot> {
        self.inbound_mid_to_track.get(&mid).copied()
    }

    pub fn insert_outbound(&mut self, mid: SMid, track: OutboundSlot) {
        self.remove_outbound_by_mid(mid);
        self.remove_outbound_by_track(track);
        self.outbound_mid_to_track.insert(mid, track);
        self.outbound_track_to_mid.insert(track, mid);
    }

    pub fn remove_outbound_by_mid(&mut self, mid: SMid) -> Option<OutboundSlot> {
        let track = self.outbound_mid_to_track.remove(&mid)?;
        self.outbound_track_to_mid.remove(&track);
        Some(track)
    }

    pub fn remove_outbound_by_track(&mut self, track: OutboundSlot) -> Option<SMid> {
        let mid = self.outbound_track_to_mid.remove(&track)?;
        self.outbound_mid_to_track.remove(&mid);
        Some(mid)
    }

    pub fn lookup_outbound_mid(&self, track: OutboundSlot) -> Option<SMid> {
        self.outbound_track_to_mid.get(&track).copied()
    }

    pub fn lookup_outbound_track(&self, mid: SMid) -> Option<OutboundSlot> {
        self.outbound_mid_to_track.get(&mid).copied()
    }
}

#[cfg(test)]
mod tests {
    use slotmap::SlotMap;

    use super::*;

    #[test]
    fn inbound_and_outbound_keys_do_not_collide() {
        let mut inbound: SlotMap<InboundSlot, ()> = SlotMap::with_key();
        let mut outbound: SlotMap<OutboundSlot, ()> = SlotMap::with_key();
        let in_slot = inbound.insert(());
        let out_slot = outbound.insert(());

        let mid_in = SMid::from("0");
        let mid_out = SMid::from("1");

        let mut mapping = Mapping::new();
        mapping.insert_inbound(mid_in, in_slot);
        mapping.insert_outbound(mid_out, out_slot);

        assert_eq!(mapping.lookup_inbound_mid(in_slot), Some(mid_in));
        assert_eq!(mapping.lookup_inbound_track(mid_in), Some(in_slot));
        assert_eq!(mapping.lookup_outbound_mid(out_slot), Some(mid_out));
        assert_eq!(mapping.lookup_outbound_track(mid_out), Some(out_slot));

        mapping.remove_inbound_by_mid(mid_in);
        assert_eq!(mapping.lookup_inbound_mid(in_slot), None);
        assert_eq!(mapping.lookup_outbound_mid(out_slot), Some(mid_out));
        assert_eq!(mapping.lookup_outbound_track(mid_out), Some(out_slot));
    }

    #[test]
    fn insert_preserves_bijection_on_overwrite() {
        let mut outbound: SlotMap<OutboundSlot, ()> = SlotMap::with_key();
        let slot_a = outbound.insert(());
        let slot_b = outbound.insert(());
        let mid_1 = SMid::from("1");
        let mid_2 = SMid::from("2");

        let mut mapping = Mapping::new();
        mapping.insert_outbound(mid_1, slot_a);
        mapping.insert_outbound(mid_2, slot_a);

        assert_eq!(mapping.lookup_outbound_track(mid_1), None);
        assert_eq!(mapping.lookup_outbound_track(mid_2), Some(slot_a));
        assert_eq!(mapping.lookup_outbound_mid(slot_a), Some(mid_2));

        mapping.insert_outbound(mid_2, slot_b);
        assert_eq!(mapping.lookup_outbound_mid(slot_a), None);
        assert_eq!(mapping.lookup_outbound_mid(slot_b), Some(mid_2));
        assert_eq!(mapping.lookup_outbound_track(mid_2), Some(slot_b));
    }
}
