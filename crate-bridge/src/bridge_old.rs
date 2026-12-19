use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::{
    sync::{Mutex, Semaphore, broadcast, mpsc, oneshot},
    task::JoinHandle,
};
use url::Url;

use crate::{database::Database, prelude::*};

// TEMP: compat
use crate::actor::bridge::BridgeCommand;
pub use crate::types::*;

/// a set of portals
///
/// can automatically create/delete portals as channels are created/deleted
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Realm {
    pub id: RealmId,
    pub continuous: bool,
    pub lamprey: Option<RealmLamprey>,
    pub discord: Option<RealmDiscord>,
}

/// a single logical channel. forwards messages across platforms.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Portal {
    pub id: PortalId,
    pub realm_id: Option<RealmId>,
    pub lamprey: Option<PortalLamprey>,
    pub discord: Option<PortalDiscord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortalLamprey {
    pub channel_id: lamprey::ChannelId,
    pub room_id: lamprey::RoomId,
    pub last_id: lamprey::MessageId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortalDiscord {
    pub guild_id: discord::GuildId,
    pub parent_id: Option<discord::ChannelId>, // for threads
    pub channel_id: discord::ChannelId,
    pub webhook_url: Url,
    pub webhook_id: Option<discord::WebhookId>,
    pub last_id: discord::MessageId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmLamprey {
    pub room_id: lamprey::RoomId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmDiscord {
    pub guild_id: discord::GuildId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealmMember {
    pub realm_id: RealmId,
    pub user_lamprey_id: lamprey::UserId,
    pub nickname: Option<String>,
}

// TEMP: reexport
pub use crate::actor::bridge::BridgeEvent;

// TODO: remove?
#[derive(Debug, Clone)]
pub struct PortalCreate {
    pub realm_id: Option<RealmId>,
    pub source_platform: Platform,
    pub source_id: String,
    pub channel: PortalChannel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadId {
    Discord(discord::ChannelId),
    Lamprey(lamprey::ChannelId),
}

#[derive(Debug, Clone)]
pub struct PortalEventEnvelope {
    pub(crate) parent: opentelemetry::Context,
    pub(crate) queued: std::time::Instant,
    pub event: PortalEvent,
    pub thread: Option<ThreadId>,
}

/// an event that's broadcast to a portal
#[derive(Debug, Clone, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum PortalEvent {
    ChannelUpdate(ChannelData),
    ChannelDelete,

    ThreadCreate(ChannelData),

    MessageCreate(MessageData),
    MessageUpdate(MessageData),
    MessageDelete(MessageId),

    ReactionCreate(MessageId, ReactionKey, User),
    ReactionDelete(MessageId, ReactionKey, User),
    ReactionDeleteKey(MessageId, ReactionKey),
    ReactionDeleteAll(MessageId),

    Typing(User),

    /// re-run the backfill using the persisted last message id
    ///
    /// sent when a platform reconnects, so messages received while the bridge was
    /// offline are not lost
    Backfill,
}

#[derive(Debug, Clone)]
pub enum ReactionKey {
    Discord(discord::ReactionType),
    Lamprey(lamprey::ReactionKey),
}

#[derive(Debug, Clone)]
pub enum RealmEvent {
    ChannelCreate(ChannelData),
    MemberUpdate(RealmMember),
}

// TODO: remove pub from handles

#[derive(Debug, Clone)]
pub struct BridgeHandle {
    pub commands: mpsc::Sender<BridgeCommand>,
    pub events: broadcast::Sender<Arc<BridgeEvent>>,
    pub db: Arc<dyn Database>,

    /// lock to be held when bridging threads
    pub channel_lock: Arc<Mutex<()>>,

    /// limits concurrent portal backfills so startup doesn't spike memory
    pub backfill_semaphore: Arc<Semaphore>,

    /// limits concurrent attachment downloads buffered in memory
    pub media_semaphore: Arc<Semaphore>,
}

// TODO: allow getting Portal data from PortalHandle
#[derive(Debug, Clone)]
pub struct PortalHandle {
    pub id: PortalId,
    pub events: broadcast::Sender<Arc<PortalEventEnvelope>>,
    pub bridge: BridgeHandle,
}

#[derive(Debug, Clone)]
pub struct RealmHandle {
    pub id: RealmId,
    pub events: broadcast::Sender<Arc<RealmEvent>>,
    pub bridge: BridgeHandle,
}

pub struct PlatformHandle {
    pub name: &'static str,
    pub ready: oneshot::Receiver<()>,
    pub task: JoinHandle<Result<()>>,
}

// TODO: make this configurable?
pub const BROADCAST_CHANNEL_CAPACITY: usize = 128;
const MAX_CONCURRENT_BACKFILLS: usize = 4;
const MAX_CONCURRENT_MEDIA_DOWNLOADS: usize = 4;

impl BridgeHandle {
    pub fn new(db: Arc<dyn Database>, commands: mpsc::Sender<BridgeCommand>) -> Self {
        let (events, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        Self {
            commands,
            events,
            db,
            channel_lock: Arc::new(Mutex::new(())),
            backfill_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_BACKFILLS)),
            media_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_MEDIA_DOWNLOADS)),
        }
    }

    pub fn create_portal_handle(&self, id: PortalId) -> PortalHandle {
        PortalHandle::new(id, self.clone())
    }

    pub fn create_realm_handle(&self, id: RealmId) -> RealmHandle {
        RealmHandle::new(id, self.clone())
    }
}

impl PortalHandle {
    pub fn new(id: PortalId, bridge: BridgeHandle) -> Self {
        let (events, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        Self { id, events, bridge }
    }
}

impl RealmHandle {
    pub fn new(id: RealmId, bridge: BridgeHandle) -> Self {
        let (events, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        Self { id, events, bridge }
    }
}
