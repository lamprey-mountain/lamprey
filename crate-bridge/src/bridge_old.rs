use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex as StdMutex},
};
use tokio::{
    sync::{
        Mutex, Notify, Semaphore,
        broadcast::{
            self,
            error::{RecvError, SendError},
        },
        mpsc, oneshot,
    },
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

impl PortalDiscord {
    /// parse the webhook id and token from the webhook url
    pub fn parse_webhook_url(&self) -> Result<(discord::WebhookId, String)> {
        // skip empty segments so trailing slashes and doubled slashes still parse
        let mut segments = self
            .webhook_url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|segment| !segment.is_empty())
            .rev();
        let token = segments
            .next()
            .ok_or_else(|| anyhow::anyhow!("invalid webhook url"))?
            .to_owned();
        let id: discord::WebhookId = segments
            .next()
            .ok_or_else(|| anyhow::anyhow!("invalid webhook url"))?
            .parse()?;
        Ok((id, token))
    }

    /// return this portal's discord webhook id, falling back to the webhook url
    pub fn resolved_webhook_id(&self) -> Option<discord::WebhookId> {
        self.webhook_id
            .or_else(|| self.parse_webhook_url().ok().map(|(id, _)| id))
    }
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
    pub backfill: bool,
    backfill_epoch: Option<u64>,
}

impl PortalEventEnvelope {
    /// create a live portal event envelope
    pub fn live(event: PortalEvent, thread: Option<ThreadId>) -> Self {
        Self {
            parent: opentelemetry::Context::default(),
            queued: std::time::Instant::now(),
            event,
            thread,
            backfill: false,
            backfill_epoch: None,
        }
    }

    /// create a backfill portal event envelope
    pub fn backfill(event: PortalEvent) -> Self {
        Self {
            parent: opentelemetry::Context::default(),
            queued: std::time::Instant::now(),
            event,
            thread: None,
            backfill: true,
            backfill_epoch: None,
        }
    }

    /// create a backfill portal event envelope tagged with its epoch
    pub fn backfill_for_epoch(event: PortalEvent, epoch: u64) -> Self {
        Self {
            parent: opentelemetry::Context::default(),
            queued: std::time::Instant::now(),
            event,
            thread: None,
            backfill: true,
            backfill_epoch: Some(epoch),
        }
    }

    /// return the backfill epoch that produced this envelope, if any
    pub fn backfill_epoch(&self) -> Option<u64> {
        self.backfill_epoch
    }

    /// return whether this envelope is a backfill event from a non-invalidated epoch
    pub fn is_valid_backfill(&self, handle: &PortalHandle, platform: Platform) -> bool {
        self.backfill && handle.is_backfill_epoch_valid(platform, self.backfill_epoch.unwrap_or(1))
    }
}

/// outcome of sending a backfilled event for a specific epoch
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackfillSend {
    Sent,
    Invalidated,
    Closed,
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

    /// Discord guild nickname for a room linked without a realm.
    DiscordNickname {
        puppet_id: lamprey::UserId,
        nickname: Option<String>,
    },

    /// re-run backfill for a platform from its persisted cursor
    Backfill(Platform),

    /// signal that a platform backfill finished emitting messages
    BackfillComplete(Platform, u64),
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

#[derive(Clone)]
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

    // Cache only channel state. A complete handle owns a clone of this registry.
    portal_handles: Arc<StdMutex<HashMap<PortalId, Arc<PortalBus>>>>,
    realm_handles: Arc<StdMutex<HashMap<RealmId, broadcast::Sender<Arc<RealmEvent>>>>>,
}

#[derive(Debug)]
struct BackfillState {
    requested_epoch: u64,
    produced_epoch: u64,
    completed_epoch: u64,
    /// earliest epoch whose backfill payloads have not been invalidated by consumer lag
    valid_from_epoch: u64,
}

impl Default for BackfillState {
    fn default() -> Self {
        Self {
            requested_epoch: 1,
            produced_epoch: 0,
            completed_epoch: 0,
            valid_from_epoch: 1,
        }
    }
}

// TODO: allow getting Portal data from PortalHandle
#[derive(Debug, Clone)]
pub struct PortalHandle {
    pub id: PortalId,
    pub bridge: BridgeHandle,
    channel: Arc<PortalBus>,
}

#[derive(Debug)]
struct PortalBus {
    events: broadcast::Sender<Arc<PortalEventEnvelope>>,
    drain_notify: Arc<Notify>,
    discord_backfill: StdMutex<BackfillState>,
    lamprey_backfill: StdMutex<BackfillState>,
    discord_backfill_notify: Notify,
    lamprey_backfill_notify: Notify,
}

/// portal event receiver that wakes waiting backfills on drain
pub struct PortalEventReceiver {
    rx: Option<broadcast::Receiver<Arc<PortalEventEnvelope>>>,
    drain_notify: Arc<Notify>,
}

#[derive(Debug, Clone)]
pub struct RealmHandle {
    pub id: RealmId,
    pub events: broadcast::Sender<Arc<RealmEvent>>,
    pub bridge: BridgeHandle,
}

#[derive(Debug, Clone, Default)]
pub struct BridgeInit {
    pub realms: Vec<(Realm, RealmHandle)>,
    pub portals: Vec<(Portal, PortalHandle)>,
}

pub struct PlatformHandle {
    pub name: &'static str,
    pub ready: oneshot::Receiver<()>,
    pub init: oneshot::Sender<BridgeInit>,
    pub task: JoinHandle<Result<()>>,
}

// TODO: make this configurable?
pub const BROADCAST_CHANNEL_CAPACITY: usize = 128;
pub const PORTAL_CHANNEL_CAPACITY: usize = 256;
const MAX_CONCURRENT_BACKFILLS: usize = 4;
const MAX_CONCURRENT_MEDIA_DOWNLOADS: usize = 4;

impl BridgeHandle {
    /// load persisted realms and portals with one handle per id for both platforms
    pub async fn load_initial_state(&self) -> Result<BridgeInit> {
        let realms = self
            .db
            .realm_list()
            .await?
            .into_iter()
            .map(|realm| {
                let handle = self.create_realm_handle(realm.id);
                (realm, handle)
            })
            .collect();
        let portals = self
            .db
            .portal_list()
            .await?
            .into_iter()
            .map(|portal| {
                let handle = self.create_portal_handle(portal.id);
                (portal, handle)
            })
            .collect();
        Ok(BridgeInit { realms, portals })
    }

    pub fn new(db: Arc<dyn Database>, commands: mpsc::Sender<BridgeCommand>) -> Self {
        let (events, _) = broadcast::channel(BROADCAST_CHANNEL_CAPACITY);
        Self {
            commands,
            events,
            db,
            channel_lock: Arc::new(Mutex::new(())),
            backfill_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_BACKFILLS)),
            media_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_MEDIA_DOWNLOADS)),
            portal_handles: Arc::new(StdMutex::new(HashMap::new())),
            realm_handles: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn create_portal_handle(&self, id: PortalId) -> PortalHandle {
        let channel = self
            .portal_handles
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(PortalBus::new)
            .clone();
        PortalHandle {
            id,
            bridge: self.clone(),
            channel,
        }
    }

    pub fn remove_portal_handle(&self, id: PortalId) {
        self.portal_handles.lock().unwrap().remove(&id);
    }

    pub fn create_realm_handle(&self, id: RealmId) -> RealmHandle {
        let events = self
            .realm_handles
            .lock()
            .unwrap()
            .entry(id)
            .or_insert_with(|| broadcast::channel(BROADCAST_CHANNEL_CAPACITY).0)
            .clone();
        RealmHandle {
            id,
            bridge: self.clone(),
            events,
        }
    }

    pub fn remove_realm_handle(&self, id: RealmId) {
        self.realm_handles.lock().unwrap().remove(&id);
    }
}

impl fmt::Debug for BridgeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let portals = self.portal_handles.try_lock().map(|m| m.len()).ok();
        let realms = self.realm_handles.try_lock().map(|m| m.len()).ok();
        f.debug_struct("BridgeHandle")
            .field("commands", &self.commands)
            .field("events", &self.events)
            .field("db", &self.db)
            .field("channel_lock", &self.channel_lock)
            .field("backfill_semaphore", &self.backfill_semaphore)
            .field("media_semaphore", &self.media_semaphore)
            .field("portal_handles_len", &portals)
            .field("realm_handles_len", &realms)
            .finish()
    }
}

impl PortalBus {
    fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(PORTAL_CHANNEL_CAPACITY);
        Arc::new(Self {
            events,
            drain_notify: Arc::new(Notify::new()),
            discord_backfill: StdMutex::new(BackfillState::default()),
            lamprey_backfill: StdMutex::new(BackfillState::default()),
            discord_backfill_notify: Notify::new(),
            lamprey_backfill_notify: Notify::new(),
        })
    }
}

impl PortalHandle {
    pub fn new(id: PortalId, bridge: BridgeHandle) -> Self {
        bridge.create_portal_handle(id)
    }

    /// subscribe to portal events and wake waiting backfills
    pub fn subscribe(&self) -> PortalEventReceiver {
        let rx = self.channel.events.subscribe();
        self.channel.drain_notify.notify_waiters();
        PortalEventReceiver {
            rx: Some(rx),
            drain_notify: self.channel.drain_notify.clone(),
        }
    }

    /// send an event to subscribed portal receivers
    pub fn send(
        &self,
        envelope: Arc<PortalEventEnvelope>,
    ) -> CoreResult<usize, SendError<Arc<PortalEventEnvelope>>> {
        if let PortalEvent::Backfill(platform) = envelope.event {
            self.request_backfill(platform);
        }
        self.channel.events.send(envelope)
    }

    /// wait until both platforms subscribe or all receivers drop
    pub async fn wait_for_peer(&self) -> bool {
        loop {
            let notified = self.channel.drain_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let receivers = self.channel.events.receiver_count();
            if receivers == 0 {
                return false;
            }
            if receivers >= 2 {
                return true;
            }

            notified.await;
        }
    }

    /// send a backfilled event without overrunning slow receivers
    pub async fn send_backfill(&self, envelope: Arc<PortalEventEnvelope>) -> bool {
        let high_water = PORTAL_CHANNEL_CAPACITY / 2;
        loop {
            let notified = self.channel.drain_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let receivers = self.channel.events.receiver_count();
            if receivers == 0 {
                return false;
            }
            if receivers >= 2 && self.channel.events.len() < high_water {
                return self.channel.events.send(envelope).is_ok();
            }

            notified.await;
        }
    }

    /// return the number of active portal receivers
    pub fn receiver_count(&self) -> usize {
        self.channel.events.receiver_count()
    }

    /// return the number of queued portal events
    pub fn len(&self) -> usize {
        self.channel.events.len()
    }

    /// return whether the portal event queue is empty
    pub fn is_empty(&self) -> bool {
        self.channel.events.is_empty()
    }

    /// return whether two handles share the same channel
    pub fn same_channel(&self, other: &Self) -> bool {
        self.channel.events.same_channel(&other.channel.events)
    }

    /// send a backfilled event for an epoch, stopping early if invalidated by lag
    pub async fn send_backfill_for_epoch(
        &self,
        platform: Platform,
        epoch: u64,
        envelope: Arc<PortalEventEnvelope>,
    ) -> BackfillSend {
        let high_water = PORTAL_CHANNEL_CAPACITY / 2;
        loop {
            let notified = self.channel.drain_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if !self.is_backfill_epoch_valid(platform, epoch) {
                return BackfillSend::Invalidated;
            }

            let receivers = self.channel.events.receiver_count();
            if receivers == 0 {
                return BackfillSend::Closed;
            }
            if receivers >= 2 && self.channel.events.len() < high_water {
                return if self.route(platform.label(), envelope) {
                    BackfillSend::Sent
                } else {
                    BackfillSend::Closed
                };
            }

            notified.await;
        }
    }

    fn backfill_state(&self, platform: Platform) -> &StdMutex<BackfillState> {
        match platform {
            Platform::Discord => &self.channel.discord_backfill,
            Platform::Lamprey => &self.channel.lamprey_backfill,
        }
    }

    fn backfill_notify(&self, platform: Platform) -> &Notify {
        match platform {
            Platform::Discord => &self.channel.discord_backfill_notify,
            Platform::Lamprey => &self.channel.lamprey_backfill_notify,
        }
    }

    fn request_backfill(&self, platform: Platform) -> u64 {
        let epoch = {
            let mut state = self.backfill_state(platform).lock().unwrap();
            state.requested_epoch += 1;
            state.requested_epoch
        };
        self.backfill_notify(platform).notify_waiters();
        epoch
    }

    /// invalidate in-flight backfill epochs after consumer lag and request recovery
    pub fn invalidate_backfill_on_lag(&self, platform: Platform) -> u64 {
        let epoch = {
            let mut state = self.backfill_state(platform).lock().unwrap();
            state.requested_epoch += 1;
            state.valid_from_epoch = state.requested_epoch;
            state.requested_epoch
        };
        self.backfill_notify(platform).notify_waiters();
        self.channel.drain_notify.notify_waiters();
        epoch
    }

    /// return whether a backfill epoch has not been invalidated by consumer lag
    pub fn is_backfill_epoch_valid(&self, platform: Platform, epoch: u64) -> bool {
        let state = self.backfill_state(platform).lock().unwrap();
        epoch >= state.valid_from_epoch
    }

    /// wait until a requested backfill epoch needs to be produced
    pub async fn wait_for_backfill_request(&self, platform: Platform) {
        let notify = self.backfill_notify(platform);
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.has_unproduced_backfill(platform) {
                return;
            }

            notified.await;
        }
    }

    /// mark backfill active for a platform if none is pending
    pub fn ensure_backfill_active(&self, platform: Platform) -> u64 {
        let mut state = self.backfill_state(platform).lock().unwrap();
        if state.requested_epoch <= state.completed_epoch {
            state.requested_epoch = state.completed_epoch + 1;
        }
        state.requested_epoch
    }

    /// return the current backfill epoch for a platform
    pub fn backfill_epoch(&self, platform: Platform) -> u64 {
        self.backfill_state(platform)
            .lock()
            .unwrap()
            .requested_epoch
    }

    /// return whether a platform backfill is pending or running
    pub fn is_backfill_active(&self, platform: Platform) -> bool {
        let state = self.backfill_state(platform).lock().unwrap();
        state.requested_epoch > state.completed_epoch
    }

    /// return whether a requested backfill epoch has not finished producing
    pub fn has_unproduced_backfill(&self, platform: Platform) -> bool {
        let state = self.backfill_state(platform).lock().unwrap();
        state.requested_epoch > state.produced_epoch
    }

    /// record the latest backfill epoch produced by a platform
    pub fn mark_backfill_produced(&self, platform: Platform, epoch: u64) {
        let mut state = self.backfill_state(platform).lock().unwrap();
        state.produced_epoch = state.produced_epoch.max(epoch);
    }

    /// mark a platform backfill epoch consumed and return if idle
    pub fn complete_backfill(&self, platform: Platform, epoch: u64) -> bool {
        let mut state = self.backfill_state(platform).lock().unwrap();
        state.completed_epoch = state.completed_epoch.max(epoch);
        state.requested_epoch <= state.completed_epoch
    }
}

impl PortalEventReceiver {
    pub async fn recv(&mut self) -> CoreResult<Arc<PortalEventEnvelope>, RecvError> {
        let res = self.rx.as_mut().expect("receiver dropped").recv().await;
        self.drain_notify.notify_waiters();
        res
    }
}

impl Drop for PortalEventReceiver {
    fn drop(&mut self) {
        drop(self.rx.take());
        self.drain_notify.notify_waiters();
    }
}

impl RealmHandle {
    pub fn new(id: RealmId, bridge: BridgeHandle) -> Self {
        bridge.create_realm_handle(id)
    }
}
