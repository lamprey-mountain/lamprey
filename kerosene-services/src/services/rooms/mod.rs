use crate::consts::IDLE_TIMEOUT_ROOM;
use crate::globals::messaging::Broadcast;
use crate::services::rooms::actor::SyncMessage;
use common::v1::types::util::{Changes, Diff, Time};
use common::v1::types::{
    AuditLogEntryType, ChannelId, ChannelType, MessageSync, MessageType, PaginationQuery, RoleId,
    Room, RoomCreate, RoomId, RoomMemberOrigin, RoomMemberPut, RoomPatch, RoomType, UserId,
};
use common::v2::types::{AUTOMOD_USER_ID, DYNAMIC_APP_OWNER_ID, SERVER_ROOM_ID, SERVER_USER_ID};
use kerosene_core::error::ServerError;
use kerosene_core::types::auth::{Auth5, Auth5Ext};
use lamprey_backend_data_postgres::DbUserCreate;
use moka::future::Cache;
use moka::sync::Cache as SyncCache;
use std::time::Duration;
use validator::Validate;

use crate::consts::MAX_LOADED_ROOMS;
use crate::prelude::*;
use crate::services::media::MediaLinker;
use crate::services::room_template::builtin;
use crate::types::{DbMessageCreate, DbRoomCreate};
use common::v2::types::media::MediaLinkType;

pub mod actor;
pub mod types;
mod user_rooms;
pub mod utils;

use user_rooms::UserRooms;

pub use actor::{RoomActor, RoomHandle};
pub use types::{
    CachedChannel, CachedPermissionOverwrite, CachedRole, CachedRoomMember, CachedThread,
    LoadedRoom, RoomSnapshot, RoomUnavailable,
};

pub struct ServiceRooms {
    globals: Globals,
    idempotency_keys: Cache<String, RoomHandle>,
    pub(crate) actors: SyncCache<RoomId, RoomHandle>,

    // map of user to rooms they're in for presence/user updates
    user_rooms: UserRooms,
}

impl ServiceRooms {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            idempotency_keys: Cache::builder()
                .time_to_live(Duration::from_secs(300))
                .build(),
            actors: SyncCache::builder()
                .max_capacity(MAX_LOADED_ROOMS)
                .time_to_idle(Duration::from_secs(IDLE_TIMEOUT_ROOM))
                .support_invalidation_closures()
                .eviction_listener(|room_id, handle: RoomHandle, cause| {
                    tracing::debug!(?room_id, ?cause, "Evicting room actor");
                    // Use Kameo's kill to stop the actor
                    let _ = handle.actor_ref.kill();
                })
                .build(),
            user_rooms: UserRooms::default(),
        }
    }

    /// create the server user and room if it doesnt exist
    // TODO: move this to some other setup service or thing?
    pub async fn init_server_room(&self) -> Result<()> {
        let mut txn = self.globals.begin().await?;
        for (id, name) in [
            (SERVER_USER_ID, "root"),
            (AUTOMOD_USER_ID, "automod"),
            (DYNAMIC_APP_OWNER_ID, "dynamic oauth applications"),
        ] {
            if txn.user_get(id).await.is_err() {
                txn.user_create(DbUserCreate {
                    id: Some(id),
                    parent_id: None,
                    name: name.to_string(),
                    description: None,
                    puppet: None,
                    registered_at: Some(Time::now_utc()),
                    system: true,
                    bot: false,
                    remote: None,
                })
                .await?;
            }
        }
        if txn.room_get(SERVER_ROOM_ID).await.is_err() {
            self.create_system(
                RoomCreate {
                    name: "server".to_string(),
                    description: None,
                    icon: None,
                    banner: None,
                    public: Some(false),
                },
                SERVER_USER_ID,
                DbRoomCreate {
                    id: Some(SERVER_ROOM_ID),
                    ty: RoomType::Server,
                    welcome_channel_id: None,
                    remote: None,
                },
            )
            .await?;
        }
        txn.commit().await?;

        Ok(())
    }

    /// get a handle to a room
    pub fn load(&self, room_id: RoomId) -> RoomHandle {
        self.actors.get_with(room_id, || {
            RoomActor::spawn_room(room_id, self.globals.clone())
        })
    }

    /// load a room snapshot, ensuring members are loaded if requested.
    pub async fn load_snapshot(
        &self,
        room_id: RoomId,
        ensure_members: bool,
    ) -> Result<Arc<RoomSnapshot>> {
        let handle = self.load(room_id);
        handle.ready(ensure_members).await?;
        Ok(handle.snapshot())
    }

    /// load all rooms a user is in
    pub async fn load_all_for_user(&self, user_id: UserId) -> Vec<Result<Arc<RoomSnapshot>>> {
        let mut room_ids = self.cached_room_ids(user_id);

        // supplement cache with database to ensure completeness
        // TODO: better error logging/handling
        if let Ok(mut data) = self.globals.begin_read().await {
            // PERF: pass data from room_list to spawn_room to avoid n+1 queries
            // PERF: maybe batch other data fetching as well (members, roles, etc...)
            if let Ok(rooms) = data
                .room_list(
                    user_id,
                    PaginationQuery {
                        from: None,
                        to: None,
                        dir: None,
                        limit: Some(1024),
                    },
                    false,
                )
                .await
            {
                for room in rooms.items {
                    if !room_ids.contains(&room.id) {
                        room_ids.push(room.id);
                    }
                }
            }
        }

        let mut out = vec![];
        for room_id in room_ids {
            out.push(self.load_snapshot(room_id, false).await);
        }
        out
    }

    /// mark a room as unavailable
    // TODO: make not async (move to RoomHandle?)
    pub async fn mark_unavailable(&self, room_id: RoomId, _reason: RoomUnavailable) {
        if let Some(_handle) = self.actors.get(&room_id) {
            // We can't easily update the watch channel from outside the actor
            // unless we have the Sender.
            // For now, we'll just unload it, which is effectively a "retry soon".
            self.unload_cache(room_id).await;
        }
    }

    /// unload a single room from cache
    // TODO: make not async (move to RoomHandle?)
    pub async fn unload_cache(&self, room_id: RoomId) {
        self.actors.invalidate(&room_id);
    }

    /// unload all rooms from cache
    pub fn unload_all_cache(&self) {
        self.actors.invalidate_all();
    }

    // TODO: make this not require writing room
    #[tracing::instrument(
        name = "rooms.get",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, user_id = ?user_id),
        err,
    )]
    pub async fn get(&self, room_id: RoomId, user_id: Option<UserId>) -> Result<Room> {
        let snapshot = self.load_snapshot(room_id, false).await?;
        let mut room = (*snapshot.get_data().unwrap().room).clone();

        if let Some(user_id) = user_id {
            // PERF: cache
            let mut data = self.globals.begin_read().await?;
            let preferences = data.preferences_room_get(user_id, room_id).await?;
            room.preferences = Some(preferences);
        }

        Ok(room)
    }

    #[tracing::instrument(
        name = "rooms.get_many",
        level = "debug",
        skip_all,
        fields(room_count = room_ids.len(), user_id = ?user_id),
        err,
    )]
    pub async fn get_many(
        &self,
        room_ids: &[RoomId],
        user_id: Option<UserId>,
    ) -> Result<Vec<Room>> {
        let mut rooms = Vec::with_capacity(room_ids.len());

        for room_id in room_ids {
            let snapshot = self.load_snapshot(*room_id, false).await?;
            let room = (*snapshot.get_data().unwrap().room).clone();
            rooms.push(room);
        }

        if let Some(user_id) = user_id {
            self.populate_private(&mut rooms, user_id).await?;
        }

        Ok(rooms)
    }

    pub async fn invalidate(&self, room_id: RoomId) {
        self.unload_cache(room_id).await;
    }

    pub async fn reload(&self, room_id: RoomId) -> Result<()> {
        let mut data = self.globals.begin_read().await?;
        let room = data.room_get(room_id).await?;

        drop(data);

        // Callers immediately read the snapshot for responses and broadcasts.
        // A tell only queues the event; wait for the watch update to publish.
        if let Some(handle) = self.actors.get(&room_id) {
            if handle
                .actor_ref
                .ask(SyncMessage {
                    sync: MessageSync::RoomUpdate { room },
                })
                .await
                .is_err()
            {
                // Fall back to a fresh database load on the next read.
                self.unload_cache(room_id).await;
            }
        }

        Ok(())
    }

    /// register a user as being in a room in the cache
    pub fn member_register(&self, user_id: UserId, room_id: RoomId) {
        self.user_rooms.register(user_id, room_id);
    }

    /// unregister a user from a room in the cache
    pub fn member_unregister(&self, user_id: UserId, room_id: RoomId) {
        self.user_rooms.unregister(user_id, room_id);
    }

    pub(super) fn cached_room_ids(&self, user_id: UserId) -> Vec<RoomId> {
        self.user_rooms.snapshot(user_id)
    }

    pub(super) fn prune_orphaned_memberships(&self) {
        self.user_rooms
            .retain(|room_id| self.actors.contains_key(room_id));
    }

    pub fn purge_cache(&self) {
        self.unload_all_cache();
    }

    /// Try to send a sync message to a room actor. Returns Ok(true) if sent, Ok(false) if actor is dead.
    async fn try_send_sync(&self, room_id: RoomId, sync: MessageSync) -> Result<bool> {
        let handle = self.actors.get(&room_id);
        let Some(handle) = handle else {
            return Ok(false);
        };

        match handle.actor_ref.tell(SyncMessage { sync }).await {
            Ok(_) => Ok(true),
            Err(_) => {
                // Actor is dead, evict it so next request will respawn
                self.unload_cache(room_id).await;
                Ok(false)
            }
        }
    }

    /// update a room's metadata in the cache
    pub async fn update_cache(&self, room: Room) {
        let room_id = room.id;
        let _ = self
            .try_send_sync(room_id, MessageSync::RoomUpdate { room })
            .await;
    }

    /// reload a member from the database and update the cache
    #[tracing::instrument(
        name = "rooms.member.reload",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, user_id = %user_id),
        err,
    )]
    pub async fn reload_member(&self, room_id: RoomId, user_id: UserId) -> Result<()> {
        let mut data = self.globals.begin_read().await?;
        let member = data.room_member_get(room_id, user_id).await?;
        let user = self.globals.services().users.get(user_id, None).await?;
        let _ = self
            .try_send_sync(room_id, MessageSync::RoomMemberUpdate { member, user })
            .await;
        Ok(())
    }

    /// remove a member from the cache
    #[tracing::instrument(
        name = "rooms.member.remove",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, user_id = %user_id),
    )]
    pub async fn remove_member(&self, room_id: RoomId, user_id: UserId) {
        let _ = self
            .try_send_sync(room_id, MessageSync::RoomMemberDelete { room_id, user_id })
            .await;
    }

    /// reload a role from the database and update the cache
    #[tracing::instrument(
        name = "rooms.role.reload",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, role_id = %role_id),
        err,
    )]
    pub async fn reload_role(&self, room_id: RoomId, role_id: RoleId) -> Result<()> {
        let mut data = self.globals.begin_read().await?;
        let role = data.role_select(room_id, role_id).await?;
        let _ = self
            .try_send_sync(room_id, MessageSync::RoleUpdate { role })
            .await;
        Ok(())
    }

    /// remove a role from the cache
    #[tracing::instrument(
        name = "rooms.role.remove",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, role_id = %role_id),
    )]
    pub async fn remove_role(&self, room_id: RoomId, role_id: RoleId) {
        let _ = self
            .try_send_sync(room_id, MessageSync::RoleDelete { room_id, role_id })
            .await;
    }

    /// reload a channel from the database and update the cache
    #[tracing::instrument(
        name = "rooms.channel.reload",
        level = "debug",
        skip_all,
        fields(room_id = %room_id, channel_id = %channel_id),
        err,
    )]
    pub async fn reload_channel(&self, room_id: RoomId, channel_id: ChannelId) -> Result<()> {
        let mut data = self.globals.begin_read().await?;
        let channel = data.channel_get(channel_id).await?;
        let _ = self
            .try_send_sync(
                room_id,
                MessageSync::ChannelUpdate {
                    channel: Box::new(channel),
                },
            )
            .await;
        Ok(())
    }

    /// remove a channel from the cache
    pub async fn remove_channel(&self, room_id: RoomId, _channel_id: ChannelId) {
        // We don't have a direct "Delete" event that only takes ID for channel,
        // but we can send a dummy ChannelUpdate with is_removed = true if needed,
        // or just use unload_room if it's simpler.
        self.unload_cache(room_id).await;
    }

    /// reload a thread member from the database and update the cache
    pub async fn reload_thread_member(
        &self,
        room_id: RoomId,
        thread_id: ChannelId,
        user_id: UserId,
    ) -> Result<()> {
        let mut data = self.globals.begin_read().await?;
        let member = data.thread_member_get(thread_id, user_id).await?;
        let _ = self
            .try_send_sync(
                room_id,
                MessageSync::ThreadMemberUpsert {
                    room_id: Some(room_id),
                    thread_id,
                    added: vec![member],
                    removed: vec![],
                },
            )
            .await;
        Ok(())
    }

    /// remove a thread member from the cache
    pub async fn remove_thread_member(
        &self,
        room_id: RoomId,
        thread_id: ChannelId,
        user_id: UserId,
    ) {
        let _ = self
            .try_send_sync(
                room_id,
                MessageSync::ThreadMemberUpsert {
                    room_id: Some(room_id),
                    thread_id,
                    added: vec![],
                    removed: vec![user_id],
                },
            )
            .await;
    }

    #[tracing::instrument(
        name = "rooms.update",
        skip_all,
        fields(room_id = %room_id),
        err,
    )]
    pub async fn update<A: Auth5>(
        &self,
        room_id: RoomId,
        auth: &mut A,
        patch: RoomPatch,
    ) -> Result<Room> {
        let mut txn = self.globals.begin().await?;
        let srv = self.globals.services();
        let user = auth.ensure_user()?;
        let user_id = user.id;
        let start = txn.room_get(room_id).await?;
        if !patch.changes(&start) {
            return Ok(start);
        }

        if let Some(icon) = &patch.icon {
            let media = match icon {
                Some(media_id) => Some(txn.media_select(*media_id).await?),
                None => None,
            };
            let mut media_linker = MediaLinker::new_without_user();
            media_linker.delete(MediaLinkType::RoomIcon { room_id });
            if let Some(media) = &media {
                media_linker
                    .create(MediaLinkType::RoomIcon { room_id })
                    .media(media);
            }
            media_linker
                .write(&mut *txn)
                .await
                .map_err(ServerError::from)?;
        }

        if let Some(banner) = &patch.banner {
            let media = match banner {
                Some(media_id) => Some(txn.media_select(*media_id).await?),
                None => None,
            };
            let mut media_linker = MediaLinker::new_without_user();
            media_linker.delete(MediaLinkType::RoomBanner { room_id });
            if let Some(media) = &media {
                media_linker
                    .create(MediaLinkType::RoomBanner { room_id })
                    .media(media);
            }
            media_linker
                .write(&mut *txn)
                .await
                .map_err(ServerError::from)?;
        }

        if let Some(Some(chan_id)) = patch.welcome_channel_id {
            let chan = srv.channels.get(chan_id, None).await?;
            if chan.ty != ChannelType::Text {
                return Err(Error::BadStatic("welcome channel must be text"));
            }
        }

        txn.room_update(room_id, patch).await?;
        txn.room_template_mark_dirty(room_id).await?;

        let updated_room = txn.room_get(room_id).await?;
        txn.commit().await?;
        self.globals
            .services()
            .rooms
            .update_cache(updated_room.clone())
            .await;

        let mut end = updated_room;
        let preferences = self
            .globals
            .begin_read()
            .await?
            .preferences_room_get(user_id, room_id)
            .await?;
        end.preferences = Some(preferences);

        let snapshot = self.load_snapshot(room_id, false).await?;
        let snap = snapshot.get_data().unwrap();
        end.online_count = snap.room.online_count;
        end.member_count = snap.room.member_count;

        let changes = Changes::new()
            .change("name", &start.name, &end.name)
            .change("description", &start.description, &end.description)
            .change("icon", &start.icon, &end.icon)
            .change("banner", &start.banner, &end.banner)
            .change("public", &start.public, &end.public)
            .change(
                "welcome_channel_id",
                &start.welcome_channel_id,
                &end.welcome_channel_id,
            )
            .change("afk_channel_id", &start.afk_channel_id, &end.afk_channel_id)
            .change(
                "afk_channel_timeout",
                &start.afk_channel_timeout,
                &end.afk_channel_timeout,
            )
            .change(
                "invites_paused_until",
                &start.invites_paused_until,
                &end.invites_paused_until,
            )
            .build();

        auth.set_room_id(room_id);
        auth.al_push(AuditLogEntryType::RoomUpdate { changes });

        self.globals
            .messaging()
            .broadcast_room(room_id, MessageSync::RoomUpdate { room: end.clone() })
            .await?;

        Ok(end)
    }

    #[tracing::instrument(
        name = "rooms.create",
        skip_all,
        fields(public = ?create.public, nonce = ?nonce),
        err,
    )]
    pub async fn create<A: Auth5>(
        &self,
        create: RoomCreate,
        auth: &mut A,
        extra: DbRoomCreate,
        nonce: Option<String>,
    ) -> Result<RoomHandle> {
        if let Some(n) = &nonce {
            self.idempotency_keys
                .try_get_with(
                    n.clone(),
                    self.create_inner(create, auth.ensure_user()?.id, auth, extra, nonce.clone()),
                )
                .await
                .map_err(|err| err.fake_clone())
        } else {
            self.create_inner(create, auth.ensure_user()?.id, auth, extra, nonce)
                .await
        }
    }

    #[tracing::instrument(
        name = "rooms.create.system",
        skip_all,
        fields(creator_id = %user_id, public = ?create.public),
        err,
    )]
    pub async fn create_system(
        &self,
        create: RoomCreate,
        user_id: UserId,
        extra: DbRoomCreate,
    ) -> Result<RoomHandle> {
        self.create_inner_no_auth(create, user_id, extra, None)
            .await
    }

    async fn create_inner<A: Auth5>(
        &self,
        create: RoomCreate,
        creator_id: UserId,
        auth: &mut A,
        extra: DbRoomCreate,
        nonce: Option<String>,
    ) -> Result<RoomHandle> {
        let handle = self
            .create_inner_no_auth(create, creator_id, extra, nonce)
            .await?;
        let loaded = handle.ready(true).await?;
        let room = &loaded.room;
        auth.set_room_id(room.id);
        auth.al_push(AuditLogEntryType::RoomCreate {
            changes: Changes::new()
                .add("name", &room.name)
                .add("description", &room.description)
                .add("icon", &room.icon)
                .add("banner", &room.banner)
                .add("public", &room.public)
                .add("welcome_channel_id", &room.welcome_channel_id)
                .add("type", &room.room_type)
                .build(),
        });
        Ok(handle)
    }

    #[tracing::instrument(
        name = "rooms.create.inner",
        level = "debug",
        skip_all,
        fields(creator_id = %creator_id, nonce = ?nonce),
        err,
    )]
    async fn create_inner_no_auth(
        &self,
        create: RoomCreate,
        creator_id: UserId,
        extra: DbRoomCreate,
        nonce: Option<String>,
    ) -> Result<RoomHandle> {
        create.validate()?;
        let srv = self.globals.services();
        let welcome_channel_id = extra.welcome_channel_id;
        let room_type = extra.ty;

        let mut txn = self.globals.begin().await?;
        let mut room = txn.room_create(create.clone(), extra).await?;
        let room_id = room.id;
        txn.room_member_put(
            room_id,
            creator_id,
            Some(RoomMemberOrigin::Creator),
            RoomMemberPut::default(),
        )
        .await?;
        txn.room_set_owner(room_id, creator_id).await?;

        if let Some(media_id) = create.icon {
            // TODO: move check that media is an image to the room service
            let media = txn.media_select(media_id).await?;
            MediaLinker::new_without_user()
                .create(MediaLinkType::RoomIcon { room_id })
                .media(&media)
                .write(&mut *txn)
                .await
                .map_err(ServerError::from)?;
        }

        if let Some(media_id) = create.banner {
            // TODO: move check that media is an image to the room service
            let media = txn.media_select(media_id).await?;
            MediaLinker::new_without_user()
                .create(MediaLinkType::RoomBanner { room_id })
                .media(&media)
                .write(&mut *txn)
                .await
                .map_err(ServerError::from)?;
        }

        txn.commit().await?;

        room.owner_id = Some(creator_id);

        let mut template_items = None;

        if welcome_channel_id.is_none() {
            let snapshot = if room_type == RoomType::Server {
                builtin::server_room()
            } else if create.public.unwrap_or_default() {
                builtin::public_room()
            } else {
                builtin::private_room()
            };

            template_items = Some(
                srv.room_templates
                    .apply_to_room(room_id, creator_id, snapshot)
                    .await?,
            );
        }

        // start up the room actor
        // after applying a room template, we need to reload the room to get its full state anyways
        let handle = RoomActor::spawn_room(room.id, self.globals.clone());
        let loaded = handle.ready(true).await?;

        let broadcast = Broadcast::sync(MessageSync::RoomCreate {
            room: (*loaded.room).clone(),
        })
        .with_option_nonce(nonce);

        // broadcast events
        // PERF(?): batch all of this together into Ambient?
        let messaging = self.globals.messaging();
        messaging.broadcast_room(room_id, broadcast).await?;

        if let Some((roles, channels)) = template_items {
            for role in roles {
                messaging
                    .broadcast_room(room_id, MessageSync::RoleCreate { role })
                    .await?;
            }

            for channel in channels {
                messaging
                    .broadcast_room(
                        room_id,
                        MessageSync::ChannelCreate {
                            channel: Box::new(channel),
                        },
                    )
                    .await?;
            }
        }

        // broadcast member create for the owner
        let cached_member = loaded
            .members
            .get(&creator_id)
            .expect("the owner should be a member of the room");
        messaging
            .broadcast_room(
                room_id,
                MessageSync::RoomMemberCreate {
                    member: cached_member.member.clone(),
                    user: (*cached_member.user).clone(),
                },
            )
            .await?;

        // TODO: stricter field validation based on room type
        // eg. error if welcome_channel_id is passed for RoomType::Emoji

        // PERF: run this in the background
        if loaded.room.welcome_channel_id.is_some() {
            self.send_welcome_message(room_id, creator_id).await?;
        }

        Ok(handle)
    }

    /// sends a MemberJoin message in the default/welcome thread
    pub async fn send_welcome_message(&self, room_id: RoomId, user_id: UserId) -> Result<()> {
        let room = self.get(room_id, None).await?;

        if let Some(wti) = room.welcome_channel_id {
            let mut txn = self.globals.begin().await?;
            let welcome_message_id = txn
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: wti,
                    attachments: vec![],
                    author_id: user_id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::MemberJoin.into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            let welcome_message = txn.message_get(wti, welcome_message_id).await?;

            txn.commit().await?;

            self.globals
                .messaging()
                .broadcast_channel(
                    wti,
                    MessageSync::MessageCreate {
                        message: welcome_message,
                    },
                )
                .await?;
        }

        Ok(())
    }

    /// add private user data to each room
    pub async fn populate_private(&self, rooms: &mut [Room], user_id: UserId) -> Result<()> {
        if rooms.is_empty() {
            return Ok(());
        }

        let mut data = self.globals.begin_read().await?;

        // collect all room ids for batch fetching
        let room_ids: Vec<_> = rooms.iter().map(|r| r.id).collect();

        // fetch preferences for all rooms
        let preferences_map = data.preferences_room_get_many(user_id, &room_ids).await?;

        // populate each room with private data
        for room in rooms {
            if let Some(config) = preferences_map.get(&room.id) {
                room.preferences = Some(config.clone());
            }
        }

        Ok(())
    }

    // pub fn unload(&self, room_id: RoomId);
    // pub fn reload(&self, room_id: RoomId);

    // pub fn create(&self, ...) -> RoomHandle
    // pub fn edit(&self, ...) // maybe put this on RoomHandle?
}
