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
    /// whether disconnection was initiated by the backend via `SignallingCommand::Disconnect`
    disconnect_requested: bool,
}

pub enum PeerChange {
    Open(OutboundSlot, MediaKind),
    Close(OutboundSlot, SMid),
}

pub struct AppliedOutbound {
    pub opened: Vec<(OutboundSlot, SMid)>,
    pub closed: Vec<(OutboundSlot, SMid)>,
    pub sdp: SessionDescription,
}

pub enum OutboundApplyOutcome {
    /// a new local offer was generated and is waiting for the peer's answer
    Offer(AppliedOutbound),

    /// all pending changes were closes for mids that were already stopped in str0m
    AlreadyClosed(Vec<OutboundSlot>),

    /// peer is not ready to negotiate or no sdp changes were required
    None,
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
            disconnect_requested: false,
        }
    }

    pub fn handle_event(&mut self, event: &SEvent) {
        self.datachannels.handle(event, &mut self.rtc);
    }

    /// write media to an outbound track, returning true if the packet was queued in str0m
    pub fn write_media(&mut self, track: OutboundSlot, media: &str0m::media::MediaData) -> bool {
        let Some(mid) = self.mapping.lookup_outbound_mid(track) else {
            trace!(track = ?track, "Failed to lookup mid");
            return false;
        };

        let Some(writer) = self.rtc.writer(mid) else {
            trace!(track = ?track, mid = ?mid, "Failed to get writer");
            return false;
        };

        if let Some(pt) = writer.match_params(media.params) {
            writer
                .write(pt, media.network_time, media.time, Arc::clone(&media.data))
                .is_ok()
        } else {
            trace!(track = ?track, "Failed to match media params");
            false
        }
    }

    /// request a keyframe to be generated for an inbound track
    pub fn request_keyframe(
        &mut self,
        track: InboundSlot,
        rid: Option<SRid>,
        kind: SKeyframeRequestKind,
    ) -> Result<bool> {
        let Some(mid) = self.mapping.lookup_inbound_mid(track) else {
            // NOTE: maybe return Err(Error::TrackDoesntExist)
            return Ok(false);
        };

        let sent = if let Some(mut w) = self.rtc.writer(mid) {
            w.request_keyframe(rid.map(Into::into), kind.into()).is_ok()
        } else {
            false
        };

        if sent {
            debug!("Keyframe requested for track {:?}", track);
        }
        Ok(sent)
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

    /// mark that disconnection was requested by the backend and disconnect the rtc session
    pub fn request_disconnect(&mut self) {
        self.disconnect_requested = true;
        self.rtc.disconnect();
    }

    pub fn disconnect_requested(&self) -> bool {
        self.disconnect_requested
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
    /// the caller has to keep opened tracks in [`OutboundState::NegotiatingOpen`] and closed
    /// tracks in [`OutboundState::NegotiatingClose`] until the answer is accepted, since the
    /// offer can still be rolled back by a colliding offer from the peer.
    pub fn apply_outbound_changes(&mut self, pending: &[PeerChange]) -> Result<OutboundApplyOutcome> {
        if !self.can_offer() || pending.is_empty() {
            return Ok(OutboundApplyOutcome::None);
        }

        let mut changes = self.rtc.sdp_api();
        let mut opened = vec![];
        let mut closed = vec![];
        for change in pending {
            match change {
                PeerChange::Open(slot, kind) => {
                    let mid =
                        changes.add_media((*kind).into(), SDirection::SendOnly, None, None, None);
                    opened.push((*slot, mid));
                }
                PeerChange::Close(slot, mid) => {
                    changes.stop_media(*mid);
                    closed.push((*slot, *mid));
                }
            }
        }

        // NOTE: neither of these two are needed?
        // changes.add_channel_with_config(str0m::channel::ChannelConfig { label: (), ordered: (), reliability: (), negotiated: (), protocol: () });
        // changes.set_direction(mid, dir);

        if !changes.has_changes() {
            if opened.is_empty() && !closed.is_empty() {
                for &(slot, _) in &closed {
                    self.mapping.remove_outbound_by_track(slot);
                }
                return Ok(OutboundApplyOutcome::AlreadyClosed(
                    closed.into_iter().map(|(slot, _)| slot).collect(),
                ));
            }
            return Ok(OutboundApplyOutcome::None);
        }

        let opened_mids: Vec<SMid> = opened.iter().map(|(_, mid)| *mid).collect();
        let closed_mids: Vec<SMid> = closed.iter().map(|(_, mid)| *mid).collect();

        match self
            .signalling
            .negotiate_if_needed(changes, opened_mids, closed_mids)?
        {
            Some(o) => {
                for &(slot, mid) in &opened {
                    self.mapping.insert_outbound(mid, slot);
                }
                let sdp = SessionDescription(o.to_sdp_string());
                Ok(OutboundApplyOutcome::Offer(AppliedOutbound {
                    opened,
                    closed,
                    sdp,
                }))
            }
            None => Ok(OutboundApplyOutcome::None),
        }
    }
}
