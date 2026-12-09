use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use crate::{
    backend::{BackendConnection, BackendHandle},
    // TEMP: quic mesh experiment disabled for now
    // mesh::{Mesh, MeshHandle},
    metrics::{ShardMetrics, VoiceMetrics},
    prelude::*,
    server::{
        ports::PortAllocator,
        shard::{PeerSessionId, Shard, ShardEvent, ShardHandle},
    },
};
use common::{
    v1::types::voice::messages::{SfuCommand, SfuEvent},
    v2::types::{ChannelId, UserId},
};
use futures::StreamExt;
use lamprey_backend_core::config::{Config, ConfigVoice};
use tokio::{
    sync::mpsc,
    task::{Id, JoinError, JoinHandle, JoinSet},
};
use tracing::{debug, error, info, warn};

/// how long a shard has to live before its exit is not considered a startup failure
const MIN_SHARD_LIFETIME: Duration = Duration::from_secs(5);

/// how many shards may die right after startup before respawning is given up on
const MAX_QUICK_SHARD_DEATHS: u32 = 3;

/// main entry point for the server
pub struct Sfu {
    backend: BackendHandle,
    // TEMP: quic mesh experiment disabled for now
    // mesh: MeshHandle,
    /// running shards, keyed by the id of the task running them
    shards: HashMap<Id, SfuShard>,
    shard_tasks: JoinSet<Result<()>>,
    shard_events_tx: mpsc::UnboundedSender<ShardEvent>,
    /// shards in a row that died right after they were spawned
    quick_shard_deaths: u32,
    routing: CallRouting,
    config_full: Box<Config>,
    config: Box<ConfigVoice>,
    metrics: Option<Arc<VoiceMetrics>>,
}

/// owns the mapping between active calls, hosting shards, peer sessions, and users
///
/// keeps call membership and `user_to_channel` consistent across reconnects and shard exits.
#[derive(Default)]
struct CallRouting {
    next_peer_id: u64,
    calls: HashMap<ChannelId, Call>,
    user_to_channel: HashMap<UserId, ChannelId>,
}

/// a single voice call known by this sfu
///
/// contains routing data and logic for local and remote cascading
pub struct Call {
    shard: ShardHandle,
    /// task id of the shard hosting this call
    shard_task: Id,
    /// active peer sessions assigned to this call, keyed by unique SFU session token
    peers: HashMap<PeerSessionId, UserId>,
}

impl CallRouting {
    fn alloc_peer_id(&mut self) -> PeerSessionId {
        self.next_peer_id = self.next_peer_id.wrapping_add(1);
        PeerSessionId(self.next_peer_id)
    }

    fn call_shard(&self, channel_id: ChannelId) -> Option<(Id, ShardHandle)> {
        self.calls
            .get(&channel_id)
            .map(|call| (call.shard_task, call.shard.clone()))
    }

    fn add_peer(
        &mut self,
        channel_id: ChannelId,
        shard_task: Id,
        shard: ShardHandle,
        peer_id: PeerSessionId,
        user_id: UserId,
    ) {
        let call = self.calls.entry(channel_id).or_insert_with(|| Call {
            shard,
            shard_task,
            peers: HashMap::new(),
        });
        call.peers.insert(peer_id, user_id);
        self.user_to_channel.insert(user_id, channel_id);
    }

    /// remove a single peer session
    ///
    /// idempotent if the session was already removed or unknown.
    fn remove_peer(&mut self, channel_id: ChannelId, peer_id: PeerSessionId) {
        let Some(call) = self.calls.get_mut(&channel_id) else {
            return;
        };
        let Some(user_id) = call.peers.remove(&peer_id) else {
            return;
        };
        let user_still_in_call = call.peers.values().any(|&uid| uid == user_id);
        if !user_still_in_call && self.user_to_channel.get(&user_id) == Some(&channel_id) {
            self.user_to_channel.remove(&user_id);
        }
    }

    /// evict a call only if it has no remaining active peers
    ///
    /// guards against `CallClosed` / `CreatePeer` races.
    fn close_call_if_empty(&mut self, channel_id: ChannelId) {
        if self
            .calls
            .get(&channel_id)
            .is_some_and(|call| call.peers.is_empty())
        {
            self.calls.remove(&channel_id);
        }
    }

    /// remove all calls hosted on an exited shard
    ///
    /// clears matching `user_to_channel` entries and returns each unique `(channel_id, user_id)`
    /// to notify the backend about.
    fn remove_shard_calls(&mut self, shard_task: Id) -> Vec<(ChannelId, UserId)> {
        let mut disconnected = Vec::new();
        self.calls.retain(|&channel_id, call| {
            if call.shard_task == shard_task {
                let mut seen = HashSet::new();
                for &user_id in call.peers.values() {
                    if seen.insert(user_id) {
                        disconnected.push((channel_id, user_id));
                    }
                }
                false
            } else {
                true
            }
        });

        for &(channel_id, user_id) in &disconnected {
            if self.user_to_channel.get(&user_id) == Some(&channel_id) {
                self.user_to_channel.remove(&user_id);
            }
        }

        disconnected
    }
}

/// a shard that is currently running
struct SfuShard {
    handle: ShardHandle,
    /// udp port the shard's media socket is bound to
    port: u16,
    spawned_at: Instant,
    metrics: Option<Arc<ShardMetrics>>,
}

pub struct SfuHandle {
    task: JoinHandle<()>,
}

impl Sfu {
    pub async fn serve(config: Config) -> Result<SfuHandle> {
        let voice_config = config
            .voice
            .clone()
            .ok_or_else(|| Error::Config("voice config required".into()))?;

        let num_shards = match voice_config.workers {
            Some(0) => return Err(Error::Config("voice.workers must be at least 1".into())),
            Some(workers) => usize::from(workers),
            None => num_cpus::get().max(1),
        };

        let mut ports = PortAllocator::new(
            voice_config.rtp_port_min,
            voice_config.rtp_port_max,
            num_shards,
            [voice_config.quic_port, voice_config.stun_port.unwrap_or(0)],
        )?;

        let (backend_conn, backend) = BackendConnection::new(config.clone())?;
        // subscribe before connecting to the backend so initial commands (e.g. Init) are not dropped
        let commands = backend.subscribe();

        // TEMP: quic mesh experiment disabled for now
        // let mesh = Mesh::spawn(&config).await?;
        let metrics = config.otel.enabled.then(|| {
            let metrics = Arc::new(VoiceMetrics::new());
            metrics.register();
            metrics
        });

        let (shard_events_tx, shard_events_rx) = mpsc::unbounded_channel();

        let mut me = Sfu {
            backend,
            // mesh,
            shards: HashMap::new(),
            shard_tasks: JoinSet::new(),
            shard_events_tx,
            quick_shard_deaths: 0,
            routing: CallRouting::default(),
            config_full: Box::new(config),
            config: Box::new(voice_config),
            metrics,
        };

        // spawn shards before connecting to the backend so this sfu is ready to accept calls
        info!("Spawning {num_shards} shards");
        let mut started = 0;
        for _ in 0..num_shards {
            match me.spawn_shard(&mut ports).await {
                Ok(()) => started += 1,
                Err(e) => error!("Failed to spawn shard: {e}"),
            }
        }

        if started == 0 {
            me.shard_tasks.shutdown().await;
            return Err(Error::Config("failed to spawn any shards".into()));
        }
        info!("Spawned {started}/{num_shards} shards");

        let backend_task = backend_conn.spawn();
        let task = tokio::spawn(me.run(ports, commands, shard_events_rx, backend_task));

        Ok(SfuHandle { task })
    }

    async fn run(
        mut self,
        mut ports: PortAllocator,
        commands: impl Stream<Item = SfuCommand> + Send + 'static,
        mut shard_events_rx: mpsc::UnboundedReceiver<ShardEvent>,
        backend_task: JoinHandle<()>,
    ) {
        let mut commands = Box::pin(commands);

        loop {
            tokio::select! {
                cmd = commands.next() => {
                    let Some(cmd) = cmd else {
                        error!("Backend command stream closed, stopping SFU");
                        break;
                    };
                    self.handle_command(cmd).await;
                }
                Some(event) = shard_events_rx.recv() => {
                    self.handle_shard_event(event);
                }
                Some(res) = self.shard_tasks.join_next_with_id(), if !self.shard_tasks.is_empty() => {
                    self.handle_shard_exit(res, &mut ports).await;
                    if self.shards.is_empty() {
                        error!("All shards exited and none could be respawned, stopping SFU");
                        break;
                    }
                }
            }
        }

        // disconnect from the backend and shut down any remaining shards so the backend
        // stops routing calls to this sfu
        backend_task.abort();
        self.shard_tasks.shutdown().await;
    }

    fn handle_shard_event(&mut self, event: ShardEvent) {
        match event {
            ShardEvent::PeerRemoved {
                channel_id,
                peer_id,
                ..
            } => {
                self.routing.remove_peer(channel_id, peer_id);
            }
            ShardEvent::CallClosed { channel_id } => {
                self.routing.close_call_if_empty(channel_id);
            }
        }
    }

    async fn handle_command(&mut self, cmd: SfuCommand) {
        debug!("Received SfuCommand: {:?}", cmd);
        match cmd {
            SfuCommand::Init { sfu_id } => {
                debug!(?sfu_id, "sfu init");
            }
            SfuCommand::CreatePeer { channel_id, state } => {
                let user_id = state.user_id;
                tracing::info_span!(
                    "sfu.create_peer",
                    channel_id = ?channel_id,
                    user_id = %user_id
                )
                .in_scope(|| {
                    debug!(?channel_id, ?user_id, "Creating peer");

                    let (shard_task, shard) = match self.routing.call_shard(channel_id) {
                        Some((shard_task, shard)) => {
                            debug!(?channel_id, "Using existing call shard");
                            (shard_task, shard)
                        }
                        None => {
                            debug!(?channel_id, "Creating new call for channel");
                            // TODO: select shard based on load
                            let Some((shard_task, shard)) = self.select_shard() else {
                                error!("No shards available to handle CreatePeer");
                                return;
                            };
                            (shard_task, shard)
                        }
                    };

                    let peer_id = self.routing.alloc_peer_id();
                    if let Err(e) = shard.create_peer(channel_id, peer_id, state) {
                        warn!(?channel_id, ?user_id, "Failed to create peer on shard: {e}");
                        return;
                    }

                    self.routing
                        .add_peer(channel_id, shard_task, shard, peer_id, user_id);
                });
            }
            SfuCommand::Signalling {
                user_id,
                channel_id,
                inner,
            } => {
                tracing::info_span!(
                    "sfu.signalling",
                    channel_id = ?channel_id,
                    user_id = %user_id
                )
                .in_scope(|| {
                    debug!(?user_id, ?channel_id, ?inner, "Received signalling command");
                    if let Some((_, shard)) = self.routing.call_shard(channel_id) {
                        if let Err(e) = shard.handle_signalling(channel_id, user_id, inner) {
                            warn!(?channel_id, ?user_id, "Failed to forward signalling: {e}");
                        }
                    } else {
                        warn!("Received signalling for unknown channel {:?}", channel_id);
                    }
                });
            }
            // SfuCommand::GenerateKeyframe {
            //     mid,
            //     rid,
            //     kind,
            //     user_id,
            // } => {
            //     if let Some(channel_id) = self.user_to_channel.get(&user_id).copied() {
            //         if let Some(call) = self.calls.get(&channel_id) {
            //             call.shard
            //                 .generate_keyframe(channel_id, user_id, mid, rid, kind.into());
            //         }
            //     }
            // }
            // TODO: handle more commands
            _ => {
                warn!("Unhandled SfuCommand");
            }
        }
    }

    async fn spawn_shard(&mut self, ports: &mut PortAllocator) -> Result<()> {
        for port in ports.candidates() {
            match Shard::new(
                self.backend.clone(),
                self.shard_events_tx.clone(),
                (*self.config).clone(),
                port,
                self.metrics.clone(),
            )
            .await
            {
                Ok((shard, handle)) => {
                    ports.mark_used(port);
                    info!(port, "Spawned shard");
                    let shard_metrics = shard.metrics();

                    let task = self.shard_tasks.spawn(async move {
                        shard.run().await;
                        Ok(())
                    });
                    self.shards.insert(
                        task.id(),
                        SfuShard {
                            handle,
                            port,
                            spawned_at: Instant::now(),
                            metrics: shard_metrics,
                        },
                    );

                    return Ok(());
                }
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    warn!(port, "RTP port already in use, trying next");
                }
                Err(e) => return Err(e),
            }
        }

        Err(Error::Config(
            "exhausted rtp udp port range without binding a shard".into(),
        ))
    }

    /// pick a shard to host a new call
    // TODO: select shard based on load
    fn select_shard(&self) -> Option<(Id, ShardHandle)> {
        self.shards
            .iter()
            .next()
            .map(|(id, shard)| (*id, shard.handle.clone()))
    }

    /// clean up after a shard task, then replace it
    async fn handle_shard_exit(
        &mut self,
        res: ::core::result::Result<(Id, Result<()>), JoinError>,
        ports: &mut PortAllocator,
    ) {
        let (task_id, reason) = match res {
            Ok((id, Ok(()))) => (id, "exited".to_string()),
            Ok((id, Err(e))) => (id, format!("failed: {e}")),
            Err(e) => (e.id(), format!("panicked: {e}")),
        };

        let Some(shard) = self.shards.remove(&task_id) else {
            return;
        };

        error!(port = shard.port, "Shard task {reason}");
        ports.release(shard.port);

        if let (Some(metrics), Some(shard_metrics)) = (&self.metrics, &shard.metrics) {
            metrics.unregister_shard(shard_metrics);
        }

        // the peers of this shard are gone with it; clean up routing state and notify backend
        for (channel_id, user_id) in self.routing.remove_shard_calls(task_id) {
            if let Err(e) = self.backend.send(SfuEvent::PeerDisconnect {
                user_id,
                channel_id,
            }) {
                warn!(
                    ?channel_id,
                    %user_id,
                    "Failed to send PeerDisconnect after shard exit: {e}"
                );
            }
        }

        // spawning is broken if shards keep dying right after they start
        if shard.spawned_at.elapsed() < MIN_SHARD_LIFETIME {
            self.quick_shard_deaths += 1;
        } else {
            self.quick_shard_deaths = 0;
        }

        if self.quick_shard_deaths >= MAX_QUICK_SHARD_DEATHS {
            error!("Not respawning shard: shards keep dying right after startup");
            return;
        }

        info!(port = shard.port, "Respawning shard");
        if let Err(e) = self.spawn_shard(ports).await {
            error!("Failed to respawn shard: {e}");
        }
    }
}

impl Call {
    // fn new() -> Self { todo!() }
}

impl SfuHandle {
    /// wait for the sfu task to exit
    pub async fn wait(self) -> Result<()> {
        self.task
            .await
            .map_err(|e| Error::Backend(format!("sfu task failed: {e}")))
    }

    /// cleanly shutdown this sfu
    pub async fn shutdown(self) -> Result<()> {
        // probably use CancellationToken
        todo!()
    }

    // fn metrics(&self) -> ...
}

#[cfg(test)]
mod tests {
    use common::v1::types::{
        ConnectionId, SessionId,
        misc::Time,
        voice::{
            internal::{SfuVoiceFlags, SfuVoiceState},
            messages::SignallingCommand,
        },
    };

    use crate::server::shard::ShardCommand;

    use super::*;

    fn test_config() -> (Config, ConfigVoice) {
        let config: Config = serde_json::from_value(serde_json::json!({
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
        }))
        .unwrap();
        let voice = config.voice.clone().unwrap();
        (config, voice)
    }

    fn test_voice_state(user_id: UserId) -> SfuVoiceState {
        SfuVoiceState {
            user_id,
            session_id: SessionId::new(),
            connection_id: ConnectionId::new(),
            joined_at: Time::now_utc(),
            flags: SfuVoiceFlags::Video,
        }
    }

    fn test_sfu(metrics: Option<Arc<VoiceMetrics>>) -> (Sfu, mpsc::UnboundedReceiver<SfuEvent>) {
        let (backend, backend_rx) = BackendHandle::test_pair();
        let (shard_events_tx, _shard_events_rx) = mpsc::unbounded_channel();
        let (config_full, config) = test_config();
        let sfu = Sfu {
            backend,
            shards: HashMap::new(),
            shard_tasks: JoinSet::new(),
            shard_events_tx,
            quick_shard_deaths: 0,
            routing: CallRouting::default(),
            config_full: Box::new(config_full),
            config: Box::new(config),
            metrics,
        };
        (sfu, backend_rx)
    }

    fn add_stub_shard(
        sfu: &mut Sfu,
        port: u16,
        exit_immediately: bool,
    ) -> (Id, mpsc::Receiver<ShardCommand>) {
        let (handle, cmd_rx) = ShardHandle::test_pair();
        let shard_metrics = sfu.metrics.as_ref().map(|m| m.register_shard());
        let task = if exit_immediately {
            sfu.shard_tasks.spawn(async { Ok(()) })
        } else {
            sfu.shard_tasks.spawn(async {
                std::future::pending::<()>().await;
                Ok(())
            })
        };
        let task_id = task.id();
        sfu.shards.insert(
            task_id,
            SfuShard {
                handle,
                port,
                spawned_at: Instant::now(),
                metrics: shard_metrics,
            },
        );
        (task_id, cmd_rx)
    }

    fn recv_create_peer_id(rx: &mut mpsc::Receiver<ShardCommand>) -> PeerSessionId {
        match rx.try_recv().expect("expected CreatePeer command") {
            ShardCommand::CreatePeer { peer_id, .. } => peer_id,
            ShardCommand::Signalling { .. } => panic!("expected CreatePeer, got Signalling"),
        }
    }

    #[tokio::test]
    async fn overlapping_reconnect_keeps_user_and_call_alive_until_last_peer_removed() {
        let (mut sfu, _backend_rx) = test_sfu(None);
        let (_shard_id, mut shard_rx) = add_stub_shard(&mut sfu, 50000, false);

        let channel_id = ChannelId::new();
        let user_id = UserId::new();

        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_id),
        })
        .await;
        let peer_1 = recv_create_peer_id(&mut shard_rx);

        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_id),
        })
        .await;
        let peer_2 = recv_create_peer_id(&mut shard_rx);
        assert_ne!(peer_1, peer_2);

        // Old peer disconnect must NOT clear user_to_channel or allow CallClosed to evict the call
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: peer_1,
        });
        assert_eq!(
            sfu.routing.user_to_channel.get(&user_id),
            Some(&channel_id)
        );
        sfu.handle_shard_event(ShardEvent::CallClosed { channel_id });
        assert!(sfu.routing.call_shard(channel_id).is_some());

        // Second peer disconnect clears user_to_channel and allows CallClosed to evict the call
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: peer_2,
        });
        assert_eq!(sfu.routing.user_to_channel.get(&user_id), None);
        sfu.handle_shard_event(ShardEvent::CallClosed { channel_id });
        assert!(sfu.routing.call_shard(channel_id).is_none());

        sfu.shard_tasks.abort_all();
    }

    #[tokio::test]
    async fn idle_call_closed_race_does_not_evict_call_with_inflight_create_peer() {
        let (mut sfu, _backend_rx) = test_sfu(None);
        let (_shard_id, mut shard_rx) = add_stub_shard(&mut sfu, 50000, false);

        let channel_id = ChannelId::new();
        let user_1 = UserId::new();
        let user_2 = UserId::new();

        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_1),
        })
        .await;
        let peer_1 = recv_create_peer_id(&mut shard_rx);

        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id: user_1,
            peer_id: peer_1,
        });
        assert_eq!(sfu.routing.user_to_channel.get(&user_1), None);

        // New CreatePeer arrives before queued CallClosed is processed
        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_2),
        })
        .await;
        let _peer_2 = recv_create_peer_id(&mut shard_rx);

        // Stale CallClosed must NOT remove the call now hosting user_2
        sfu.handle_shard_event(ShardEvent::CallClosed { channel_id });
        assert!(sfu.routing.call_shard(channel_id).is_some());
        assert_eq!(sfu.routing.user_to_channel.get(&user_2), Some(&channel_id));

        // Subsequent signalling for user_2 still routes to the shard
        sfu.handle_command(SfuCommand::Signalling {
            user_id: user_2,
            channel_id,
            inner: SignallingCommand::Disconnect,
        })
        .await;
        assert!(matches!(
            shard_rx.try_recv().unwrap(),
            ShardCommand::Signalling {
                channel_id: c,
                user_id: u,
                ..
            } if c == channel_id && u == user_2
        ));

        sfu.shard_tasks.abort_all();
    }

    #[tokio::test]
    async fn duplicate_or_spurious_peer_removed_is_idempotent() {
        let (mut sfu, _backend_rx) = test_sfu(None);
        let (_shard_id, mut shard_rx) = add_stub_shard(&mut sfu, 50000, false);

        let channel_id = ChannelId::new();
        let user_id = UserId::new();

        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_id),
        })
        .await;
        let peer_1 = recv_create_peer_id(&mut shard_rx);

        sfu.handle_command(SfuCommand::CreatePeer {
            channel_id,
            state: test_voice_state(user_id),
        })
        .await;
        let peer_2 = recv_create_peer_id(&mut shard_rx);

        // Duplicate removal of peer_1 plus spurious ids/channels must never drop peer_2
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: peer_1,
        });
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: peer_1,
        });
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: PeerSessionId(9999),
        });
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id: ChannelId::new(),
            user_id,
            peer_id: peer_2,
        });

        assert_eq!(
            sfu.routing.user_to_channel.get(&user_id),
            Some(&channel_id)
        );
        sfu.handle_shard_event(ShardEvent::CallClosed { channel_id });
        assert!(sfu.routing.call_shard(channel_id).is_some());

        // Removing peer_2 cleanly finishes cleanup
        sfu.handle_shard_event(ShardEvent::PeerRemoved {
            channel_id,
            user_id,
            peer_id: peer_2,
        });
        assert_eq!(sfu.routing.user_to_channel.get(&user_id), None);
        sfu.handle_shard_event(ShardEvent::CallClosed { channel_id });
        assert!(sfu.routing.call_shard(channel_id).is_none());

        sfu.shard_tasks.abort_all();
    }

    #[tokio::test]
    async fn shard_exit_notifies_backend_once_per_user_and_cleans_routing() {
        let voice_metrics = Arc::new(VoiceMetrics::new());
        let (mut sfu, mut backend_rx) = test_sfu(Some(Arc::clone(&voice_metrics)));
        // prevent test from trying to spawn a real replacement UDP shard
        sfu.quick_shard_deaths = MAX_QUICK_SHARD_DEATHS;

        let mut ports = PortAllocator::new(50000, 50010, 2, [0, 0]).unwrap();
        let (shard_1, _rx_1) = add_stub_shard(&mut sfu, 50000, true);
        ports.mark_used(50000);
        let (shard_2, _rx_2) = add_stub_shard(&mut sfu, 50001, false);
        ports.mark_used(50001);
        assert_eq!(voice_metrics.active_shards(), 2);

        let chan_1 = ChannelId::new();
        let chan_2 = ChannelId::new();
        let user_a = UserId::new();
        let user_b = UserId::new();
        let user_c = UserId::new();
        let user_moved = UserId::new();

        let h1 = sfu.shards[&shard_1].handle.clone();
        let h2 = sfu.shards[&shard_2].handle.clone();

        // user_a has two overlapping peers on shard_1; should only emit one PeerDisconnect
        let p1 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_1, shard_1, h1.clone(), p1, user_a);
        let p2 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_1, shard_1, h1.clone(), p2, user_a);
        let p3 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_1, shard_1, h1.clone(), p3, user_b);
        // user_moved joined chan_1 on shard_1, then moved to chan_2 on shard_2
        let p4 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_1, shard_1, h1, p4, user_moved);
        let p5 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_2, shard_2, h2.clone(), p5, user_moved);
        let p6 = sfu.routing.alloc_peer_id();
        sfu.routing.add_peer(chan_2, shard_2, h2, p6, user_c);

        let res = sfu
            .shard_tasks
            .join_next_with_id()
            .await
            .expect("shard_1 should exit immediately");
        sfu.handle_shard_exit(res, &mut ports).await;

        assert_eq!(voice_metrics.active_shards(), 1);
        assert!(sfu.routing.call_shard(chan_1).is_none());
        assert!(sfu.routing.call_shard(chan_2).is_some());
        assert_eq!(sfu.routing.user_to_channel.get(&user_a), None);
        assert_eq!(sfu.routing.user_to_channel.get(&user_b), None);
        assert_eq!(sfu.routing.user_to_channel.get(&user_c), Some(&chan_2));
        assert_eq!(
            sfu.routing.user_to_channel.get(&user_moved),
            Some(&chan_2)
        );

        let mut disconnected = Vec::new();
        while let Ok(ev) = backend_rx.try_recv() {
            match ev {
                SfuEvent::PeerDisconnect {
                    user_id,
                    channel_id,
                } => disconnected.push((channel_id, user_id)),
                other => panic!("unexpected backend event: {other:?}"),
            }
        }
        assert_eq!(disconnected.len(), 3);
        let disconnected_set: HashSet<_> = disconnected.into_iter().collect();
        assert_eq!(
            disconnected_set,
            HashSet::from([(chan_1, user_a), (chan_1, user_b), (chan_1, user_moved)])
        );

        sfu.shard_tasks.abort_all();
    }
}
