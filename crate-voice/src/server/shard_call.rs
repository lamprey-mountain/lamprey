use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use crate::{
    client::webrtc::{
        OutboundApplyOutcome, PeerChange, Webrtc,
        signalling::AnswerOutcome,
        track::{Inbound, Outbound, OutboundState, TrackState},
    },
    metrics::ShardMetrics,
    prelude::*,
};

use common::{
    v1::types::voice::{
        MediaKind, TrackAnnouncement, TrackId, TrackKey, TrackMapping,
        datachannel::{Datagram, SpeakingDatagram, SpeakingFlags},
        internal::SfuVoiceState,
        messages::{SignallingCommand, SignallingEvent},
    },
    v2::types::{ChannelId, UserId},
};
use slotmap::{Key, SlotMap};
use str0m::Rtc;
use tracing::{debug, info, trace, warn};

/// a shard's voice call data
pub struct ShardCall {
    // call: Call,
    channel_id: ChannelId,
    // channel: SfuChannel,
    // channel: Box<SfuChannel>,
    /// peers connected to this call
    peers: SlotMap<PeerSlot, Webrtc>,
    users: HashMap<UserId, PeerSlot>,

    inbound: SlotMap<InboundSlot, Inbound>,   // formerly `tracks`
    outbound: SlotMap<OutboundSlot, Outbound>, // formerly `sinks`
    paused: HashSet<PeerSlot>,
    metrics: Option<Arc<ShardMetrics>>,
    // TODO: add routing information
    // - inbound tracks by user id
    // - outbound tracks by inbound track key
    // - dirty (outbound) tracks and/or peers
    // - list/set of implicit tracks to autosubscribe to on connect

    // NOTE: should mapping be here or in Webrtc? probably in webrtc
}

/// outputs collected while draining all unpaused peers in a call
#[derive(Default)]
pub struct ShardCallDrain {
    pub transmits: Vec<str0m::net::Transmit>,
    pub timeouts: HashMap<PeerSlot, Instant>,
    pub signalling_events: Vec<(UserId, SignallingEvent)>,
}

/// details returned when a dead peer is removed from a call
pub struct RemovedPeer {
    pub user_id: UserId,
    /// true when the backend initiated disconnection via `SignallingCommand::Disconnect`
    pub disconnect_requested: bool,
    pub events: Vec<(UserId, SignallingEvent)>,
}

impl ShardCall {
    pub fn new(channel_id: ChannelId, metrics: Option<Arc<ShardMetrics>>) -> Self {
        Self {
            channel_id,
            peers: SlotMap::with_key(),
            users: HashMap::new(),
            inbound: SlotMap::with_key(),
            outbound: SlotMap::with_key(),
            paused: HashSet::new(),
            metrics,
        }
    }

    #[inline]
    pub fn channel_id(&self) -> ChannelId {
        self.channel_id
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn accepts(&self, peer: PeerSlot, input: &SInput) -> bool {
        self.peers.get(peer).is_some_and(|p| p.accepts(input))
    }

    /// create a new peer connected to this call
    pub fn create_peer(&mut self, s: SfuVoiceState, rtc: Rtc) -> PeerSlot {
        let user_id = s.user_id;
        debug!("Creating peer for user: {:?}", user_id);
        let peer = Webrtc::new(rtc, s);
        let slot = self.peers.insert(peer);
        self.users.insert(user_id, slot);
        if let Some(metrics) = &self.metrics {
            metrics.peer_created();
        }
        slot
    }

    pub fn get_dead_peers(&self) -> Vec<PeerSlot> {
        self.peers
            .iter()
            .filter(|(_, p)| !p.is_alive())
            .map(|(slot, _)| slot)
            .collect()
    }

    /// remove a dead peer, transitioning other peers' subscriptions to its tracks into
    /// closing states so they renegotiate `stop_media`, and returning removal details.
    pub fn remove_peer(&mut self, peer_slot: PeerSlot) -> Option<RemovedPeer> {
        let Some(peer) = self.peers.remove(peer_slot) else {
            warn!(?peer_slot, channel_id = %self.channel_id, "attempted to remove unknown peer");
            return None;
        };

        let user_id = peer.user_id();
        let disconnect_requested = peer.disconnect_requested();
        info!(%user_id, channel_id = %self.channel_id, "remove peer");
        if let Some(metrics) = &self.metrics {
            metrics.peer_removed(peer.stats().bwe_tx());
        }
        if self.users.get(&user_id) == Some(&peer_slot) {
            self.users.remove(&user_id);
        }
        self.paused.remove(&peer_slot);

        // find tracks published by this peer
        let tracks_to_remove: HashSet<InboundSlot> = self
            .inbound
            .iter()
            .filter(|(_, t)| t.publisher == peer_slot)
            .map(|(id, _)| id)
            .collect();
        let removed_track_ids: Vec<TrackId> = tracks_to_remove
            .iter()
            .map(|id| TrackId(id.data().as_ffi()))
            .collect();

        self.inbound.retain(|_, t| t.publisher != peer_slot);

        // drop this peer's own outbound subscriptions immediately since its rtc is gone
        self.outbound.retain(|_, o| o.subscriber != peer_slot);

        // gracefully close other peers' outbound tracks sourced from this peer so they renegotiate stop_media
        let affected_outbound: Vec<OutboundSlot> = self
            .outbound
            .iter()
            .filter(|(_, o)| tracks_to_remove.contains(&o.source))
            .map(|(out_id, _)| out_id)
            .collect();
        for out_id in affected_outbound {
            self.cancel_outbound(out_id);
        }

        let mut events = Vec::new();
        if !removed_track_ids.is_empty() {
            for (_, other_peer) in &self.peers {
                events.push((
                    other_peer.user_id(),
                    SignallingEvent::Tracks {
                        user_id,
                        added: vec![],
                        removed: removed_track_ids.clone(),
                    },
                ));
            }
        }

        Some(RemovedPeer {
            user_id,
            disconnect_requested,
            events,
        })
    }

    /// a signalling command from a peer
    #[tracing::instrument(skip_all)]
    pub fn handle_signalling(
        &mut self,
        peer: PeerSlot,
        cmd: SignallingCommand,
    ) -> Vec<(PeerSlot, SignallingEvent)> {
        let mut events = Vec::new();
        if !self.peers.contains_key(peer) {
            return events;
        }

        match cmd {
            SignallingCommand::Disconnect => {
                self.peers[peer].request_disconnect();
                self.unpause(peer);
            }
            SignallingCommand::VoiceState { state } => {
                self.peers[peer].update_voice_state(state);
            }
            SignallingCommand::Offer { sdp, tracks } => {
                let offer_res = self.peers[peer].handle_offer(sdp);
                self.unpause(peer);
                match offer_res {
                    Ok(offer) => {
                        let publisher_user_id = self.peers[peer].user_id();

                        // the peer's offer rolled back our offer, so opened tracks have to be
                        // offered again (or dropped if cancelled) and closed tracks retried
                        for mid in offer.rolled_back_opened {
                            roll_back_opened_outbound(&mut self.outbound, peer, mid);
                            self.peers[peer].mapping_mut().remove_outbound_by_mid(mid);
                        }
                        for mid in offer.rolled_back_closed {
                            roll_back_closed_outbound(&mut self.outbound, peer, mid);
                        }

                        events.push((peer, SignallingEvent::Answer { sdp: offer.answer }));

                        // process incoming tracks
                        let mut incoming_mids = HashSet::new();
                        let mut implicit_tracks = Vec::new();
                        let mut added_tracks = Vec::new();

                        for track in tracks {
                            let mid: SMid = track.mid.into();

                            if self.peers[peer].mapping().lookup_outbound_track(mid).is_some() {
                                warn!(
                                    ?peer,
                                    ?mid,
                                    "Ignoring client offer track colliding with outbound mid"
                                );
                                continue;
                            }

                            // verify mid exists in negotiated SDP, receives media from the client, and matches kind
                            let valid_media = self.peers[peer].rtc().media(mid).is_some_and(|m| {
                                matches!(m.direction(), SDirection::RecvOnly | SDirection::SendRecv)
                                    && m.kind() == track.inner.kind.into()
                            });
                            if !valid_media {
                                warn!(
                                    ?peer,
                                    ?mid,
                                    kind = ?track.inner.kind,
                                    "Ignoring client offer track without matching receiving SDP media"
                                );
                                continue;
                            }

                            if !incoming_mids.insert(mid) {
                                continue;
                            }

                            // check if we already have this inbound track
                            let existing_track_id = self.inbound.iter().find_map(|(id, t)| {
                                if t.publisher == peer && t.state.mid() == Some(mid) {
                                    Some(id)
                                } else {
                                    None
                                }
                            });

                            if let Some(track_id) = existing_track_id {
                                let t = &mut self.inbound[track_id];
                                t.metadata = track.inner;
                                t.state = TrackState::Open(mid);

                                // close any existing outbound subscriptions no longer permitted by whisper
                                let disallowed_outbound: Vec<OutboundSlot> = self
                                    .outbound
                                    .iter()
                                    .filter(|(_, out)| {
                                        out.source == track_id
                                            && !self.can_receive_track(
                                                out.subscriber,
                                                &self.inbound[track_id],
                                            )
                                    })
                                    .map(|(out_id, _)| out_id)
                                    .collect();
                                for out_id in disallowed_outbound {
                                    self.cancel_outbound(out_id);
                                }
                            } else {
                                let track_id = self.inbound.insert(Inbound {
                                    publisher: peer,
                                    metadata: track.inner.clone(),
                                    state: TrackState::Open(mid),
                                    active_rid: None,
                                });

                                self.peers[peer].mapping_mut().insert_inbound(mid, track_id);

                                if self.inbound[track_id].is_implicit() {
                                    implicit_tracks.push(track_id);
                                }
                                added_tracks.push(TrackAnnouncement {
                                    inner: track.inner,
                                    id: TrackId(track_id.data().as_ffi()),
                                });
                            }
                        }

                        // find tracks that are no longer referenced
                        let mut dead_tracks = Vec::new();
                        let mut removed_tracks = Vec::new();
                        for (track_id, t) in self.inbound.iter() {
                            if t.publisher == peer {
                                if let Some(mid) = t.state.mid() {
                                    if !incoming_mids.contains(&mid) {
                                        dead_tracks.push((track_id, mid));
                                        removed_tracks.push(TrackId(track_id.data().as_ffi()));
                                    }
                                }
                            }
                        }

                        // remove dead inbound tracks and gracefully close associated outbound tracks
                        for (track_id, mid) in dead_tracks {
                            self.inbound.remove(track_id);
                            self.peers[peer].mapping_mut().remove_inbound_by_mid(mid);

                            let dead_outbound: Vec<OutboundSlot> = self
                                .outbound
                                .iter()
                                .filter(|(_, out)| out.source == track_id)
                                .map(|(out_id, _)| out_id)
                                .collect();
                            for out_id in dead_outbound {
                                self.cancel_outbound(out_id);
                            }
                        }

                        // subscribe eligible peers to newly added implicit tracks
                        for track_id in implicit_tracks {
                            let target_peers: Vec<_> =
                                self.peers.keys().filter(|&k| k != peer).collect();
                            for target_peer in target_peers {
                                self.subscribe_outbound(target_peer, track_id);
                            }
                        }

                        // broadcast Tracks events to authorized peers in the channel when tracks changed
                        if !added_tracks.is_empty() || !removed_tracks.is_empty() {
                            for (peer_slot, target_peer) in &self.peers {
                                let target_user_id = target_peer.user_id();
                                let peer_added: Vec<TrackAnnouncement> = added_tracks
                                    .iter()
                                    .filter(|t| {
                                        peer_slot == peer
                                            || t.inner.whisper.as_ref().is_none_or(|w| {
                                                w.user_ids.contains(&target_user_id)
                                            })
                                    })
                                    .cloned()
                                    .collect();
                                if !peer_added.is_empty() || !removed_tracks.is_empty() {
                                    events.push((
                                        peer_slot,
                                        SignallingEvent::Tracks {
                                            user_id: publisher_user_id,
                                            added: peer_added,
                                            removed: removed_tracks.clone(),
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Failed to handle offer: {:?}", e);
                    }
                }
            }
            SignallingCommand::Answer { sdp } => {
                let answer_res = self.peers[peer].handle_answer(sdp);
                self.unpause(peer);
                match answer_res {
                    Ok(AnswerOutcome::Accepted) => {}
                    Ok(AnswerOutcome::Ignored) => return events,
                    Err(e) => {
                        warn!("Failed to handle answer: {:?}", e);
                        return events;
                    }
                }

                // update outbound tracks for the answered offer
                let mut outbound_to_remove = Vec::new();
                for (out_id, out) in self
                    .outbound
                    .iter_mut()
                    .filter(|(_, o)| o.subscriber == peer)
                {
                    match out.state {
                        OutboundState::NegotiatingOpen(mid) => {
                            out.state = OutboundState::Open(mid);
                        }
                        OutboundState::CancellingOpen(mid) => {
                            out.state = OutboundState::PendingClose(mid);
                        }
                        OutboundState::NegotiatingClose(_) => {
                            outbound_to_remove.push(out_id);
                        }
                        OutboundState::Pending
                        | OutboundState::Open(_)
                        | OutboundState::PendingClose(_) => {}
                    }
                }

                // remove outbound tracks whose close offer was just answered
                for out_id in outbound_to_remove {
                    self.outbound.remove(out_id);
                    self.peers[peer]
                        .mapping_mut()
                        .remove_outbound_by_track(out_id);
                }
            }
            SignallingCommand::Candidate { candidate } => {
                self.peers[peer].handle_candidate(candidate);
            }
            SignallingCommand::Subscribe(update) => {
                debug!(?peer, ?update, "Handling subscription update");

                // handle remove
                for track_id in update.remove {
                    let source_slot = InboundSlot::from(slotmap::KeyData::from_ffi(track_id.0));
                    let targets: Vec<OutboundSlot> = self
                        .outbound
                        .iter()
                        .filter(|(_, out)| out.subscriber == peer && out.source == source_slot)
                        .map(|(out_id, _)| out_id)
                        .collect();
                    for out_id in targets {
                        self.cancel_outbound(out_id);
                    }
                }

                // handle add
                for track_id in update.add {
                    let source_slot = InboundSlot::from(slotmap::KeyData::from_ffi(track_id.0));
                    self.subscribe_outbound(peer, source_slot);
                }
            }
        }
        events
    }

    pub fn handle_signalling_by_user(
        &mut self,
        user_id: UserId,
        cmd: SignallingCommand,
    ) -> Vec<(PeerSlot, SignallingEvent)> {
        if let Some(&peer) = self.users.get(&user_id) {
            self.handle_signalling(peer, cmd)
        } else {
            // TODO: warn?
            Vec::new()
        }
    }

    #[inline]
    pub fn peer_user_id(&self, peer: PeerSlot) -> UserId {
        self.peers[peer].user_id()
    }

    /// handle str0m input for a peer
    pub fn handle_input(&mut self, peer: PeerSlot, input: SInput) {
        self.unpause(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            if let Err(e) = p.handle_input(input) {
                warn!("Input error: {:?}", e);
            }
        }
    }

    /// drain rtc outputs for all unpaused peers, looping until cross-peer writes settle
    pub fn drain(&mut self) -> ShardCallDrain {
        let mut out = ShardCallDrain::default();

        loop {
            let mut events = Vec::new();
            let mut polled_any = false;

            for (peer_id, p) in self.peers.iter_mut() {
                if self.paused.contains(&peer_id) || !p.is_alive() {
                    continue;
                }
                polled_any = true;

                loop {
                    match p.poll_output() {
                        Ok(SOutput::Transmit(t)) => {
                            out.transmits.push(t);
                        }
                        Ok(SOutput::Event(event)) => {
                            events.push((peer_id, event));
                        }
                        Ok(SOutput::Timeout(instant)) => {
                            self.paused.insert(peer_id);
                            out.timeouts.insert(peer_id, instant);
                            break;
                        }
                        Err(e) => {
                            warn!(
                                channel_id = ?self.channel_id,
                                user_id = %p.user_id(),
                                error = %e,
                                "RTC poll_output error, disconnecting peer"
                            );
                            p.disconnect();
                            self.paused.insert(peer_id);
                            break;
                        }
                    }
                }
            }

            if !polled_any {
                break;
            }

            for (peer, event) in events {
                self.handle_peer_event(peer, event, &mut out.signalling_events);
            }
        }

        out
    }

    pub fn unpause(&mut self, peer_slot: PeerSlot) {
        self.paused.remove(&peer_slot);
    }

    pub fn handle_timeout(&mut self, peer: PeerSlot) {
        self.unpause(peer);
        let now = Instant::now();
        if let Some(p) = self.peers.get_mut(peer) {
            if let Err(e) = p.handle_input(SInput::Timeout(now)) {
                warn!("Timeout input error: {:?}", e);
            }
        }
    }

    /// create a sdp offer for any local track changes on this sfu
    pub fn process_sdp_negotiations(&mut self) -> Vec<(UserId, SignallingEvent)> {
        // PERF: store a list of dirty tracks and/or peers instead of iterating over every outbound track

        let mut changes: HashMap<PeerSlot, Vec<PeerChange>> = HashMap::new();
        let mut stale_pending = Vec::new();

        // only outbound changes need to be handled, inbound is handled during client negotiation
        for (outbound_slot, outbound) in &self.outbound {
            match outbound.state {
                OutboundState::Pending => {
                    let Some(inbound) = self.inbound.get(outbound.source) else {
                        warn!(
                            ?outbound_slot,
                            ?outbound.source,
                            "Found pending outbound track with missing inbound source, removing"
                        );
                        stale_pending.push(outbound_slot);
                        continue;
                    };
                    if self
                        .peers
                        .get(outbound.subscriber)
                        .is_some_and(Webrtc::can_offer)
                    {
                        changes
                            .entry(outbound.subscriber)
                            .or_default()
                            .push(PeerChange::Open(outbound_slot, inbound.kind()));
                    }
                }
                OutboundState::PendingClose(mid) => {
                    if self
                        .peers
                        .get(outbound.subscriber)
                        .is_some_and(Webrtc::can_offer)
                    {
                        changes
                            .entry(outbound.subscriber)
                            .or_default()
                            .push(PeerChange::Close(outbound_slot, mid));
                    }
                }
                OutboundState::NegotiatingOpen(_)
                | OutboundState::CancellingOpen(_)
                | OutboundState::Open(_)
                | OutboundState::NegotiatingClose(_) => {}
            }
        }

        for slot in stale_pending {
            self.outbound.remove(slot);
        }

        if changes.is_empty() {
            return Vec::new();
        }

        let _span = tracing::info_span!("sfu.renegotiate").entered();
        let mut events = vec![];

        // apply changes for each peer
        for (peer_slot, pending) in changes {
            let outcome = {
                let Some(peer) = self.peers.get_mut(peer_slot) else {
                    continue;
                };
                peer.apply_outbound_changes(&pending)
            };

            match outcome {
                Ok(OutboundApplyOutcome::Offer(applied)) => {
                    let user_id = self.peers[peer_slot].user_id();
                    self.unpause(peer_slot);

                    // the tracks stay negotiating until the peer answers this offer, since a
                    // colliding offer from the peer would roll it back
                    for (slot, mid) in applied.opened {
                        if let Some(outbound) = self.outbound.get_mut(slot) {
                            outbound.state = OutboundState::NegotiatingOpen(mid);
                        }
                    }
                    for (slot, mid) in applied.closed {
                        if let Some(outbound) = self.outbound.get_mut(slot) {
                            outbound.state = OutboundState::NegotiatingClose(mid);
                        }
                    }

                    // collect active track metadata for SignallingEvent::Offer
                    let mut tracks = vec![];
                    for outbound in self.outbound.values().filter(|o| o.subscriber == peer_slot) {
                        match outbound.state {
                            OutboundState::NegotiatingOpen(mid) | OutboundState::Open(mid) => {
                                tracks.push(TrackMapping {
                                    mid: mid.into(),
                                    id: TrackId(outbound.source.data().as_ffi()),
                                });
                            }
                            OutboundState::Pending
                            | OutboundState::CancellingOpen(_)
                            | OutboundState::PendingClose(_)
                            | OutboundState::NegotiatingClose(_) => {}
                        }
                    }

                    events.push((
                        user_id,
                        SignallingEvent::Offer {
                            sdp: applied.sdp,
                            tracks,
                        },
                    ));
                }
                Ok(OutboundApplyOutcome::AlreadyClosed(slots)) => {
                    for slot in slots {
                        self.outbound.remove(slot);
                    }
                }
                Ok(OutboundApplyOutcome::None) => {}
                Err(e) => {
                    let user_id = self.peers[peer_slot].user_id();
                    warn!(
                        channel_id = ?self.channel_id,
                        ?peer_slot,
                        %user_id,
                        error = %e,
                        "Failed to apply outbound SDP changes, disconnecting peer"
                    );
                    self.peers[peer_slot].disconnect();
                    self.unpause(peer_slot);
                }
            }
        }

        events
    }

    /// whether `subscriber` is permitted to see and receive `inbound`
    fn can_receive_track(&self, subscriber: PeerSlot, inbound: &Inbound) -> bool {
        if inbound.publisher == subscriber {
            return false;
        }
        let Some(whisper) = &inbound.metadata.whisper else {
            return true;
        };
        self.peers
            .get(subscriber)
            .is_some_and(|p| whisper.user_ids.contains(&p.user_id()))
    }

    /// ensure `subscriber` has an active outbound subscription for `source`
    fn subscribe_outbound(&mut self, subscriber: PeerSlot, source: InboundSlot) {
        let Some(inbound) = self.inbound.get(source) else {
            return;
        };
        if !self.can_receive_track(subscriber, inbound) {
            return;
        }

        for (_, out) in self.outbound.iter_mut() {
            if out.subscriber == subscriber && out.source == source {
                match out.state {
                    OutboundState::Pending
                    | OutboundState::NegotiatingOpen(_)
                    | OutboundState::Open(_) => return,
                    OutboundState::PendingClose(mid) => {
                        out.state = OutboundState::Open(mid);
                        return;
                    }
                    OutboundState::CancellingOpen(mid) => {
                        out.state = OutboundState::NegotiatingOpen(mid);
                        return;
                    }
                    OutboundState::NegotiatingClose(_) => {}
                }
            }
        }

        self.outbound.insert(Outbound {
            subscriber,
            source,
            state: OutboundState::Pending,
        });
    }

    /// cancel or schedule closure of an outbound subscription
    fn cancel_outbound(&mut self, out_id: OutboundSlot) {
        let Some(out) = self.outbound.get_mut(out_id) else {
            return;
        };
        match out.state {
            OutboundState::Pending => {
                self.outbound.remove(out_id);
            }
            OutboundState::NegotiatingOpen(mid) => {
                out.state = OutboundState::CancellingOpen(mid);
            }
            OutboundState::Open(mid) => {
                out.state = OutboundState::PendingClose(mid);
            }
            OutboundState::CancellingOpen(_)
            | OutboundState::PendingClose(_)
            | OutboundState::NegotiatingClose(_) => {}
        }
    }

    fn handle_peer_event(
        &mut self,
        peer_slot: PeerSlot,
        event: SEvent,
        events: &mut Vec<(UserId, SignallingEvent)>,
    ) {
        let Some(peer) = self.peers.get_mut(peer_slot) else {
            // warn, this should only be called with existing peers
            return;
        };

        let peer_user_id = peer.user_id();

        peer.handle_event(&event);

        match event {
            SEvent::Connected => {
                debug!(channel_id = ?self.channel_id, "Peer connected");

                // Broadcast tracks of other users visible to the newly connected peer
                let tracks_by_user: HashMap<UserId, Vec<TrackAnnouncement>> = self
                    .inbound
                    .iter()
                    .filter(|(_, t)| self.can_receive_track(peer_slot, t))
                    .fold(HashMap::new(), |mut acc, (track_id, t)| {
                        let user_id = self.peers[t.publisher].user_id();
                        acc.entry(user_id).or_default().push(TrackAnnouncement {
                            inner: t.metadata().clone(),
                            id: TrackId(track_id.data().as_ffi()),
                        });
                        acc
                    });

                for (user_id, tracks) in tracks_by_user {
                    events.push((
                        peer_user_id,
                        SignallingEvent::Tracks {
                            user_id,
                            added: tracks,
                            removed: vec![],
                        },
                    ));
                }

                // Subscribe the new peer to other peers' implicit tracks it is allowed to receive
                let implicit_tracks: Vec<InboundSlot> = self
                    .inbound
                    .iter()
                    .filter(|(_, t)| self.can_receive_track(peer_slot, t) && t.is_implicit())
                    .map(|(track_id, _)| track_id)
                    .collect();
                for track_id in implicit_tracks {
                    self.subscribe_outbound(peer_slot, track_id);
                }

                // Broadcast tracks of the newly connected peer to authorized users if any exist
                for target_peer in self.peers.keys() {
                    if target_peer == peer_slot {
                        continue;
                    }
                    let visible_tracks: Vec<TrackAnnouncement> = self
                        .inbound
                        .iter()
                        .filter(|(_, t)| {
                            t.publisher == peer_slot && self.can_receive_track(target_peer, t)
                        })
                        .map(|(track_id, t)| TrackAnnouncement {
                            inner: t.metadata().clone(),
                            id: TrackId(track_id.data().as_ffi()),
                        })
                        .collect();
                    if !visible_tracks.is_empty() {
                        events.push((
                            self.peer_user_id(target_peer),
                            SignallingEvent::Tracks {
                                user_id: peer_user_id,
                                added: visible_tracks,
                                removed: vec![],
                            },
                        ));
                    }
                }
            }

            // media events
            SEvent::MediaAdded(media) => {
                debug!(channel_id = ?self.channel_id, mid = ?media.mid, "Media added");
                let mid = media.mid.into();
                if let Some(track_id) = peer.mapping().lookup_inbound_track(mid) {
                    if let Some(inbound) = self.inbound.get_mut(track_id) {
                        inbound.state = TrackState::Open(mid);
                    }
                }
            }
            SEvent::MediaData(media) => {
                trace!(channel_id = ?self.channel_id, mid = ?media.mid, "Media data");
                let mid = media.mid.into();
                let Some(track_id) = peer.mapping().lookup_inbound_track(mid) else {
                    trace!("no mapping");
                    return;
                };

                let (kind, key, rid_matches) = if let Some(inbound) = self.inbound.get_mut(track_id)
                {
                    let rid_ok = match media.rid {
                        None => true,
                        Some(rid) => {
                            let active = *inbound.active_rid.get_or_insert(rid);
                            active == rid
                        }
                    };
                    (inbound.kind(), inbound.metadata.key.clone(), rid_ok)
                } else {
                    trace!("no inbound");
                    return;
                };
                if !rid_matches {
                    return;
                }

                // permission checks
                let perms = peer.permissions();
                let can_send = match (kind, &key) {
                    (MediaKind::Audio, TrackKey::User) => perms.audio,
                    _ => perms.video,
                };
                if !can_send {
                    trace!(?kind, ?key, "cant send");
                    return;
                }

                // get open, authorized subscribers
                let mut subscriber_peers = Vec::new();
                let inbound = &self.inbound[track_id];
                for (outbound_id, outbound) in self.outbound.iter() {
                    if outbound.source == track_id
                        && outbound.state.is_open()
                        && self.can_receive_track(outbound.subscriber, inbound)
                    {
                        subscriber_peers.push((outbound.subscriber, outbound_id));
                    }
                }

                for (sub_peer_id, outbound_id) in subscriber_peers {
                    let wrote = if let Some(target) = self.peers.get_mut(sub_peer_id) {
                        let target_perms = target.permissions();

                        // if target is deafened and track is audio, skip writing
                        if kind == MediaKind::Audio && target_perms.deaf {
                            false
                        } else {
                            trace!(user_id = ?target.user_id(), "write media");
                            target.write_media(outbound_id, &media)
                        }
                    } else {
                        false
                    };

                    if wrote {
                        self.unpause(sub_peer_id);
                    }
                }
            }
            SEvent::KeyframeRequest(keyframe_request) => {
                debug!(channel_id = ?self.channel_id, mid = ?keyframe_request.mid, "Keyframe request");
                let mid = keyframe_request.mid.into();

                let Some(outbound_track_id) = peer.mapping().lookup_outbound_track(mid) else {
                    return;
                };
                let Some(outbound) = self.outbound.get(outbound_track_id) else {
                    return;
                };
                let inbound_track_id = outbound.source;

                let Some(inbound) = self.inbound.get(inbound_track_id) else {
                    return;
                };
                let publisher_id = inbound.publisher;
                let rid = keyframe_request.rid.map(Into::into).or(inbound.active_rid);

                let sent = if let Some(publisher) = self.peers.get_mut(publisher_id) {
                    matches!(
                        publisher.request_keyframe(inbound_track_id, rid, keyframe_request.kind),
                        Ok(true)
                    )
                } else {
                    false
                };

                if sent {
                    self.unpause(publisher_id);
                }
            }

            // these two events are handled inside peer
            SEvent::ChannelOpen(channel_id, label) => {
                debug!(channel_id = ?self.channel_id, dc_id = ?channel_id, label = %label, "Data channel opened");
            }
            SEvent::ChannelClose(channel_id) => {
                debug!(channel_id = ?self.channel_id, dc_id = ?channel_id, "Data channel closed");
            }

            SEvent::PeerStats(stats) => {
                if let Some(metrics) = &self.metrics {
                    peer.stats_mut().peer_stats(&stats, metrics);
                }
            }
            SEvent::MediaIngressStats(stats) => {
                if let Some(metrics) = &self.metrics {
                    peer.stats_mut().media_ingress(&stats, metrics);
                }
            }
            SEvent::MediaEgressStats(stats) => {
                if let Some(metrics) = &self.metrics {
                    peer.stats_mut().media_egress(&stats, metrics);
                }
            }

            SEvent::ChannelData(data) => {
                debug!(channel_id = ?self.channel_id, dc_id = ?data.id, "Data channel data");

                // speaking data
                if self.peers[peer_slot].datachannels().speaking() == Some(data.id) {
                    let Ok(mut speaking) = SpeakingDatagram::decode(&mut &data.data[..]) else {
                        return;
                    };

                    let track_id = InboundSlot::from(slotmap::KeyData::from_ffi(speaking.track_id.0));
                    let Some(track) = self.inbound.get(track_id) else {
                        return;
                    };

                    if track.publisher != peer_slot {
                        return;
                    }

                    // enforce publisher permissions
                    let perms = self.peers[peer_slot].permissions();
                    let can_send = match (track.kind(), &track.metadata.key) {
                        (MediaKind::Audio, TrackKey::User) => perms.audio,
                        _ => perms.video,
                    };

                    if !can_send {
                        return;
                    }

                    // strip speaking flags the publisher is not authorized to set
                    if !self.peers[peer_slot].voice_state().can_use_priority() {
                        speaking.flags.remove(SpeakingFlags::PRIORITY);
                    }
                    speaking.flags.remove(SpeakingFlags::BROADCAST);

                    let mut buf = Vec::with_capacity(9);
                    speaking.encode(&mut buf);

                    let track_kind = track.kind();
                    let subscribers: Vec<PeerSlot> = self
                        .outbound
                        .values()
                        .filter(|outbound| {
                            outbound.source == track_id
                                && outbound.state.is_open()
                                && self.can_receive_track(outbound.subscriber, track)
                        })
                        .map(|outbound| outbound.subscriber)
                        .collect();

                    let mut to_unpause = Vec::new();
                    for sub in subscribers {
                        let Some(target_peer) = self.peers.get_mut(sub) else {
                            continue;
                        };
                        let target_perms = target_peer.permissions();

                        // if target is deafened and track is audio, skip writing speaking indicator
                        if track_kind == MediaKind::Audio && target_perms.deaf {
                            continue;
                        }

                        if let Some(chan) = target_peer.datachannels().speaking() {
                            if let Some(mut c) = target_peer.rtc_mut().channel(chan) {
                                if c.write(true, &buf).is_ok() {
                                    to_unpause.push(sub);
                                }
                            }
                        }
                    }

                    for sub in to_unpause {
                        self.unpause(sub);
                    }
                }
            }

            _ => {}
        }
    }
}

/// reset or drop an outbound track whose open mid came from a rolled-back local offer
fn roll_back_opened_outbound(
    outbound: &mut SlotMap<OutboundSlot, Outbound>,
    peer: PeerSlot,
    mid: SMid,
) {
    let mut to_remove = None;
    for (slot, out) in outbound.iter_mut() {
        if out.subscriber == peer {
            match out.state {
                OutboundState::NegotiatingOpen(m) if m == mid => {
                    out.state = OutboundState::Pending;
                    return;
                }
                OutboundState::CancellingOpen(m) if m == mid => {
                    to_remove = Some(slot);
                    break;
                }
                _ => {}
            }
        }
    }
    if let Some(slot) = to_remove {
        outbound.remove(slot);
    }
}

/// restore a closing outbound track whose `stop_media` came from a rolled-back local offer
fn roll_back_closed_outbound(
    outbound: &mut SlotMap<OutboundSlot, Outbound>,
    peer: PeerSlot,
    mid: SMid,
) {
    for (_, out) in outbound.iter_mut() {
        if out.subscriber == peer && out.state == OutboundState::NegotiatingClose(mid) {
            out.state = OutboundState::PendingClose(mid);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use common::v1::types::{
        ConnectionId, SessionId,
        misc::Time,
        voice::{
            SessionDescription, SubscriptionUpdate, TrackCreate, TrackMetadata,
            internal::SfuVoiceFlags,
        },
    };
    use str0m::{Candidate, RtcConfig};

    use super::*;

    fn test_voice_state(user_id: UserId) -> SfuVoiceState {
        SfuVoiceState {
            user_id,
            session_id: SessionId::new(),
            connection_id: ConnectionId::new(),
            joined_at: Time::now_utc(),
            flags: SfuVoiceFlags::Video,
        }
    }

    fn test_sfu_rtc() -> Rtc {
        let mut rtc = RtcConfig::new().set_ice_lite(true).build(Instant::now());
        rtc.add_local_candidate(
            Candidate::host(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 56000), "udp")
                .unwrap(),
        );
        rtc
    }

    fn test_client_rtc() -> Rtc {
        let mut rtc = RtcConfig::new().build(Instant::now());
        rtc.add_local_candidate(
            Candidate::host(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 56001), "udp")
                .unwrap(),
        );
        rtc
    }

    fn make_client_offer_with_audio(client: &mut Rtc) -> (SessionDescription, SMid, str0m::change::SdpPendingOffer) {
        let mut api = client.sdp_api();
        let mid = api.add_media(
            str0m::media::MediaKind::Audio,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (offer, pending) = api.apply().unwrap();
        (SessionDescription(offer.to_sdp_string()), mid, pending)
    }

    fn accept_sfu_offer_on_client(client: &mut Rtc, sdp: &SessionDescription) -> SessionDescription {
        let offer = str0m::change::SdpOffer::from_sdp_string(sdp).unwrap();
        let answer = client.sdp_api().accept_offer(offer).unwrap();
        SessionDescription(answer.to_sdp_string())
    }

    #[test]
    fn implicit_tracks_do_not_self_subscribe_or_duplicate_and_wait_for_initial_offer() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let peer_a = call.create_peer(test_voice_state(UserId::new()), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(UserId::new()), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let mut client_b = test_client_rtc();

        // Peer A sends initial offer with implicit user audio track
        let (offer_a, mid_a, pending_a) = make_client_offer_with_audio(&mut client_a);
        let events = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_a.into(),
                }],
            },
        );
        let answer_a = events
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_a => Some(sdp.clone()),
                _ => None,
            })
            .expect("peer A should get an answer");
        client_a
            .sdp_api()
            .accept_answer(
                pending_a,
                str0m::change::SdpAnswer::from_sdp_string(&answer_a).unwrap(),
            )
            .unwrap();

        // Peer B has NOT sent its initial offer yet, so SFU must NOT send a premature offer to Peer B
        let neg_events = call.process_sdp_negotiations();
        assert!(neg_events.is_empty());

        // Firing Connected for Peer A must NOT subscribe Peer A to its own mic
        let mut sig_events = Vec::new();
        call.handle_peer_event(peer_a, SEvent::Connected, &mut sig_events);
        assert_eq!(
            call.outbound
                .values()
                .filter(|o| o.subscriber == peer_a)
                .count(),
            0
        );

        // Peer B sends initial offer, then Connected fires for Peer B -> still only 1 outbound sub to Peer A's mic
        let (offer_b, mid_b, pending_b) = make_client_offer_with_audio(&mut client_b);
        let events = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: offer_b,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_b.into(),
                }],
            },
        );
        let answer_b = events
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .expect("peer B should get an answer");
        client_b
            .sdp_api()
            .accept_answer(
                pending_b,
                str0m::change::SdpAnswer::from_sdp_string(&answer_b).unwrap(),
            )
            .unwrap();

        call.handle_peer_event(peer_b, SEvent::Connected, &mut sig_events);
        assert_eq!(
            call.outbound
                .values()
                .filter(|o| o.subscriber == peer_b)
                .count(),
            1
        );
        assert_eq!(
            call.outbound
                .values()
                .filter(|o| o.subscriber == peer_a)
                .count(),
            1
        );

        // Now both peers have remote descriptions, so SFU negotiates both outbound tracks
        let neg_events = call.process_sdp_negotiations();
        assert_eq!(neg_events.len(), 2);
    }

    #[test]
    fn outbound_close_waits_for_its_own_close_offer_and_survives_rollback() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let user_a = UserId::new();
        let user_b = UserId::new();
        let peer_a = call.create_peer(test_voice_state(user_a), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(user_b), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let mut client_b = test_client_rtc();

        // Both send initial offers with audio
        let (offer_a, mid_a, pending_a) = make_client_offer_with_audio(&mut client_a);
        let ev = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_a.into(),
                }],
            },
        );
        let ans_a = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_a => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_a
            .sdp_api()
            .accept_answer(
                pending_a,
                str0m::change::SdpAnswer::from_sdp_string(&ans_a).unwrap(),
            )
            .unwrap();

        let (offer_b, mid_b, pending_b) = make_client_offer_with_audio(&mut client_b);
        let ev = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: offer_b,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_b.into(),
                }],
            },
        );
        let ans_b = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b,
                str0m::change::SdpAnswer::from_sdp_string(&ans_b).unwrap(),
            )
            .unwrap();

        // SFU offers A's track to B and B's track to A (both become NegotiatingOpen)
        let neg = call.process_sdp_negotiations();
        let offer_to_b = neg
            .iter()
            .find_map(|(u, e)| match e {
                SignallingEvent::Offer { sdp, tracks } if *u == user_b => {
                    Some((sdp.clone(), tracks.clone()))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(offer_to_b.1.len(), 1);
        let track_a_id = offer_to_b.1[0].id;

        // While the OPEN offer to B is still in flight, B unsubscribes -> must become CancellingOpen
        call.handle_signalling(
            peer_b,
            SignallingCommand::Subscribe(SubscriptionUpdate {
                add: vec![],
                remove: vec![track_a_id],
            }),
        );
        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap();
        assert!(matches!(out_b.state, OutboundState::CancellingOpen(_)));

        // B answers the OPEN offer -> track must move to PendingClose (NOT be deleted yet!)
        let ans_from_b = accept_sfu_offer_on_client(&mut client_b, &offer_to_b.0);
        call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans_from_b });
        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap();
        assert!(matches!(out_b.state, OutboundState::PendingClose(_)));

        // Next negotiation sends stop_media offer (tracks list excludes closing track) -> NegotiatingClose
        let neg_close = call.process_sdp_negotiations();
        let close_offer_to_b = neg_close
            .iter()
            .find_map(|(u, e)| match e {
                SignallingEvent::Offer { sdp, tracks } if *u == user_b => {
                    Some((sdp.clone(), tracks.clone()))
                }
                _ => None,
            })
            .expect("peer B should receive close offer");
        assert!(close_offer_to_b.1.is_empty());
        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap();
        assert!(matches!(out_b.state, OutboundState::NegotiatingClose(_)));

        // Repeated negotiation while awaiting answer does NOT re-send or spam
        assert!(call.process_sdp_negotiations().is_empty());

        // B answers the close offer -> outbound track and its mapping are removed cleanly
        let ans_close = accept_sfu_offer_on_client(&mut client_b, &close_offer_to_b.0);
        call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans_close });
        assert_eq!(
            call.outbound
                .values()
                .filter(|o| o.subscriber == peer_b)
                .count(),
            0
        );
    }

    #[test]
    fn remove_peer_closes_subscriber_outbound_tracks_and_emits_tracks_removed() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let user_a = UserId::new();
        let user_b = UserId::new();
        let peer_a = call.create_peer(test_voice_state(user_a), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(user_b), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let mut client_b = test_client_rtc();

        let (offer_a, mid_a, pending_a) = make_client_offer_with_audio(&mut client_a);
        let ev = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_a.into(),
                }],
            },
        );
        let ans_a = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_a => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_a
            .sdp_api()
            .accept_answer(
                pending_a,
                str0m::change::SdpAnswer::from_sdp_string(&ans_a).unwrap(),
            )
            .unwrap();

        let (offer_b, mid_b, pending_b) = make_client_offer_with_audio(&mut client_b);
        let ev = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: offer_b,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_b.into(),
                }],
            },
        );
        let ans_b = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b,
                str0m::change::SdpAnswer::from_sdp_string(&ans_b).unwrap(),
            )
            .unwrap();

        // Open A's track to B
        let neg = call.process_sdp_negotiations();
        let offer_to_b = neg
            .iter()
            .find_map(|(u, e)| match e {
                SignallingEvent::Offer { sdp, .. } if *u == user_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        let ans_from_b = accept_sfu_offer_on_client(&mut client_b, &offer_to_b);
        call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans_from_b });

        // Disconnect and remove peer A
        let removed = call.remove_peer(peer_a).expect("peer A should exist");
        assert_eq!(removed.user_id, user_a);
        assert!(!removed.disconnect_requested);
        assert!(removed.events.iter().any(|(u, e)| {
            *u == user_b
                && matches!(
                    e,
                    SignallingEvent::Tracks {
                        user_id,
                        added,
                        removed
                    } if *user_id == user_a && added.is_empty() && removed.len() == 1
                )
        }));

        // B's outbound track for A should now be PendingClose, ready for stop_media negotiation
        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .expect("outbound track should stay PendingClose until stop_media is negotiated");
        assert!(matches!(out_b.state, OutboundState::PendingClose(_)));
    }

    #[test]
    fn drain_unpauses_on_signalling_and_handles_disconnected_peer() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let peer_a = call.create_peer(test_voice_state(UserId::new()), test_sfu_rtc());
        let mut client_a = test_client_rtc();

        // Initial drain pauses peer_a
        let d1 = call.drain();
        assert!(d1.timeouts.contains_key(&peer_a));
        assert!(call.paused.contains(&peer_a));

        // Signalling offer must unpause peer_a
        let (offer_a, mid_a, _) = make_client_offer_with_audio(&mut client_a);
        call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_a.into(),
                }],
            },
        );
        assert!(!call.paused.contains(&peer_a));

        // Draining again polls peer_a and re-pauses it with a fresh timeout
        let d2 = call.drain();
        assert!(d2.timeouts.contains_key(&peer_a));
        assert!(call.paused.contains(&peer_a));
    }

    #[test]
    fn offer_collision_rolls_back_open_cancelling_and_closing_outbound_tracks() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let user_a = UserId::new();
        let user_b = UserId::new();
        let peer_a = call.create_peer(test_voice_state(user_a), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(user_b), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let mut client_b = test_client_rtc();

        // Peer A publishes an audio track and a video track
        let mut api_a = client_a.sdp_api();
        let mid_a_audio = api_a.add_media(
            str0m::media::MediaKind::Audio,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let mid_a_video = api_a.add_media(
            str0m::media::MediaKind::Video,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (offer_a, pending_a) = api_a.apply().unwrap();
        let ev = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: SessionDescription(offer_a.to_sdp_string()),
                tracks: vec![
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Audio,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_a_audio.into(),
                    },
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Video,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_a_video.into(),
                    },
                ],
            },
        );
        let ans_a = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_a => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_a
            .sdp_api()
            .accept_answer(
                pending_a,
                str0m::change::SdpAnswer::from_sdp_string(&ans_a).unwrap(),
            )
            .unwrap();

        let video_track_id = ev
            .iter()
            .find_map(|(_, e)| match e {
                SignallingEvent::Tracks { added, .. } => added
                    .iter()
                    .find(|t| t.inner.kind == MediaKind::Video)
                    .map(|t| t.id),
                _ => None,
            })
            .unwrap();

        // Peer B sends initial offer with audio
        let (offer_b, mid_b, pending_b) = make_client_offer_with_audio(&mut client_b);
        let ev = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: offer_b,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_b.into(),
                }],
            },
        );
        let ans_b = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b,
                str0m::change::SdpAnswer::from_sdp_string(&ans_b).unwrap(),
            )
            .unwrap();

        // Open A's audio on B completely first so we can later test NegotiatingClose rollback
        let neg = call.process_sdp_negotiations();
        let offer_to_b = neg
            .iter()
            .find_map(|(u, e)| match e {
                SignallingEvent::Offer { sdp, tracks } if *u == user_b => {
                    Some((sdp.clone(), tracks.clone()))
                }
                _ => None,
            })
            .unwrap();
        let audio_track_id = offer_to_b.1[0].id;
        let ans_from_b = accept_sfu_offer_on_client(&mut client_b, &offer_to_b.0);
        call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans_from_b });

        // Now B subscribes to A's video AND unsubscribes from A's audio simultaneously
        call.handle_signalling(
            peer_b,
            SignallingCommand::Subscribe(SubscriptionUpdate {
                add: vec![video_track_id],
                remove: vec![audio_track_id],
            }),
        );

        // SFU generates a combined offer (opening video + closing audio)
        let neg2 = call.process_sdp_negotiations();
        assert!(neg2.iter().any(|(u, _)| *u == user_b));

        // Before B answers, B cancels video -> CancellingOpen, while audio is NegotiatingClose
        call.handle_signalling(
            peer_b,
            SignallingCommand::Subscribe(SubscriptionUpdate {
                add: vec![],
                remove: vec![video_track_id],
            }),
        );

        // B sends a colliding offer (adding a video track of its own)
        let mut api_b2 = client_b.sdp_api();
        let mid_b_video = api_b2.add_media(
            str0m::media::MediaKind::Video,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (colliding_offer_b, pending_b2) = api_b2.apply().unwrap();
        let ev_collide = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: SessionDescription(colliding_offer_b.to_sdp_string()),
                tracks: vec![
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Audio,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_b.into(),
                    },
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Video,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_b_video.into(),
                    },
                ],
            },
        );
        let ans_collide = ev_collide
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b2,
                str0m::change::SdpAnswer::from_sdp_string(&ans_collide).unwrap(),
            )
            .unwrap();

        // After rollback:
        // - video (was CancellingOpen) MUST have been dropped immediately (not resurrected!)
        // - audio (was NegotiatingClose) MUST have rolled back to PendingClose
        assert!(call.peers[peer_b].is_alive());
        let b_outbounds: Vec<_> = call
            .outbound
            .values()
            .filter(|o| o.subscriber == peer_b)
            .collect();
        assert_eq!(b_outbounds.len(), 1);
        assert!(matches!(b_outbounds[0].state, OutboundState::PendingClose(_)));

        // Next negotiation either retries stop_media (if str0m rolled back the stop) or
        // sees AlreadyClosed (if str0m already rejected the stopped mid in ans_collide).
        // Either way, peer B stays alive and the track finishes closing cleanly!
        let retry_close = call.process_sdp_negotiations();
        assert!(call.peers[peer_b].is_alive());
        if let Some((sdp, tracks)) = retry_close.iter().find_map(|(u, e)| match e {
            SignallingEvent::Offer { sdp, tracks } if *u == user_b => {
                Some((sdp.clone(), tracks.clone()))
            }
            _ => None,
        }) {
            assert!(tracks.is_empty());
            let ans = accept_sfu_offer_on_client(&mut client_b, &sdp);
            call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans });
        }
        assert_eq!(
            call.outbound
                .values()
                .filter(|o| o.subscriber == peer_b)
                .count(),
            0,
            "audio outbound track should be fully removed after close completes; ans_collide:\n{}",
            ans_collide.0
        );
    }

    #[test]
    fn offer_collision_rolls_back_negotiating_open_back_to_pending() {
        let mut call = ShardCall::new(ChannelId::new(), None);
        let user_a = UserId::new();
        let user_b = UserId::new();
        let peer_a = call.create_peer(test_voice_state(user_a), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(user_b), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let mut client_b = test_client_rtc();

        // Both send initial offers with audio
        let (offer_a, mid_a, pending_a) = make_client_offer_with_audio(&mut client_a);
        let ev = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_a.into(),
                }],
            },
        );
        let ans_a = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_a => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_a
            .sdp_api()
            .accept_answer(
                pending_a,
                str0m::change::SdpAnswer::from_sdp_string(&ans_a).unwrap(),
            )
            .unwrap();

        let (offer_b, mid_b, pending_b) = make_client_offer_with_audio(&mut client_b);
        let ev = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: offer_b,
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid_b.into(),
                }],
            },
        );
        let ans_b = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b,
                str0m::change::SdpAnswer::from_sdp_string(&ans_b).unwrap(),
            )
            .unwrap();

        // SFU offers A's audio to B -> NegotiatingOpen(mid)
        let neg = call.process_sdp_negotiations();
        assert!(neg.iter().any(|(u, _)| *u == user_b));
        let orig_mid = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap()
            .state
            .mid()
            .unwrap();
        assert!(call.peers[peer_b].mapping().lookup_outbound_track(orig_mid).is_some());

        // B sends a colliding offer instead of answering -> must roll back to Pending and clear mapping
        let mut api_b2 = client_b.sdp_api();
        let mid_b_video = api_b2.add_media(
            str0m::media::MediaKind::Video,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (colliding_offer_b, pending_b2) = api_b2.apply().unwrap();
        let ev = call.handle_signalling(
            peer_b,
            SignallingCommand::Offer {
                sdp: SessionDescription(colliding_offer_b.to_sdp_string()),
                tracks: vec![
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Audio,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_b.into(),
                    },
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Video,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_b_video.into(),
                    },
                ],
            },
        );
        let ans = ev
            .iter()
            .find_map(|(p, e)| match e {
                SignallingEvent::Answer { sdp } if *p == peer_b => Some(sdp.clone()),
                _ => None,
            })
            .unwrap();
        client_b
            .sdp_api()
            .accept_answer(
                pending_b2,
                str0m::change::SdpAnswer::from_sdp_string(&ans).unwrap(),
            )
            .unwrap();

        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap();
        assert_eq!(out_b.state, OutboundState::Pending);
        assert!(call.peers[peer_b].mapping().lookup_outbound_track(orig_mid).is_none());

        // Re-negotiating offers A's audio to B again and completes cleanly
        let retry = call.process_sdp_negotiations();
        let retry_sdp = retry
            .iter()
            .find_map(|(u, e)| match e {
                SignallingEvent::Offer { sdp, .. } if *u == user_b => Some(sdp.clone()),
                _ => None,
            })
            .expect("peer B should receive re-offered audio track");
        let ans_from_b = accept_sfu_offer_on_client(&mut client_b, &retry_sdp);
        call.handle_signalling(peer_b, SignallingCommand::Answer { sdp: ans_from_b });

        let out_b = call
            .outbound
            .values()
            .find(|o| o.subscriber == peer_b)
            .unwrap();
        assert!(out_b.state.is_open());
    }

    #[test]
    fn offer_rejects_bogus_or_kind_mismatched_tracks_and_enforces_whisper() {
        use common::v1::types::voice::{Mid, TrackWhisper};

        let mut call = ShardCall::new(ChannelId::new(), None);
        let user_a = UserId::new();
        let user_b = UserId::new();
        let user_c = UserId::new();
        let peer_a = call.create_peer(test_voice_state(user_a), test_sfu_rtc());
        let peer_b = call.create_peer(test_voice_state(user_b), test_sfu_rtc());
        let peer_c = call.create_peer(test_voice_state(user_c), test_sfu_rtc());

        let mut client_a = test_client_rtc();
        let (offer_a, mid_a, _pending_a) = make_client_offer_with_audio(&mut client_a);

        // Offer contains:
        // 1. A nonexistent mid "bogus"
        // 2. The real audio mid declared as Video (kind mismatch)
        // 3. The real audio mid declared properly as Audio whispered only to user_b
        let ev = call.handle_signalling(
            peer_a,
            SignallingCommand::Offer {
                sdp: offer_a,
                tracks: vec![
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Audio,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: Mid::new("bogus"),
                    },
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Video,
                            key: TrackKey::User,
                            whisper: None,
                        },
                        mid: mid_a.into(),
                    },
                    TrackCreate {
                        inner: TrackMetadata {
                            kind: MediaKind::Audio,
                            key: TrackKey::User,
                            whisper: Some(TrackWhisper {
                                user_ids: vec![user_b],
                            }),
                        },
                        mid: mid_a.into(),
                    },
                ],
            },
        );

        // Only the 1 valid whispered audio track should exist
        assert_eq!(call.inbound.len(), 1);
        let track_id = TrackId(call.inbound.keys().next().unwrap().data().as_ffi());

        // Publisher (peer_a) and whisper target (peer_b) get the announcement; peer_c does NOT
        assert!(ev.iter().any(|(p, e)| *p == peer_a && matches!(e, SignallingEvent::Tracks { added, .. } if added.len() == 1)));
        assert!(ev.iter().any(|(p, e)| *p == peer_b && matches!(e, SignallingEvent::Tracks { added, .. } if added.len() == 1)));
        assert!(!ev.iter().any(|(p, e)| *p == peer_c && matches!(e, SignallingEvent::Tracks { .. })));

        // Only peer_b should be implicitly subscribed; peer_c trying to Subscribe must be ignored
        assert_eq!(call.outbound.values().filter(|o| o.subscriber == peer_b).count(), 1);
        assert_eq!(call.outbound.values().filter(|o| o.subscriber == peer_c).count(), 0);

        call.handle_signalling(
            peer_c,
            SignallingCommand::Subscribe(SubscriptionUpdate {
                add: vec![track_id],
                remove: vec![],
            }),
        );
        assert_eq!(call.outbound.values().filter(|o| o.subscriber == peer_c).count(), 0);
    }

    #[test]
    fn voice_state_update_cannot_bypass_suppress_or_drop_video_permission() {
        use common::v1::types::voice::VoiceStateUpdate;

        let channel_id = ChannelId::new();
        let mut call = ShardCall::new(channel_id, None);

        // Suppressed peer without Video permission
        let mut suppressed_state = test_voice_state(UserId::new());
        suppressed_state.flags = SfuVoiceFlags::Suppress;
        let peer_suppressed = call.create_peer(suppressed_state, test_sfu_rtc());

        call.handle_signalling(
            peer_suppressed,
            SignallingCommand::VoiceState {
                state: VoiceStateUpdate {
                    channel_id,
                    self_deaf: false,
                    self_mute: false,
                    self_video: true,
                    screenshare: None,
                },
            },
        );
        assert!(!call.peers[peer_suppressed].permissions().video);
        assert!(!call.peers[peer_suppressed].permissions().audio);

        // Permitted peer with camera off (self_video: false) must still be allowed to screenshare
        let peer_permitted = call.create_peer(test_voice_state(UserId::new()), test_sfu_rtc());
        call.handle_signalling(
            peer_permitted,
            SignallingCommand::VoiceState {
                state: VoiceStateUpdate {
                    channel_id,
                    self_deaf: false,
                    self_mute: false,
                    self_video: false,
                    screenshare: None,
                },
            },
        );
        assert!(call.peers[peer_permitted].permissions().video);
    }
}
