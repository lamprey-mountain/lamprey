pub mod datachannels;
pub mod mapping;
pub mod signalling;
pub mod track;

use common::v1::types::voice::internal::SfuVoiceState;
use common::v1::types::voice::{IceCandidate, MediaKind, SessionDescription, VoiceStateUpdate};
use common::v2::types::UserId;
use str0m::Rtc;
use tracing::{debug, trace};

use crate::client::webrtc::mapping::Mapping;
use crate::metrics::PeerStatsState;
use crate::prelude::*;
use crate::{
    client::webrtc::{
        datachannels::Datachannels,
        signalling::{AnswerOutcome, OfferOutcome, Signalling},
    },
    util::permissions::Permissions,
};

// PERF: maybe Box some stuff? unsure how big everything is.
/// webrtc connection state
pub struct Webrtc {
    vs: SfuVoiceState,
    rtc: Rtc,
    signalling: Signalling,
    datachannels: Datachannels,
    mapping: Mapping,
    stats: PeerStatsState,
}

pub enum PeerChange {
    Open(OutboundSlot, MediaKind),
    Close(SMid),
}

// TODO: figure out how big webrtc is
// #[test]
// fn arst() {
//     assert_eq!(std::mem::size_of::<Webrtc>(), 0);
// }

impl Webrtc {
    pub fn new(rtc: Rtc, vs: SfuVoiceState) -> Self {
        Self {
            vs,
            rtc,
            signalling: Signalling::new(),
            datachannels: Datachannels::new(),
            mapping: Mapping::new(),
            stats: PeerStatsState::default(),
        }
    }

    pub fn handle_event(&mut self, event: &SEvent) {
        self.datachannels.handle(event, &mut self.rtc);
    }

    pub fn write_media(&mut self, track: OutboundSlot, media: &str0m::media::MediaData) {
        let Some(mid) = self.mapping.lookup_outbound_mid(track) else {
            trace!(track = ?track, "Failed to lookup mid");
            return;
        };

        let Some(writer) = self.rtc.writer(mid) else {
            trace!(track = ?track, mid = ?mid, "Failed to get writer");
            return;
        };

        if let Some(pt) = writer.match_params(media.params) {
            let _ = writer.write(pt, media.network_time, media.time, Arc::clone(&media.data));
        } else {
            trace!(track = ?track, "Failed to match media params");
        }
    }

    /// request a keyframe to be generated for an inbound track
    pub fn request_keyframe(
        &mut self,
        track: InboundSlot,
        rid: Option<SRid>,
        kind: SKeyframeRequestKind,
    ) -> Result<()> {
        let Some(mid) = self.mapping.lookup_inbound_mid(track) else {
            // NOTE: maybe return Err(Error::TrackDoesntExist)
            return Ok(());
        };

        if let Some(mut w) = self.rtc.writer(mid) {
            let _ = w.request_keyframe(rid.map(Into::into), kind.into());
        }

        debug!("Keyframe requested for track {:?}", track);
        Ok(())
    }

    pub fn datachannels(&self) -> &Datachannels {
        &self.datachannels
    }

    pub fn rtc(&self) -> &Rtc {
        &self.rtc
    }

    pub fn rtc_mut(&mut self) -> &mut Rtc {
        &mut self.rtc
    }

    pub fn update_voice_state(&mut self, vs: VoiceStateUpdate) {
        self.vs.apply_update(vs);
    }

    pub fn disconnect(&mut self) {
        self.rtc.disconnect();
    }

    pub fn is_alive(&self) -> bool {
        self.rtc.is_alive()
    }

    /// whether this peer is alive, has completed its initial offer, and has no in-flight local offer
    pub fn can_offer(&self) -> bool {
        self.is_alive() && self.signalling.can_offer()
    }

    /// accept an offer from the peer, rolling back a local offer if it collides
    pub fn handle_offer(&mut self, sdp: SessionDescription) -> Result<OfferOutcome> {
        self.signalling.handle_offer(&mut self.rtc, sdp)
    }

    /// accept an answer from the peer
    pub fn handle_answer(&mut self, sdp: SessionDescription) -> Result<AnswerOutcome> {
        self.signalling.handle_answer(&mut self.rtc, sdp)
    }

    pub fn handle_candidate(&mut self, candidate: IceCandidate) {
        // NOTE: do not add ice candidates until remote description is fully set
        // if let Ok(c) = str0m::Candidate::from_sdp_string(&candidate) {
        //     self.rtc.add_remote_candidate(c);
        // }
    }

    /// get permissions for this peer
    ///
    /// resolves from voice state and room permissions
    pub fn permissions(&self) -> Permissions {
        Permissions::from_state(&self.vs)
    }

    pub fn voice_state(&self) -> &SfuVoiceState {
        &self.vs
    }

    pub fn user_id(&self) -> UserId {
        self.vs.user_id
    }

    pub fn accepts(&self, input: &SInput) -> bool {
        self.rtc.accepts(input)
    }

    pub fn handle_input(&mut self, input: SInput) -> Result<()> {
        self.rtc.handle_input(input).map_err(Into::into)
    }

    pub fn mapping(&self) -> &Mapping {
        &self.mapping
    }

    pub fn mapping_mut(&mut self) -> &mut Mapping {
        &mut self.mapping
    }

    pub fn stats(&self) -> &PeerStatsState {
        &self.stats
    }

    pub fn stats_mut(&mut self) -> &mut PeerStatsState {
        &mut self.stats
    }

    pub fn poll_output(&mut self) -> Result<SOutput> {
        Ok(self.rtc.poll_output()?)
    }

    /// apply changes to outbound tracks, renegotiating if needed
    ///
    /// on success the returned mids are part of the offer that is now waiting for an answer;
    /// the caller has to keep those tracks in [`TrackState::Negotiating`] until the answer is
    /// accepted, since the offer can still be rolled back by a colliding offer from the peer
    pub fn apply_outbound_changes(
        &mut self,
        pending: &[PeerChange],
    ) -> Result<Option<(Vec<(OutboundSlot, SMid)>, SessionDescription)>> {
        if !self.can_offer() || pending.is_empty() {
            return Ok(None);
        }

        let mut changes = self.rtc.sdp_api();
        let mut tracks = vec![];
        let mut new_mappings = vec![];
        for change in pending {
            match change {
                PeerChange::Open(slot, kind) => {
                    let mid =
                        changes.add_media((*kind).into(), SDirection::SendOnly, None, None, None);
                    tracks.push((*slot, mid));
                    new_mappings.push((mid, *slot));
                }
                PeerChange::Close(mid) => changes.stop_media(*mid),
            }
        }

        // NOTE: neither of these two are needed?
        // changes.add_channel_with_config(str0m::channel::ChannelConfig { label: (), ordered: (), reliability: (), negotiated: (), protocol: () });
        // changes.set_direction(mid, dir);

        let mids: Vec<SMid> = new_mappings.iter().map(|(mid, _)| *mid).collect();

        let out = match self.signalling.negotiate_if_needed(changes, mids)? {
            Some(o) => {
                for (mid, slot) in new_mappings {
                    self.mapping.insert_outbound(mid, slot);
                }
                let sdp = SessionDescription(o.to_sdp_string());
                Some((tracks, sdp))
            }
            None => None,
        };
        Ok(out)
    }
}
