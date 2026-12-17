use common::v1::types::voice::internal::SfuVoiceState;
use lamprey_backend_core::config::ConfigVoice;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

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
    event_tx: mpsc::UnboundedSender<ShardEvent>,

    sock_v4: Option<UdpSocket>,
    sock_v6: Option<UdpSocket>,
    local_addr_v4: Option<SocketAddr>,
    local_addr_v6: Option<SocketAddr>,
    candidate_v4: Option<Candidate>,
    candidate_v6: Option<Candidate>,

    calls: SlotMap<CallSlot, ShardCall>,
    /// map of socket addresses to peer (after validated STUN handshake)
    addrs: HashMap<SocketAddr, (CallSlot, PeerSlot)>,

    /// map of ufrags to peers (before/during ICE handshake)
    ufrags: HashMap<String, (CallSlot, PeerSlot)>,

    /// map channel id -> call slot
    channels: HashMap<ChannelId, CallSlot>,

    timeout_queue: DelayQueue<(CallSlot, PeerSlot)>,
    timeout_keys: HashMap<(CallSlot, PeerSlot), Key>,
    /// SFU-assigned session token for each active peer slot
    peer_sessions: HashMap<(CallSlot, PeerSlot), PeerSessionId>,

    metrics: Option<Arc<ShardMetrics>>,
    stats_interval: Option<Duration>,
}

#[derive(Clone)]
pub struct ShardHandle {
    control_tx: mpsc::Sender<ShardCommand>,
}

/// unique monotonic identifier assigned by `Sfu` to each peer created on a shard
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeerSessionId(pub u64);

pub enum ShardCommand {
    /// create a new peer
    CreatePeer {
        channel_id: ChannelId,
        peer_id: PeerSessionId,
        state: SfuVoiceState,
    },

    /// a signalling command that the user sent
    Signalling {
        channel_id: ChannelId,
        user_id: UserId,
        inner: SignallingCommand,
    },
}

/// lifecycle notifications emitted by a shard back to the SFU coordinator
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShardEvent {
    PeerRemoved {
        channel_id: ChannelId,
        user_id: UserId,
        peer_id: PeerSessionId,
    },
    CallClosed {
        channel_id: ChannelId,
    },
}

impl Shard {
    pub async fn new(
        backend: BackendHandle,
        event_tx: mpsc::UnboundedSender<ShardEvent>,
        config: ConfigVoice,
        port: u16,
        metrics: Option<Arc<VoiceMetrics>>,
    ) -> Result<(Self, ShardHandle)> {
        let (control_tx, control_rx) = mpsc::channel(100);

        let addr_v4 = match config.host_ipv4.as_deref() {
            Some(host) => {
                let ip = parse_ipv4_host(host)?;
                if ip.is_unspecified() {
                    return Err(Error::Config(format!(
                        "host_ipv4 cannot be unspecified ({ip}); set a routable address for ICE candidates"
                    )));
                }
                Some(SocketAddr::new(IpAddr::V4(ip), port))
            }
            None => None,
        };

        let addr_v6 = match config.host_ipv6.as_deref() {
            Some(host) => {
                let ip = parse_ipv6_host(host)?;
                if ip.is_unspecified() {
                    return Err(Error::Config(format!(
                        "host_ipv6 cannot be unspecified ({ip}); set a routable address for ICE candidates"
                    )));
                }
                Some(SocketAddr::new(IpAddr::V6(ip), port))
            }
            None => None,
        };

        if addr_v4.is_none() && addr_v6.is_none() {
            return Err(Error::Config(
                "at least one of host_ipv4 or host_ipv6 must be configured".into(),
            ));
        }

        let (sock_v4, local_addr_v4, candidate_v4) = match addr_v4 {
            Some(addr) => {
                let sock = bind_media_socket(addr, false)?;
                let local = sock.local_addr()?;
                let cand = build_host_candidate(local, "host_ipv4")?;
                (Some(sock), Some(local), Some(cand))
            }
            None => (None, None, None),
        };

        let (sock_v6, local_addr_v6, candidate_v6) = match addr_v6 {
            Some(addr) => {
                let sock = bind_media_socket(addr, true)?;
                let local = sock.local_addr()?;
                let cand = build_host_candidate(local, "host_ipv6")?;
                (Some(sock), Some(local), Some(cand))
            }
            None => (None, None, None),
        };

        let metrics = metrics.map(|metrics| metrics.register_shard());
        let stats_interval = metrics.as_ref().and_then(|_| {
            (config.stats_interval_secs > 0)
                .then(|| Duration::from_secs(config.stats_interval_secs))
        });

        let me = Self {
            backend,
            control_rx,
            event_tx,
            sock_v4,
            sock_v6,
            local_addr_v4,
            local_addr_v6,
            candidate_v4,
            candidate_v6,
            calls: SlotMap::with_key(),
            addrs: HashMap::new(),
            ufrags: HashMap::new(),
            channels: HashMap::new(),
            timeout_queue: DelayQueue::new(),
            timeout_keys: HashMap::new(),
            peer_sessions: HashMap::new(),
            metrics,
            stats_interval,
        };

        let handle = ShardHandle { control_tx };

        Ok((me, handle))
    }

    pub fn metrics(&self) -> Option<Arc<ShardMetrics>> {
        self.metrics.clone()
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
                res = recv_from_opt(self.sock_v4.as_ref(), &mut buf_v4), if self.sock_v4.is_some() => {
                    match res {
                        Ok((len, source)) => {
                            if let Some(dst) = self.local_addr_v4 {
                                self.handle_udp(dst, source, &buf_v4[..len]);
                            }
                        }
                        Err(e) => warn!("IPv4 UDP recv_from error: {e}"),
                    }
                }

                res = recv_from_opt(self.sock_v6.as_ref(), &mut buf_v6), if self.sock_v6.is_some() => {
                    match res {
                        Ok((len, source)) => {
                            if let Some(dst) = self.local_addr_v6 {
                                self.handle_udp(dst, source, &buf_v6[..len]);
                            }
                        }
                        Err(e) => warn!("IPv6 UDP recv_from error: {e}"),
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
        let mut empty_calls = Vec::new();

        // PERF: theres probably a better way to do this than iterating over every call every loop
        for (call_slot, call) in self.calls.iter_mut() {
            let channel_id = call.channel_id();
            let dead_peers = call.get_dead_peers();
            for peer_slot in dead_peers {
                let Some(removed) = call.remove_peer(peer_slot) else {
                    continue;
                };

                if let Some(key) = self.timeout_keys.remove(&(call_slot, peer_slot)) {
                    self.timeout_queue.remove(&key);
                }
                self.addrs
                    .retain(|_, (c_slot, p_slot)| *c_slot != call_slot || *p_slot != peer_slot);
                self.ufrags
                    .retain(|_, (c_slot, p_slot)| *c_slot != call_slot || *p_slot != peer_slot);

                if let Some(peer_id) = self.peer_sessions.remove(&(call_slot, peer_slot)) {
                    let _ = self.event_tx.send(ShardEvent::PeerRemoved {
                        channel_id,
                        user_id: removed.user_id,
                        peer_id,
                    });
                }

                // notify backend when peer died on the sfu side (ICE timeout, SDP failure, etc.)
                // rather than an explicit backend-initiated Disconnect command
                if !removed.disconnect_requested {
                    if let Err(e) = self.backend.send(SfuEvent::PeerDisconnect {
                        user_id: removed.user_id,
                        channel_id,
                    }) {
                        warn!(
                            ?channel_id,
                            user_id = %removed.user_id,
                            "Failed to send PeerDisconnect event: {e}"
                        );
                    }
                }

                for (user_id, signalling_event) in removed.events {
                    if let Err(e) = self.backend.send(SfuEvent::VoiceDispatch {
                        user_id,
                        channel_id,
                        payload: Box::new(signalling_event),
                    }) {
                        warn!("Failed to dispatch peer removal tracks event: {:?}", e);
                    }
                }
            }

            if call.is_empty() {
                empty_calls.push((call_slot, channel_id));
            }
        }

        for (call_slot, channel_id) in empty_calls {
            self.calls.remove(call_slot);
            if self.channels.get(&channel_id) == Some(&call_slot) {
                self.channels.remove(&channel_id);
            }
            if let Some(metrics) = &self.metrics {
                metrics.call_removed();
            }
            let _ = self.event_tx.send(ShardEvent::CallClosed { channel_id });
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
                // str0m represents "not happening" with an instant 100 years away.
                // DelayQueue panics past ~795 days. Leave idle peers unscheduled
                // until signalling or a packet wakes them, cancelling any old timer.
                if t.saturating_duration_since(Instant::now()) > Duration::from_secs(365 * 86400) {
                    continue;
                }
                let key = self
                    .timeout_queue
                    .insert_at((call_slot, peer_slot), t.into());
                self.timeout_keys.insert((call_slot, peer_slot), key);
            }

            for t in drained.transmits {
                let res = match (t.destination.is_ipv4(), &self.sock_v4, &self.sock_v6) {
                    (true, Some(sock), _) | (false, _, Some(sock)) => {
                        sock.send_to(&t.contents, t.destination).await
                    }
                    (is_v4, _, _) => Err(std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        if is_v4 {
                            "no IPv4 socket bound for transmit"
                        } else {
                            "no IPv6 socket bound for transmit"
                        },
                    )),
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

    /// handle a udp packet from `src` to `dst` with payload `data`
    fn handle_udp(&mut self, dst: SocketAddr, src: SocketAddr, data: &[u8]) {
        let now = Instant::now();
        let input = SInput::Receive(
            now,
            str0m::net::Receive {
                proto: str0m::net::Protocol::Udp,
                source: src,
                destination: dst,
                contents: match data.try_into() {
                    Ok(c) => c,
                    Err(_) => return,
                },
            },
        );

        // demultiplex STUN Binding Requests by local ufrag first (handling NAT port reuse on
        // reconnect), and validate with `Rtc::accepts` before associating `src` with a peer
        let peer_loc = if let Some(local_ufrag) = extract_local_ufrag(data) {
            if let Some(&loc @ (call_id, peer_slot)) = self.ufrags.get(local_ufrag) {
                if self
                    .calls
                    .get(call_id)
                    .is_some_and(|call| call.accepts(peer_slot, &input))
                {
                    self.addrs.insert(src, loc);
                    Some(loc)
                } else {
                    warn!(%src, "Rejected STUN packet with matching ufrag that peer did not accept");
                    None
                }
            } else {
                None
            }
        } else {
            self.addrs.get(&src).copied()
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
            ShardCommand::CreatePeer {
                channel_id,
                peer_id,
                state,
            } => {
                let user_id = state.user_id;
                debug!(?channel_id, ?user_id, "Shard: Creating peer");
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

                if let Some(c) = &self.candidate_v4 {
                    rtc.add_local_candidate(c.clone());
                }

                if let Some(c) = &self.candidate_v6 {
                    rtc.add_local_candidate(c.clone());
                }

                let local_ufrag = rtc.direct_api().local_ice_credentials().ufrag.to_string();
                let peer_slot = call.create_peer(state, rtc);
                self.peer_sessions.insert((call_slot, peer_slot), peer_id);
                self.ufrags.insert(local_ufrag, (call_slot, peer_slot));
                if let Err(e) = self.backend.send(SfuEvent::PeerCreated {
                    user_id,
                    channel_id,
                }) {
                    warn!(?channel_id, %user_id, "Failed to send PeerCreated event: {e}");
                }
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
            }
        }
    }
}

impl ShardHandle {
    #[cfg(test)]
    pub(crate) fn test_pair() -> (Self, mpsc::Receiver<ShardCommand>) {
        let (control_tx, control_rx) = mpsc::channel(32);
        (Self { control_tx }, control_rx)
    }

    // NOTE: maybe i should make this async?
    pub fn create_peer(
        &self,
        channel_id: ChannelId,
        peer_id: PeerSessionId,
        state: SfuVoiceState,
    ) -> Result<()> {
        self.control_tx
            .try_send(ShardCommand::CreatePeer {
                channel_id,
                peer_id,
                state,
            })
            .map_err(|e| Error::Channel(format!("shard did not accept CreatePeer: {e}")))
    }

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

fn parse_ipv4_host(host: &str) -> Result<Ipv4Addr> {
    let ip: IpAddr = host
        .parse()
        .map_err(|_| Error::Config(format!("invalid host_ipv4: {host}")))?;
    match ip {
        IpAddr::V4(v4) => Ok(v4),
        IpAddr::V6(_) => Err(Error::Config(format!(
            "host_ipv4 must be an IPv4 address: {host}"
        ))),
    }
}

fn parse_ipv6_host(host: &str) -> Result<Ipv6Addr> {
    let ip: IpAddr = host
        .parse()
        .map_err(|_| Error::Config(format!("invalid host_ipv6: {host}")))?;
    match ip {
        IpAddr::V6(v6) => Ok(v6),
        IpAddr::V4(_) => Err(Error::Config(format!(
            "host_ipv6 must be an IPv6 address: {host}"
        ))),
    }
}

fn build_host_candidate(addr: SocketAddr, field: &str) -> Result<Candidate> {
    if addr.ip().is_unspecified() {
        return Err(Error::Config(format!(
            "{field} cannot be unspecified ({}); set a routable address for ICE candidates",
            addr.ip()
        )));
    }
    Candidate::host(addr, "udp")
        .map_err(|e| Error::Config(format!("invalid ICE host candidate for {field} ({addr}): {e}")))
}

async fn recv_from_opt(
    sock: Option<&UdpSocket>,
    buf: &mut [u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match sock {
        Some(sock) => sock.recv_from(buf).await,
        None => std::future::pending().await,
    }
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

#[cfg(test)]
mod tests {
    use common::v1::types::{
        ConnectionId, SessionId,
        misc::Time,
        voice::{
            MediaKind, SessionDescription, TrackCreate, TrackKey, TrackMetadata,
            internal::SfuVoiceFlags, messages::SignallingEvent,
        },
    };
    use lamprey_backend_core::config::Config;

    use crate::backend::BackendConnection;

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

    fn test_voice_config(host_v4: Option<&str>, host_v6: Option<&str>) -> ConfigVoice {
        serde_json::from_value(serde_json::json!({
            "token": "test-secret",
            "host_ipv4": host_v4,
            "host_ipv6": host_v6,
        }))
        .unwrap()
    }

    fn test_backend() -> (BackendHandle, BackendConnection) {
        let mut cfg: serde_json::Value = serde_json::json!({
            "rust_log": "info",
            "database_url": "postgres://localhost/test",
            "api_url": "http://localhost:4000/",
            "cdn_url": "http://localhost:4001/",
            "html_url": "http://localhost:3000/",
            "blobs": { "type": "fs", "data_dir": "/tmp" },
            "oauth_provider": {},
            "smtp": {
                "username": "u",
                "password": "p",
                "host": "localhost",
                "from": "a@b.c"
            },
            "voice": {
                "token": "test-secret",
                "host_ipv4": "127.0.0.1"
            }
        });
        let config: Config = serde_json::from_value(cfg.take()).unwrap();
        let (conn, handle) = BackendConnection::new(config).unwrap();
        (handle, conn)
    }

    #[test]
    fn host_validation_checks_family_and_unspecified_addresses() {
        assert_eq!(parse_ipv4_host("127.0.0.1").unwrap(), Ipv4Addr::LOCALHOST);
        assert!(parse_ipv4_host("::1").is_err());
        assert!(parse_ipv4_host("not-an-ip").is_err());

        assert_eq!(parse_ipv6_host("::1").unwrap(), Ipv6Addr::LOCALHOST);
        assert!(parse_ipv6_host("127.0.0.1").is_err());

        assert!(
            build_host_candidate(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 56000),
                "host_ipv4"
            )
            .is_err()
        );
        assert!(
            build_host_candidate(
                SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 56000),
                "host_ipv6"
            )
            .is_err()
        );
        assert!(
            build_host_candidate(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 56000),
                "host_ipv4"
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn shard_binds_ipv4_only_and_cleans_up_empty_calls() {
        let (backend, _conn) = test_backend();
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let voice_metrics = Arc::new(VoiceMetrics::new());

        let (mut shard, _handle) = Shard::new(
            backend,
            ev_tx,
            test_voice_config(Some("127.0.0.1"), None),
            0,
            Some(Arc::clone(&voice_metrics)),
        )
        .await
        .expect("IPv4-only shard should bind without IPv6");
        assert!(shard.sock_v4.is_some());
        assert!(shard.sock_v6.is_none());

        let channel_id = ChannelId::new();
        let user_id = UserId::new();
        let peer_id = PeerSessionId(1);
        shard.stats_interval = None;
        shard.handle_command(ShardCommand::CreatePeer {
            channel_id,
            peer_id,
            state: test_voice_state(user_id),
        });
        assert_eq!(shard.calls.len(), 1);
        assert_eq!(shard.channels.len(), 1);

        // A fresh peer with no stats or SDP has no RTC deadline yet.
        shard.drain_calls().await;
        assert!(shard.timeout_queue.is_empty());
        assert!(shard.timeout_keys.is_empty());

        // Backend-requested disconnect removes peer, evicts empty call, and emits ShardEvents
        shard.handle_command(ShardCommand::Signalling {
            channel_id,
            user_id,
            inner: SignallingCommand::Disconnect,
        });
        shard.cleanup_dead_peers();

        assert!(shard.calls.is_empty());
        assert!(shard.channels.is_empty());
        assert_eq!(
            ev_rx.try_recv().unwrap(),
            ShardEvent::PeerRemoved {
                channel_id,
                user_id,
                peer_id,
            }
        );
        assert_eq!(
            ev_rx.try_recv().unwrap(),
            ShardEvent::CallClosed { channel_id }
        );
    }

    #[tokio::test]
    async fn handle_udp_validates_stun_with_rtc_accepts_and_handles_nat_port_reuse() {
        let (backend, _conn) = test_backend();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();

        let (mut shard, _handle) = Shard::new(
            backend,
            ev_tx,
            test_voice_config(Some("127.0.0.1"), None),
            0,
            None,
        )
        .await
        .unwrap();
        let dst = shard.local_addr_v4.unwrap();
        let client_src = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 41234);

        let channel_id = ChannelId::new();
        let user_1 = UserId::new();
        shard.handle_command(ShardCommand::CreatePeer {
            channel_id,
            peer_id: PeerSessionId(1),
            state: test_voice_state(user_1),
        });

        // Complete offer/answer for client_1 so str0m generates a real STUN Binding Request
        let mut client_1 = RtcConfig::new().build(Instant::now());
        client_1.add_local_candidate(Candidate::host(client_src, "udp").unwrap());
        let mut api = client_1.sdp_api();
        let mid = api.add_media(
            str0m::media::MediaKind::Audio,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (offer, pending) = api.apply().unwrap();
        let call_slot = shard.channels[&channel_id];
        let evs = shard.calls[call_slot].handle_signalling_by_user(
            user_1,
            SignallingCommand::Offer {
                sdp: SessionDescription(offer.to_sdp_string()),
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid.into(),
                }],
            },
        );
        let ans = evs
            .into_iter()
            .find_map(|(_, e)| match e {
                SignallingEvent::Answer { sdp } => Some(sdp),
                _ => None,
            })
            .unwrap();
        client_1
            .sdp_api()
            .accept_answer(
                pending,
                str0m::change::SdpAnswer::from_sdp_string(&ans).unwrap(),
            )
            .unwrap();

        // Step client_1's ICE clock to obtain its real STUN Binding Request to the shard
        let mut stun_pkt_1 = None;
        for _ in 0..5 {
            match client_1.poll_output().unwrap() {
                SOutput::Transmit(t) => {
                    if extract_local_ufrag(&t.contents).is_some() {
                        stun_pkt_1 = Some(t.contents.to_vec());
                        break;
                    }
                }
                SOutput::Timeout(at) => {
                    client_1.handle_input(SInput::Timeout(at)).unwrap();
                }
                SOutput::Event(_) => {}
            }
        }
        let stun_pkt_1 = stun_pkt_1.expect("client_1 should emit a STUN Binding Request");
        let peer_1_loc = shard.ufrags[extract_local_ufrag(&stun_pkt_1).unwrap()];

        // 1. A forged STUN packet with valid local ufrag but wrong remote ufrag must NOT bind addr
        let forged_ufrag = format!("{}:wrong", extract_local_ufrag(&stun_pkt_1).unwrap());
        let mut forged = Vec::new();
        let attr_len = forged_ufrag.len() as u16;
        let pad = (4 - (forged_ufrag.len() % 4)) % 4;
        let msg_len = (4 + forged_ufrag.len() + pad) as u16;
        forged.extend_from_slice(&0x0001u16.to_be_bytes());
        forged.extend_from_slice(&msg_len.to_be_bytes());
        forged.extend_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
        forged.extend_from_slice(&[0x22; 12]);
        forged.extend_from_slice(&0x0006u16.to_be_bytes());
        forged.extend_from_slice(&attr_len.to_be_bytes());
        forged.extend_from_slice(forged_ufrag.as_bytes());
        forged.resize(forged.len() + pad, 0);

        let attacker_src = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 49999);
        shard.handle_udp(dst, attacker_src, &forged);
        assert!(!shard.addrs.contains_key(&attacker_src));

        // 2. Valid STUN Binding Request binds client_src -> peer_1
        shard.handle_udp(dst, client_src, &stun_pkt_1);
        assert_eq!(shard.addrs.get(&client_src), Some(&peer_1_loc));

        // 3. A second peer reusing the exact same client_src NAT port rebinds client_src via STUN
        let user_2 = UserId::new();
        shard.handle_command(ShardCommand::CreatePeer {
            channel_id,
            peer_id: PeerSessionId(2),
            state: test_voice_state(user_2),
        });
        let mut client_2 = RtcConfig::new().build(Instant::now());
        client_2.add_local_candidate(Candidate::host(client_src, "udp").unwrap());
        let mut api2 = client_2.sdp_api();
        let mid2 = api2.add_media(
            str0m::media::MediaKind::Audio,
            SDirection::SendOnly,
            None,
            None,
            None,
        );
        let (offer2, pending2) = api2.apply().unwrap();
        let evs2 = shard.calls[call_slot].handle_signalling_by_user(
            user_2,
            SignallingCommand::Offer {
                sdp: SessionDescription(offer2.to_sdp_string()),
                tracks: vec![TrackCreate {
                    inner: TrackMetadata {
                        kind: MediaKind::Audio,
                        key: TrackKey::User,
                        whisper: None,
                    },
                    mid: mid2.into(),
                }],
            },
        );
        let ans2 = evs2
            .into_iter()
            .find_map(|(_, e)| match e {
                SignallingEvent::Answer { sdp } => Some(sdp),
                _ => None,
            })
            .unwrap();
        client_2
            .sdp_api()
            .accept_answer(
                pending2,
                str0m::change::SdpAnswer::from_sdp_string(&ans2).unwrap(),
            )
            .unwrap();

        let mut stun_pkt_2 = None;
        for _ in 0..5 {
            match client_2.poll_output().unwrap() {
                SOutput::Transmit(t) => {
                    if extract_local_ufrag(&t.contents).is_some() {
                        stun_pkt_2 = Some(t.contents.to_vec());
                        break;
                    }
                }
                SOutput::Timeout(at) => {
                    client_2.handle_input(SInput::Timeout(at)).unwrap();
                }
                SOutput::Event(_) => {}
            }
        }
        let stun_pkt_2 = stun_pkt_2.expect("client_2 should emit a STUN Binding Request");
        let peer_2_loc = shard.ufrags[extract_local_ufrag(&stun_pkt_2).unwrap()];
        assert_ne!(peer_1_loc, peer_2_loc);

        shard.handle_udp(dst, client_src, &stun_pkt_2);
        assert_eq!(shard.addrs.get(&client_src), Some(&peer_2_loc));
    }

    #[tokio::test]
    async fn failed_bind_does_not_register_shard_metrics() {
        let occupied = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let (backend, _conn) = test_backend();
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let voice_metrics = Arc::new(VoiceMetrics::new());

        let err = Shard::new(
            backend,
            ev_tx,
            test_voice_config(Some("127.0.0.1"), None),
            port,
            Some(Arc::clone(&voice_metrics)),
        )
        .await
        .err()
        .expect("binding an occupied port should fail");

        assert!(
            matches!(err, Error::Io(ref e) if e.kind() == std::io::ErrorKind::AddrInUse),
            "expected AddrInUse, got {err:?}"
        );
        assert_eq!(voice_metrics.active_shards(), 0);
    }
}
