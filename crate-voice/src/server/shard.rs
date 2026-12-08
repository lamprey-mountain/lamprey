use common::v1::types::voice::internal::SfuVoiceState;
use lamprey_backend_core::config::ConfigVoice;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

use bytes::Bytes;
use common::v1::types::voice::messages::{SfuEvent, SignallingCommand};
use common::v2::types::{ChannelId, UserId};
use slotmap::SlotMap;
use socket2::{Domain, Protocol, Socket, Type};
use str0m::{Candidate, RtcConfig};
use tokio::{net::UdpSocket, sync::mpsc};
use tokio_stream::StreamExt;
use tokio_util::time::{DelayQueue, delay_queue::Key};
use tracing::{debug, warn};

use crate::metrics::{ShardMetrics, VoiceMetrics};
use crate::prelude::*;
use crate::util::stun::extract_local_ufrag;
use crate::{backend::BackendHandle, server::shard_call::ShardCall};

// one shard per thread
pub struct Shard {
    backend: BackendHandle,
    control_rx: mpsc::Receiver<ShardCommand>,

    sock_v4: UdpSocket,
    sock_v6: UdpSocket,

    calls: SlotMap<CallSlot, ShardCall>,
    // event_queue: Vec<SfuEvent>,
    // events: VecDequeue<SfuEvent>,
    /// map of socket addresses to peer (after ice nomination)
    addrs: HashMap<SocketAddr, (CallSlot, PeerSlot)>,

    /// map of ufrags to peers (before ice nomination)
    ufrags: HashMap<String, (CallSlot, PeerSlot)>,

    /// map channel id -> call slot
    channels: HashMap<ChannelId, CallSlot>,

    timeout_queue: DelayQueue<(CallSlot, PeerSlot)>,
    timeout_keys: HashMap<(CallSlot, PeerSlot), Key>,

    metrics: Option<Arc<ShardMetrics>>,
    stats_interval: Option<Duration>,
}

#[derive(Clone)]
pub struct ShardHandle {
    control_tx: mpsc::Sender<ShardCommand>,
}

pub enum ShardCommand {
    /// create a new peer
    CreatePeer(ChannelId, SfuVoiceState),

    /// a signalling command that the user sent
    Signalling {
        channel_id: ChannelId,
        user_id: UserId,
        inner: SignallingCommand,
    },
    // GenerateKeyframe {
    //     channel_id: ChannelId,
    //     user_id: UserId,
    //     mid: Mid,
    //     rid: Option<Rid>,
    //     kind: SKeyframeRequestKind,
    // },
}

// enum ShardEvent {
//     // TODO
// }

impl Shard {
    pub async fn new(
        backend: BackendHandle,
        config: ConfigVoice,
        port: u16,
        metrics: Option<Arc<VoiceMetrics>>,
    ) -> Result<(Self, ShardHandle)> {
        let (control_tx, control_rx) = mpsc::channel(100);

        let host_v4 = config
            .host_ipv4
            .as_deref()
            .ok_or_else(|| Error::Config("host_ipv4 missing in config".into()))?;
        let host_v6 = config
            .host_ipv6
            .as_deref()
            .ok_or_else(|| Error::Config("host_ipv6 missing in config".into()))?;

        let addr_v4 = SocketAddr::new(parse_host(host_v4, "host_ipv4")?, port);
        let addr_v6 = SocketAddr::new(parse_host(host_v6, "host_ipv6")?, port);

        let sock_v4 = bind_media_socket(addr_v4, false)?;
        let sock_v6 = bind_media_socket(addr_v6, true)?;

        let metrics = metrics.map(|metrics| metrics.register_shard());
        let stats_interval = metrics.as_ref().and_then(|_| {
            (config.stats_interval_secs > 0)
                .then(|| Duration::from_secs(config.stats_interval_secs))
        });

        let me = Self {
            backend,
            control_rx,
            sock_v4,
            sock_v6,
            calls: SlotMap::with_key(),
            addrs: HashMap::new(),
            ufrags: HashMap::new(),
            channels: HashMap::new(),
            timeout_queue: DelayQueue::new(),
            timeout_keys: HashMap::new(),
            metrics,
            stats_interval,
        };

        let handle = ShardHandle { control_tx };

        Ok((me, handle))
    }

    pub async fn run(mut self) {
        let mut buf_v4 = [0u8; 2000];
        let mut buf_v6 = [0u8; 2000];

        loop {
            // drain rtc output (transmits + events) for all calls
            self.drain_calls().await;

            // clean up dead peers before negotiating so dead peers aren't offered to and
            // their subscribers immediately renegotiate stop_media
            self.cleanup_dead_peers();

            // run sdp renegotiation and dispatch resulting offers/answers back to clients
            if self.process_all_negotiations() {
                // drain again so updated str0m timeouts/outputs from new offers are scheduled,
                // and clean up any peer disconnected by an SDP error
                self.drain_calls().await;
                self.cleanup_dead_peers();
            }

            tokio::select! {
                // TODO: warn if local_addr is None
                Ok((len, source)) = self.sock_v4.recv_from(&mut buf_v4) => {
                    if let Ok(dst) = self.sock_v4.local_addr() {
                        self.handle_udp(dst, source, Bytes::copy_from_slice(&buf_v4[..len]));
                    }
                }

                Ok((len, source)) = self.sock_v6.recv_from(&mut buf_v6) => {
                    if let Ok(dst) = self.sock_v6.local_addr() {
                        self.handle_udp(dst, source, Bytes::copy_from_slice(&buf_v6[..len]));
                    }
                }

                cmd = self.control_rx.recv() => {
                    let Some(cmd) = cmd else {
                        debug!("Shard control channel closed, exiting");
                        break;
                    };
                    self.handle_command(cmd);
                }

                Some(expired) = self.timeout_queue.next(), if !self.timeout_queue.is_empty() => {
                    let (call_slot, peer_slot) = expired.into_inner();
                    self.timeout_keys.remove(&(call_slot, peer_slot));
                    if let Some(call) = self.calls.get_mut(call_slot) {
                        call.handle_timeout(peer_slot);
                    }
                }
            }
        }
    }

    fn cleanup_dead_peers(&mut self) {
        // PERF: theres probably a better way to do this than iterating over every call every loop
        for (call_slot, call) in self.calls.iter_mut() {
            let channel_id = call.channel_id();
            let dead_peers = call.get_dead_peers();
            for peer_slot in dead_peers {
                let events = call.remove_peer(peer_slot);

                if let Some(key) = self.timeout_keys.remove(&(call_slot, peer_slot)) {
                    self.timeout_queue.remove(&key);
                }
                self.addrs
                    .retain(|_, (c_slot, p_slot)| *c_slot != call_slot || *p_slot != peer_slot);
                self.ufrags
                    .retain(|_, (c_slot, p_slot)| *c_slot != call_slot || *p_slot != peer_slot);

                for (user_id, signalling_event) in events {
                    if let Err(e) = self.backend.send(SfuEvent::VoiceDispatch {
                        user_id,
                        channel_id,
                        payload: Box::new(signalling_event),
                    }) {
                        warn!("Failed to dispatch peer removal tracks event: {:?}", e);
                    }
                }
            }
        }
    }

    fn process_all_negotiations(&mut self) -> bool {
        let mut negotiated = false;
        for (_call_slot, call) in self.calls.iter_mut() {
            let channel_id = call.channel_id();

            let events = call.process_sdp_negotiations();
            if !events.is_empty() {
                negotiated = true;
            }
            for (user_id, signalling_event) in events {
                if let Err(e) = self.backend.send(SfuEvent::VoiceDispatch {
                    user_id,
                    channel_id,
                    payload: Box::new(signalling_event),
                }) {
                    warn!("Failed to dispatch renegotiation event: {:?}", e);
                }
            }
        }
        negotiated
    }

    async fn drain_calls(&mut self) {
        for (call_slot, call) in self.calls.iter_mut() {
            let drained = call.drain();

            for (peer_slot, t) in drained.timeouts {
                if let Some(old_key) = self.timeout_keys.remove(&(call_slot, peer_slot)) {
                    self.timeout_queue.remove(&old_key);
                }
                let key = self
                    .timeout_queue
                    .insert_at((call_slot, peer_slot), t.into());
                self.timeout_keys.insert((call_slot, peer_slot), key);
            }

            for t in drained.transmits {
                let res = if t.destination.is_ipv4() {
                    self.sock_v4.send_to(&t.contents, t.destination).await
                } else {
                    self.sock_v6.send_to(&t.contents, t.destination).await
                };
                if let Err(e) = res {
                    if let Some(metrics) = &self.metrics {
                        metrics.udp_send_error();
                    }
                    warn!("Failed to send UDP packet: {:?}", e);
                }
            }

            let channel_id = call.channel_id();
            for (user_id, event) in drained.signalling_events {
                if let Err(e) = self.backend.send(SfuEvent::VoiceDispatch {
                    user_id,
                    channel_id,
                    payload: Box::new(event),
                }) {
                    warn!("Failed to dispatch signalling event: {:?}", e);
                }
            }
        }
    }

    /// handle a udp packet from `dst` to `src` with data `data`
    fn handle_udp(&mut self, dst: SocketAddr, src: SocketAddr, data: Bytes) {
        let now = Instant::now();
        let input = SInput::Receive(
            now,
            str0m::net::Receive {
                proto: str0m::net::Protocol::Udp,
                source: src,
                destination: dst,
                contents: match data.as_ref().try_into() {
                    Ok(c) => c,
                    Err(_) => return,
                },
            },
        );

        // find the destination peer
        let peer_loc = if let Some(&loc) = self.addrs.get(&src) {
            Some(loc)
        } else if let Some(local_ufrag) = extract_local_ufrag(&data) {
            if let Some(&loc) = self.ufrags.get(&local_ufrag) {
                self.addrs.insert(src, loc);
                Some(loc)
            } else {
                None
            }
        } else {
            None
        };

        let Some((call_id, peer_slot)) = peer_loc else {
            // TODO: warn/debug/trace log for unresolvable packets?
            return;
        };

        self.cancel_timeout(call_id, peer_slot);
        if let Some(call) = self.calls.get_mut(call_id) {
            call.handle_input(peer_slot, input);
        }
    }

    fn cancel_timeout(&mut self, call_slot: CallSlot, peer_slot: PeerSlot) {
        if let Some(key) = self.timeout_keys.remove(&(call_slot, peer_slot)) {
            self.timeout_queue.remove(&key);
        }
    }

    // fn handle_disconnect(&mut self, peer_id: PeerId) {
    // async fn handle_peer_event(&mut self, peer_id: PeerId, event: Event) {}

    /// handle a shard command
    fn handle_command(&mut self, cmd: ShardCommand) {
        match cmd {
            ShardCommand::CreatePeer(channel_id, state) => {
                debug!(?channel_id, ?state.user_id, "Shard: Creating peer");
                let call_slot = match self.channels.get(&channel_id) {
                    Some(&slot) => slot,
                    None => {
                        if let Some(metrics) = &self.metrics {
                            metrics.call_created();
                        }
                        let slot = self
                            .calls
                            .insert(ShardCall::new(channel_id, self.metrics.clone()));
                        self.channels.insert(channel_id, slot);
                        slot
                    }
                };
                let Some(call) = self.calls.get_mut(call_slot) else {
                    warn!(
                        ?channel_id,
                        "Shard: Failed to get call slot for create peer"
                    );
                    return;
                };

                let mut rtc = RtcConfig::new()
                    .set_ice_lite(true)
                    .set_stats_interval(self.stats_interval)
                    .build(Instant::now());

                if let Ok(addr) = self.sock_v4.local_addr() {
                    if let Ok(c) = Candidate::host(addr, "udp") {
                        rtc.add_local_candidate(c);
                    }
                }

                if let Ok(addr) = self.sock_v6.local_addr() {
                    if let Ok(c) = Candidate::host(addr, "udp") {
                        rtc.add_local_candidate(c);
                    }
                }

                let local_ufrag = rtc.direct_api().local_ice_credentials().ufrag.to_string();
                let peer_slot = call.create_peer(state, rtc);
                self.ufrags.insert(local_ufrag, (call_slot, peer_slot));
                debug!(?channel_id, "Shard: Peer created");
            }
            ShardCommand::Signalling {
                channel_id,
                user_id,
                inner,
            } => {
                debug!(
                    ?channel_id,
                    ?user_id,
                    ?inner,
                    "Shard: Handling signalling command"
                );
                let Some(&call_slot) = self.channels.get(&channel_id) else {
                    warn!(?channel_id, "Shard: Signalling for unknown channel");
                    return;
                };
                if let Some(call) = self.calls.get_mut(call_slot) {
                    let events = call.handle_signalling_by_user(user_id, inner);
                    for (peer_slot, signalling_event) in events {
                        let target_user_id = call.peer_user_id(peer_slot);
                        if let Err(e) = self.backend.send(SfuEvent::VoiceDispatch {
                            user_id: target_user_id,
                            channel_id,
                            payload: Box::new(signalling_event),
                        }) {
                            warn!("Failed to dispatch signalling event: {:?}", e);
                        }
                    }
                }
            } // ShardCommand::GenerateKeyframe {
              //     channel_id,
              //     user_id,
              //     mid,
              //     rid,
              //     kind,
              // } => {
              //     debug!(?channel_id, ?user_id, ?mid, "Shard: Generating keyframe");
              //     let Some(&call_slot) = self.channels.get(&channel_id) else {
              //         return;
              //     };
              //     if let Some(call) = self.calls.get_mut(call_slot) {
              //         call.generate_keyframe(user_id, mid, rid, kind);
              //     }
              // }
        }
    }
}

impl ShardHandle {
    // NOTE: maybe i should make this async?
    pub fn create_peer(&self, channel_id: ChannelId, s: SfuVoiceState) -> Result<()> {
        self.control_tx
            .try_send(ShardCommand::CreatePeer(channel_id, s))
            .map_err(|e| Error::Channel(format!("shard did not accept CreatePeer: {e}")))
    }

    // pub fn generate_keyframe(
    //     &self,
    //     channel_id: ChannelId,
    //     user_id: UserId,
    //     mid: Mid,
    //     rid: Option<Rid>,
    //     kind: SKeyframeRequestKind,
    // ) {
    //     let _ = self.control_tx.try_send(ShardCommand::GenerateKeyframe {
    //         channel_id,
    //         user_id,
    //         mid,
    //         rid,
    //         kind,
    //     });
    // }

    pub fn handle_signalling(
        &self,
        channel_id: ChannelId,
        user_id: UserId,
        inner: SignallingCommand,
    ) -> Result<()> {
        self.control_tx
            .try_send(ShardCommand::Signalling {
                channel_id,
                user_id,
                inner,
            })
            .map_err(|e| Error::Channel(format!("shard did not accept signalling: {e}")))
    }

    // pub fn handle_remote_inbound(&self, ...) { todo!() }
    // pub fn handle_remote_outbound(&self, ...) { todo!() }
}

fn parse_host(host: &str, field: &str) -> Result<IpAddr> {
    host.parse()
        .map_err(|_| Error::Config(format!("invalid {field}: {host}")))
}

fn bind_media_socket(addr: SocketAddr, only_v6: bool) -> Result<UdpSocket> {
    let domain = if addr.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };

    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if only_v6 {
        socket.set_only_v6(true)?;
    }
    socket.bind(&addr.into())?;
    socket.set_nonblocking(true)?;

    Ok(UdpSocket::from_std(socket.into())?)
}
