use std::{
    collections::HashMap,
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
        shard::{Shard, ShardEvent, ShardHandle},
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
    calls: HashMap<ChannelId, Call>,
    user_to_channel: HashMap<UserId, ChannelId>,
    config_full: Box<Config>,
    config: Box<ConfigVoice>,
    metrics: Option<Arc<VoiceMetrics>>,
}

/// a single voice call known by this sfu
///
/// contains routing data and logic for local and remote cascading
pub struct Call {
    shard: ShardHandle,
    /// task id of the shard hosting this call
    shard_task: Id,
    /// active peer count per user assigned to this call on this shard
    users: HashMap<UserId, usize>,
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
            calls: HashMap::new(),
            user_to_channel: HashMap::new(),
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
                user_id,
            } => {
                if let Some(call) = self.calls.get_mut(&channel_id) {
                    if let Some(count) = call.users.get_mut(&user_id) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            call.users.remove(&user_id);
                            if self.user_to_channel.get(&user_id) == Some(&channel_id) {
                                self.user_to_channel.remove(&user_id);
                            }
                        }
                    }
                }
            }
            ShardEvent::CallClosed { channel_id } => {
                if self
                    .calls
                    .get(&channel_id)
                    .is_some_and(|call| call.users.is_empty())
                {
                    self.calls.remove(&channel_id);
                }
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

                    let (shard_task, shard, is_new_call) = match self.calls.get(&channel_id) {
                        Some(call) => {
                            debug!(?channel_id, "Using existing call shard");
                            (call.shard_task, call.shard.clone(), false)
                        }
                        None => {
                            debug!(?channel_id, "Creating new call for channel");
                            // TODO: select shard based on load
                            let Some((shard_task, shard)) = self.select_shard() else {
                                error!("No shards available to handle CreatePeer");
                                return;
                            };
                            (shard_task, shard, true)
                        }
                    };

                    if let Err(e) = shard.create_peer(channel_id, state) {
                        warn!(?channel_id, ?user_id, "Failed to create peer on shard: {e}");
                        return;
                    }

                    let call = if is_new_call {
                        self.calls.entry(channel_id).or_insert_with(|| Call {
                            shard,
                            shard_task,
                            users: HashMap::new(),
                        })
                    } else {
                        self.calls.get_mut(&channel_id).expect("call exists")
                    };
                    *call.users.entry(user_id).or_default() += 1;
                    self.user_to_channel.insert(user_id, channel_id);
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
                    if let Some(call) = self.calls.get(&channel_id) {
                        if let Err(e) = call.shard.handle_signalling(channel_id, user_id, inner) {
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

                    if let Some(metrics) = &self.metrics {
                        metrics.shard_started();
                    }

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

        if let Some(metrics) = &self.metrics {
            if let Some(shard_metrics) = &shard.metrics {
                metrics.unregister_shard(shard_metrics);
            }
            metrics.shard_stopped();
        }

        // the peers of this shard are gone with it; clean up routing state and notify backend
        let mut disconnected_peers = Vec::new();
        self.calls.retain(|&channel_id, call| {
            if call.shard_task == task_id {
                for &user_id in call.users.keys() {
                    disconnected_peers.push((channel_id, user_id));
                }
                false
            } else {
                true
            }
        });

        for (channel_id, user_id) in disconnected_peers {
            if self.user_to_channel.get(&user_id) == Some(&channel_id) {
                self.user_to_channel.remove(&user_id);
            }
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
