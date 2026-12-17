use common::v1::types::{
    ConnectionId, MessageHello, Session, UserId,
    presence::{Presence, Status},
};
use dashmap::DashMap;
use std::time::Duration;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::sync::mpsc;
use tokio_util::time::{DelayQueue, delay_queue};

use crate::prelude::*;

const CONNECTION_RESUME_PERIOD: Duration = Duration::from_secs(60);

pub use crate::services::connections::actor::{Connection, ConnectionHandle};

mod actor;
mod subscriptions;
// mod expiry; // TODO: move expiration actor/logic into a submodule

enum ConnectionEvent {
    Disconnected(ConnectionId),
    Attached(ConnectionId),
}

struct ConnectionExpiryActor {
    connections: Arc<DashMap<ConnectionId, ConnectionHandle>>,
    queue: DelayQueue<ConnectionId>,
    keys: HashMap<ConnectionId, delay_queue::Key>,
}

impl ConnectionExpiryActor {
    async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<ConnectionEvent>) {
        loop {
            tokio::select! {
                event = cmd_rx.recv() => {
                    match event {
                        Some(ConnectionEvent::Disconnected(id)) => {
                            let key = self.queue.insert(id, CONNECTION_RESUME_PERIOD);
                            self.keys.insert(id, key);
                        }
                        Some(ConnectionEvent::Attached(id)) => {
                            if let Some(key) = self.keys.remove(&id) {
                                self.queue.try_remove(&key);
                            }
                        }
                        None => break,
                    }
                }
                Some(expired) = self.queue.next(), if !self.queue.is_empty() => {
                    let id = expired.into_inner();
                    self.keys.remove(&id);
                    if let Some(handle) = self.connections.get(&id) {
                        // the connection never resumed, tear down its resources
                        handle.shutdown();
                    }
                }
            }
        }
    }
}

// TODO(#997): limit number of connections per user, ~~clean up old/unused connections~~
// NOTE: im unsure if limiting number of conns is even worthwhile, they aren't
// that expensive. calculating and sending Ambient is though, so it would
// probably be better to ratelimit new connections than limit the total number
// of connections anyways?
pub struct ServiceConnections {
    globals: Globals,
    connections: Arc<DashMap<ConnectionId, ConnectionHandle>>,
    stats: Arc<Stats>,
    cmd_tx: mpsc::UnboundedSender<ConnectionEvent>,
    // tasks: tokio::task::JoinSet<(ConnectionId, Result<()>)>,
    // user_connection_counts: DashMap<UserId, usize>,
}

// TODO: implement and use this
/// connection statistics
#[derive(Debug, Default)]
pub struct Stats {
    /// number of currently open connections
    pub connections: AtomicUsize,

    /// total number of connections opened since startup
    pub connections_total: AtomicUsize,

    /// number of currently open streams
    pub streams: AtomicUsize,
    // TODO: total number of opened connections/streams
    // NOTE: maybe i could include a user -> connection count map?
}

impl ServiceConnections {
    pub fn new(globals: Globals) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let connections = Arc::new(DashMap::new());
        let stats = Arc::new(Stats::default());

        tokio::spawn(
            ConnectionExpiryActor {
                connections: connections.clone(),
                queue: DelayQueue::new(),
                keys: HashMap::new(),
            }
            .run(cmd_rx),
        );

        Self {
            globals,
            connections,
            stats,
            cmd_tx,
        }
    }

    /// create/spawn a new connection.
    ///
    /// does not handle resumes.
    pub async fn accept(&self, hello: MessageHello) -> Result<ConnectionHandle> {
        let srv = self.globals.services();
        let session = srv.sessions.get_by_token(hello.token).await?;

        if session.status.is_bound() {
            return Err(Error::UnauthSession);
        }

        let presence = if let Some(user_id) = session.user_id() {
            let user = srv.users.get(user_id, Some(user_id)).await?;
            (!user.is_suspended()).then(|| {
                let presence = hello.presence.unwrap_or(Presence {
                    status: Status::Online,
                    activities: vec![],
                });
                (user_id, presence)
            })
        } else {
            None
        };

        Ok(self.start((*session).clone(), presence))
    }

    fn start(&self, session: Session, presence: Option<(UserId, Presence)>) -> ConnectionHandle {
        let (connection, handle) = Connection::new(self.globals.clone(), session);
        self.connections.insert(handle.id(), handle.clone());
        self.stats.connections.fetch_add(1, Ordering::Relaxed);
        self.stats.connections_total.fetch_add(1, Ordering::Relaxed);
        if let Some((user_id, presence)) = presence {
            self.globals
                .services()
                .presence
                .set(handle.id(), user_id, presence);
        }
        connection.spawn();
        handle
    }

    fn unregister(&self, id: ConnectionId) {
        if self.connections.remove(&id).is_some() {
            self.stats.connections.fetch_sub(1, Ordering::Relaxed);
            self.cancel_cleanup(id);
        }
    }

    /// get a snapshot of the connection statistics
    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    /// get a connection actor handle from its connection id
    pub fn get(&self, id: ConnectionId) -> Option<ConnectionHandle> {
        self.connections.get(&id).map(|r| r.value().clone())
    }

    fn schedule_cleanup(&self, id: ConnectionId) {
        let _ = self.cmd_tx.send(ConnectionEvent::Disconnected(id));
    }

    fn cancel_cleanup(&self, id: ConnectionId) {
        let _ = self.cmd_tx.send(ConnectionEvent::Attached(id));
    }
}
