use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use crate::{
    client::webrtc::{
        PeerChange, Webrtc,
        signalling::AnswerOutcome,
        track::{Inbound, Outbound, TrackState},
    },
    metrics::ShardMetrics,
    prelude::*,
};

use common::{
    v1::types::voice::{
        MediaKind, TrackAnnouncement, TrackId, TrackKey, TrackMapping,
        datachannel::{Datagram, SpeakingDatagram},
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

    pub fn remove_peer(&mut self, peer_slot: PeerSlot) {
        if let Some(peer) = self.peers.remove(peer_slot) {
            info!(user_id = %peer.user_id(), channel_id = %self.channel_id, "remove peer");
            if let Some(metrics) = &self.metrics {
                metrics.peer_removed(peer.stats().bwe_tx());
            }
            let user_id = peer.user_id();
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

            self.inbound.retain(|_, t| t.publisher != peer_slot);

            // remove this peer's subscriptions to other peers' tracks and other peers' subscriptions to this peer's tracks
            self.outbound
                .retain(|_, o| o.subscriber != peer_slot && !tracks_to_remove.contains(&o.source));
        } else {
            // TODO: warn
        }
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
            SignallingCommand::Disconnect => self.peers[peer].disconnect(),
            SignallingCommand::VoiceState { state } => self.peers[peer].update_voice_state(state),
            SignallingCommand::Offer { sdp, tracks } => {
                match self.peers[peer].handle_offer(sdp) {
                    Ok(offer) => {
                        let publisher_user_id = self.peers[peer].user_id();

                        // the peer's offer rolled back our offer, so these tracks were
                        // never negotiated and have to be offered again
                        for mid in offer.rolled_back {
                            roll_back_outbound(&mut self.outbound, peer, mid);
                            self.peers[peer].mapping_mut().remove_outbound_by_mid(mid);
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

                            incoming_mids.insert(mid);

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
                            } else {
                                let track_id = self.inbound.insert(Inbound {
                                    publisher: peer,
                                    metadata: track.inner.clone(),
                                    state: TrackState::Open(mid),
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

                        // remove dead tracks
                        for (track_id, mid) in dead_tracks {
                            self.inbound.remove(track_id);
                            self.peers[peer].mapping_mut().remove_inbound_by_mid(mid);

                            // the peer is no longer publishing these tracks
                            // remove associated outbound subscriptions
                            let mut dead_outbound = Vec::new();
                            for (out_id, out) in self.outbound.iter() {
                                if out.source == track_id {
                                    dead_outbound.push(out_id);
                                }
                            }
                            for out_id in dead_outbound {
                                self.outbound.remove(out_id);
                            }
                        }

                        // subscribe other peers to newly added implicit tracks
                        for track_id in implicit_tracks {
                            let target_peers: Vec<_> =
                                self.peers.keys().filter(|&k| k != peer).collect();
                            for target_peer in target_peers {
                                self.subscribe_outbound(target_peer, track_id);
                            }
                        }

                        // broadcast Tracks events to everyone in the channel when tracks changed
                        if !added_tracks.is_empty() || !removed_tracks.is_empty() {
                            for peer_slot in self.peers.keys() {
                                events.push((
                                    peer_slot,
                                    SignallingEvent::Tracks {
                                        user_id: publisher_user_id,
                                        added: added_tracks.clone(),
                                        removed: removed_tracks.clone(),
                                    },
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Failed to handle offer: {:?}", e);
                    }
                }
            }
            SignallingCommand::Answer { sdp } => {
                match self.peers[peer].handle_answer(sdp) {
                    Ok(AnswerOutcome::Accepted) => {}
                    Ok(AnswerOutcome::Ignored) => return events,
                    Err(e) => {
                        warn!("Failed to handle answer: {:?}", e);
                        return events;
                    }
                }

                // update inbound tracks
                for (_, t) in self.inbound.iter_mut().filter(|(_, t)| t.publisher == peer) {
                    if let TrackState::Negotiating(mid) = t.state {
                        t.state = TrackState::Open(mid);
                    }
                }

                // update outbound tracks
                let mut outbound_to_remove = Vec::new();
                for (track_id, out) in self
                    .outbound
                    .iter_mut()
                    .filter(|(_, o)| o.subscriber == peer)
                {
                    match out.state {
                        TrackState::Negotiating(mid) => out.state = TrackState::Open(mid),
                        TrackState::Closing(_) => {
                            outbound_to_remove.push(track_id);
                        }
                        _ => {}
                    }
                }

                // remove based on outbound_to_remove
                for track_id in outbound_to_remove {
                    self.outbound.remove(track_id);
                    self.peers[peer]
                        .mapping_mut()
                        .remove_outbound_by_track(track_id);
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

                    let mut target_outbound = None;
                    for (out_id, out) in self.outbound.iter() {
                        if out.subscriber == peer && out.source == source_slot {
                            target_outbound = Some(out_id);
                            break;
                        }
                    }

                    if let Some(out_id) = target_outbound {
                        let out = self.outbound.get_mut(out_id).unwrap();
                        if let Some(mid) = out.state.mid() {
                            out.state = TrackState::Closing(mid);
                        } else {
                            self.outbound.remove(out_id);
                        }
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

    // /// request a keyframe to be generated
    // pub fn generate_keyframe(
    //     &mut self,
    //     user_id: UserId,
    //     mid: Mid,
    //     rid: Option<Rid>,
    //     kind: SKeyframeRequestKind,
    // ) {
    //     if let Some(&peer) = self.users.get(&user_id) {
    //         if let Some(p) = self.peers.get_mut(peer) {
    //             let mid = mid.into();
    //             let rid = rid.map(Into::into);
    //             if let Some(track) = p.mapping().lookup_track(mid) {
    //                 let _ = p.request_keyframe(track, rid, kind);
    //             }
    //         }
    //     }
    // }

    /// handle str0m input for a peer
    pub fn handle_input(&mut self, peer: PeerSlot, input: SInput) {
        self.unpause(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            if let Err(e) = p.handle_input(input) {
                warn!("Input error: {:?}", e);
            }
        }
    }

    /// get rtc output events
    // TODO: use proper type for return type (instead of tuple)
    pub fn drain(
        &mut self,
    ) -> (
        Vec<str0m::net::Transmit>,
        Vec<(PeerSlot, Instant)>,
        Vec<(UserId, SignallingEvent)>,
    ) {
        // PERF: reuse `Vec`s
        let mut transmits = Vec::new();
        let mut events = Vec::new();
        let mut timeouts = Vec::new();
        let mut signalling_events = Vec::new();

        for (peer_id, p) in self.peers.iter_mut() {
            if self.paused.contains(&peer_id) {
                continue;
            }

            while let Ok(output) = p.poll_output() {
                match output {
                    SOutput::Transmit(t) => {
                        transmits.push(t);
                    }
                    SOutput::Event(event) => {
                        events.push((peer_id, event));
                    }
                    SOutput::Timeout(instant) => {
                        self.paused.insert(peer_id);
                        timeouts.push((peer_id, instant));
                        break;
                    }
                }
            }
        }

        for (peer, event) in events {
            self.handle_peer_event(peer, event, &mut signalling_events);
        }

        (transmits, timeouts, signalling_events)
    }

    pub fn unpause(&mut self, peer_slot: PeerSlot) {
        self.paused.remove(&peer_slot);
    }

    pub fn handle_timeout(&mut self, peer: PeerSlot) {
        let now = Instant::now();
        if let Some(p) = self.peers.get_mut(peer) {
            let _ = p.handle_input(SInput::Timeout(now));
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

                // Broadcast tracks of other users to the newly connected peer
                let tracks_by_user: HashMap<UserId, Vec<TrackAnnouncement>> = self
                    .inbound
                    .iter()
                    .filter(|(_, t)| t.publisher != peer_slot)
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

                // Subscribe the new peer to other peers' implicit tracks (deduplicated)
                let implicit_tracks: Vec<InboundSlot> = self
                    .inbound
                    .iter()
                    .filter(|(_, t)| t.publisher != peer_slot && t.is_implicit())
                    .map(|(track_id, _)| track_id)
                    .collect();
                for track_id in implicit_tracks {
                    self.subscribe_outbound(peer_slot, track_id);
                }

                // Broadcast tracks of the newly connected peer to all other users if any exist
                let my_tracks: Vec<TrackAnnouncement> = self
                    .inbound
                    .iter()
                    .filter(|(_, t)| t.publisher == peer_slot)
                    .map(|(track_id, t)| TrackAnnouncement {
                        inner: t.metadata().clone(),
                        id: TrackId(track_id.data().as_ffi()),
                    })
                    .collect();

                if !my_tracks.is_empty() {
                    for target_peer in self.peers.keys() {
                        if target_peer != peer_slot {
                            events.push((
                                self.peer_user_id(target_peer),
                                SignallingEvent::Tracks {
                                    user_id: peer_user_id,
                                    added: my_tracks.clone(),
                                    removed: vec![],
                                },
                            ));
                        }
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

                let (kind, key) = if let Some(inbound) = self.inbound.get(track_id) {
                    (inbound.kind(), inbound.metadata.key.clone())
                } else {
                    trace!("no inbound");
                    return;
                };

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

                // get subscribers
                let mut subscriber_peers = Vec::new();
                for (outbound_id, outbound) in self.outbound.iter() {
                    if outbound.source == track_id {
                        subscriber_peers.push((outbound.subscriber, outbound_id));
                    }
                }

                for (sub_peer_id, outbound_id) in subscriber_peers {
                    if let Some(target) = self.peers.get_mut(sub_peer_id) {
                        let target_perms = target.permissions();

                        // if target is deafened and track is audio, skip writing
                        if kind == MediaKind::Audio && target_perms.deaf {
                            continue;
                        }

                        trace!(user_id = ?target.user_id(), "write media");

                        target.write_media(outbound_id, &media);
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

                if let Some(publisher) = self.peers.get_mut(publisher_id) {
                    let _ = publisher.request_keyframe(
                        inbound_track_id,
                        keyframe_request.rid.map(Into::into),
                        keyframe_request.kind,
                    );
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
                    let Ok(speaking) = SpeakingDatagram::decode(&mut &data.data[..]) else {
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

                    // broadcast to other peers
                    // PERF: O(n) iteration over every outbound track. maybe i should add back the old Router struct?
                    for (_, outbound) in &self.outbound {
                        if outbound.source != track_id {
                            continue;
                        }

                        let target_peer = &mut self.peers[outbound.subscriber];
                        let target_perms = target_peer.permissions();

                        // if target is deafened and track is audio, skip writing speaking indicator
                        if track.kind() == MediaKind::Audio && target_perms.deaf {
                            continue;
                        }

                        if let Some(chan) = target_peer.datachannels().speaking() {
                            if let Some(mut c) = target_peer.rtc_mut().channel(chan) {
                                let mut buf = Vec::new();
                                speaking.encode(&mut buf);
                                let _ = c.write(true, &buf);
                            }
                        }
                    }
                }
            }

            _ => {}
        }
    }

    /// create a sdp offer for any local track changes on this sfu
    pub fn process_sdp_negotiations(&mut self) -> Vec<(UserId, SignallingEvent)> {
        // PERF: store a list of dirty tracks and/or peers instead of iterating over every outbound track

        let mut changes: HashMap<PeerSlot, Vec<PeerChange>> = HashMap::new();

        // only outbound changes need to be handled, inbound is handled during client negotiation
        for (outbound_slot, outbound) in &self.outbound {
            match outbound.state {
                TrackState::Pending => {
                    if let Some(inbound) = self.inbound.get(outbound.source) {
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
                    } else {
                        warn!(?outbound_slot, ?outbound.source, "Found pending outbound track with missing inbound source");
                    }
                }
                TrackState::Closing(mid) => {
                    if self
                        .peers
                        .get(outbound.subscriber)
                        .is_some_and(Webrtc::can_offer)
                    {
                        changes
                            .entry(outbound.subscriber)
                            .or_default()
                            .push(PeerChange::Close(mid));
                    }
                }
                _ => {}
            }
        }

        if changes.is_empty() {
            return Vec::new();
        }

        let _span = tracing::info_span!("sfu.renegotiate").entered();
        let mut events = vec![];

        // apply changes for each peer
        for (peer_slot, pending) in changes {
            let peer = &mut self.peers[peer_slot];
            match peer.apply_outbound_changes(&pending) {
                Ok(Some((mids, offer))) => {
                    let user_id = peer.user_id();

                    // the tracks stay negotiating until the peer answers this offer, since a
                    // colliding offer from the peer would roll it back
                    for (slot, mid) in mids {
                        if let Some(outbound) = self.outbound.get_mut(slot) {
                            outbound.state = TrackState::Negotiating(mid);
                        }
                    }

                    // collect track metadata for SignallingEvent::Offer
                    let mut tracks = vec![];
                    for outbound in self.outbound.values().filter(|o| o.subscriber == peer_slot) {
                        // TODO: handle outbound with state Closing

                        if let Some(mid) = outbound.state.mid() {
                            tracks.push(TrackMapping {
                                mid: mid.into(),
                                id: TrackId(outbound.source.data().as_ffi()),
                            });
                        }
                    }

                    events.push((user_id, SignallingEvent::Offer { sdp: offer, tracks }));
                }
                Ok(None) => {}
                Err(_) => todo!("handle error"),
            }
        }

        events
    }

    /// ensure `subscriber` has an active outbound subscription for `source`
    fn subscribe_outbound(&mut self, subscriber: PeerSlot, source: InboundSlot) {
        let Some(inbound) = self.inbound.get(source) else {
            return;
        };
        if inbound.publisher == subscriber {
            return;
        }

        if self
            .outbound
            .values()
            .any(|out| out.subscriber == subscriber && out.source == source)
        {
            return;
        }

        self.outbound.insert(Outbound {
            subscriber,
            source,
            state: TrackState::Pending,
        });
    }
}

/// reset an outbound track whose mid came from a local offer that was rolled back
///
/// the mid was never negotiated, so the track has to be offered again. the caller is expected
/// to drop the mid from the peer's mapping
fn roll_back_outbound(outbound: &mut SlotMap<OutboundSlot, Outbound>, peer: PeerSlot, mid: SMid) {
    for (_, out) in outbound.iter_mut() {
        if out.subscriber == peer && out.state.mid() == Some(mid) {
            out.state = TrackState::Pending;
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
        voice::{SessionDescription, TrackCreate, TrackMetadata, internal::SfuVoiceFlags},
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

    fn make_client_offer_with_audio(
        client: &mut Rtc,
    ) -> (SessionDescription, SMid, str0m::change::SdpPendingOffer) {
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
}
