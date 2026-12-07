use common::v1::types::defaults::EVERYONE_TRUSTED;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::oauth::ScopeBits;
use common::v1::types::util::Time;
use common::v1::types::{
    ChannelId, ConnectionId, Permission, PermissionOverwriteType, RoleId, RoomId, SERVER_ROOM_ID,
    Session, UserId,
};
use dashmap::DashMap;
use kerosene_core::compat::authz::AuthCheck;
use kerosene_core::types::auth::{Auth5, Auth5Ext};
use kerosene_core::types::permission::requirements::{Requirements, RequirementsContext};
use lamprey_backend_core::types::permission::{
    CheckVisibility, MemberState, PermissionBits, Permissions, Permissions2, Permissions2Metadata,
    PermissionsFlags, ResourceContext,
};
use moka::future::Cache;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::prelude::*;

// TODO(#995): remove much of this code?
// the permission cache can take up a lot of memory and is unnecessary since i can recalculate when needed, thanks to the new cache system
// cache_perm_room, cache_perm_channel, cache_user_rank, and timeout_tasks can probably be removed entirely
// cache_is_mutual *might* be better in ServiceUsers, and mutual could have more data

pub struct ServicePermissions {
    globals: Globals,
    cache_is_mutual: Cache<(UserId, UserId), bool>,
    timeout_tasks: DashMap<(UserId, RoomId), JoinHandle<()>>,
}

/// how a syncer should route this event
#[derive(Debug, Default, Clone)]
pub enum AuthCheckResult {
    /// don't send this event to the client
    #[default]
    Drop,

    /// forward this event to the client
    Forward,

    /// client must be subscribed to one of these two resources
    Subscribed {
        /// if some, client must be explicitly subscribed to this room
        room_id: Option<RoomId>,

        /// if some, client must be explicitly subscribed to this channel
        channel_id: Option<ChannelId>,
    },
}

impl ServicePermissions {
    pub fn new(globals: Globals) -> Self {
        // not sure what the best way to configure these caches are
        // (userid, roomid) seems a bit inefficient, maybe caching roles would be better
        Self {
            globals,
            cache_is_mutual: Cache::builder()
                .max_capacity(100_000)
                .support_invalidation_closures()
                .build(),
            timeout_tasks: DashMap::new(),
        }
    }

    pub fn purge_cache(&self) {
        self.cache_is_mutual.invalidate_all();
    }

    pub async fn update_timeout_task(
        &self,
        user_id: UserId,
        room_id: RoomId,
        timeout_until: Option<Time>,
    ) {
        if let Some(task) = self.timeout_tasks.remove(&(user_id, room_id)) {
            task.1.abort();
        }

        if let Some(timeout_until) = timeout_until {
            if timeout_until > Time::now_utc() {
                let state = self.globals.clone();
                let handle = tokio::spawn(async move {
                    let duration = (timeout_until.into_inner() - Time::now_utc().into_inner())
                        .try_into()
                        .unwrap_or_default();
                    tokio::time::sleep(duration).await;
                    state
                        .services()
                        .perms
                        .invalidate_room(user_id, room_id)
                        .await;
                });
                self.timeout_tasks.insert((user_id, room_id), handle);
            }
        }
    }

    /// calculate the permissions a user has in a room
    pub async fn for_room(&self, user_id: UserId, room_id: RoomId) -> Result<Permissions> {
        let srv = self.globals.services();
        let room = srv.rooms.load(room_id).ready(true).await?;
        let calc = room.permissions();
        let perms2 = calc.query(Some(user_id), None);
        Ok(perms2.into())
    }

    pub async fn for_room2(&self, user_id: Option<UserId>, room_id: RoomId) -> Result<Permissions> {
        let srv = self.globals.services();
        let room = srv.rooms.load(room_id).ready(true).await?;
        let calc = room.permissions();
        let perms2 = calc.query(user_id, None);
        Ok(perms2.into())
    }

    /// calculate the permissions a user has in a room, returning Permissions2<CheckVisibility>
    pub async fn for_room3(
        &self,
        user_id: Option<UserId>,
        room_id: RoomId,
    ) -> Result<Permissions2<CheckVisibility>> {
        self.for_room3_with_roles(user_id, room_id, None).await
    }

    /// like [`Self::for_room3`], but overrides the member's roles
    pub async fn for_room3_with_roles(
        &self,
        user_id: Option<UserId>,
        room_id: RoomId,
        role_ids: Option<&[RoleId]>,
    ) -> Result<Permissions2<CheckVisibility>> {
        let srv = self.globals.services();
        let room = srv.rooms.load(room_id).ready(true).await?;
        let calc = room.permissions();
        Ok(calc.query_with_roles(user_id, None, role_ids))
    }

    /// calculate the permissions a user has on this server
    pub async fn for_server(&self, user_id: UserId) -> Result<Permissions> {
        self.for_room(user_id, SERVER_ROOM_ID).await
    }

    /// actually calculate the permissions a user has in a channel
    async fn for_channel_inner(
        &self,
        user_id: Option<UserId>,
        channel_id: ChannelId,
    ) -> Result<Permissions2<CheckVisibility>> {
        self.for_channel_inner_with_roles(user_id, channel_id, None)
            .await
    }

    async fn for_channel_inner_with_roles(
        &self,
        user_id: Option<UserId>,
        channel_id: ChannelId,
        role_ids: Option<&[RoleId]>,
    ) -> Result<Permissions2<CheckVisibility>> {
        let srv = self.globals.services();
        let chan = srv.channels.get(channel_id, user_id).await?;

        if let Some(room_id) = chan.room_id {
            let is_thread = chan.is_thread();
            let room = srv.rooms.load(room_id).ready(true).await?;
            let calc = room.permissions();
            let mut perms = calc.query_with_roles(user_id, Some(&chan.into()), role_ids);

            // load slowmode fields
            // PERF: cache slowmode data
            if let Some(uid) = user_id {
                let mut txn = self.globals.begin_read().await?;

                if let Some(expire_at) = txn
                    .channel_get_message_slowmode_expire_at(channel_id, uid)
                    .await?
                {
                    if expire_at > Time::now_utc() {
                        perms.metadata.channel_slowmode_message_active = true;
                    }
                }

                if is_thread {
                    if let Some(expire_at) = txn
                        .channel_get_thread_slowmode_expire_at(channel_id, uid)
                        .await?
                    {
                        if expire_at > Time::now_utc() {
                            perms.metadata.channel_slowmode_thread_active = true;
                        }
                    }
                }
            }

            Ok(perms.into())
        } else {
            if let Some(parent_id) = chan.parent_id {
                // handle threads in dm/gdms
                Box::pin(self.for_channel_inner(user_id, parent_id)).await
            } else {
                let is_recipient = chan.recipients.iter().any(|r| Some(r.id) == user_id);
                let is_owner = chan.owner_id == user_id;

                let mut bits = PermissionBits::default();
                let mut flags = PermissionsFlags::new();

                if is_recipient || is_owner {
                    bits = PermissionBits::from_slice(EVERYONE_TRUSTED);
                    bits.add(Permission::ChannelView);
                } else {
                    flags.set_cannot_view();
                }

                Ok(Permissions2 {
                    visible: flags.can_view(),
                    context: ResourceContext::Channel(None, channel_id),
                    bits,
                    metadata: Permissions2Metadata {
                        rank: 0,
                        member_state: if flags.can_view() {
                            MemberState::Joined {
                                muted: false,
                                deafened: false,
                                timed_out: false,
                                quarantined: false,
                            }
                        } else {
                            MemberState::Lurker
                        },
                        channel_locked: false,
                        channel_slowmode_thread_active: false,
                        channel_slowmode_message_active: false,
                    },
                    state: CheckVisibility,
                })
            }
        }
    }

    /// calculate the permissions a user has in a channel
    // TODO: #[deprecated = "use for_channel3"]
    pub async fn for_channel(&self, user_id: UserId, channel_id: ChannelId) -> Result<Permissions> {
        // why is this wrapped?
        self.for_channel_inner(Some(user_id), channel_id)
            .await
            .map(|p| p.into())
    }

    // TODO: #[deprecated = "use for_channel3"]
    pub async fn for_channel2(
        &self,
        user_id: Option<UserId>,
        channel_id: ChannelId,
    ) -> Result<Permissions> {
        self.for_channel_inner(user_id, channel_id)
            .await
            .map(|p| p.into())
    }

    pub async fn for_channel3(
        &self,
        user_id: Option<UserId>,
        channel_id: ChannelId,
    ) -> Result<Permissions2<CheckVisibility>> {
        self.for_channel_inner(user_id, channel_id).await
    }

    /// like [`Self::for_channel3`], but overrides the member's roles
    pub async fn for_channel3_with_roles(
        &self,
        user_id: Option<UserId>,
        channel_id: ChannelId,
        role_ids: Option<&[RoleId]>,
    ) -> Result<Permissions2<CheckVisibility>> {
        self.for_channel_inner_with_roles(user_id, channel_id, role_ids)
            .await
    }

    pub async fn invalidate_room(&self, user_id: UserId, room_id: RoomId) {
        let _ = self
            .globals
            .services()
            .cache
            .reload_member(room_id, user_id)
            .await;
        // Permission caches removed - permissions are recalculated on-demand
    }

    // NOTE: might be a good idea to be able to invalidate per role
    pub async fn invalidate_room_all(&self, _room_id: RoomId) {
        // Permission caches removed - permissions are recalculated on-demand
    }

    pub async fn invalidate_thread(&self, _user_id: UserId, thread_id: ChannelId) {
        if let Ok(c) = self.globals.services().channels.get(thread_id, None).await {
            if let Some(rid) = c.room_id {
                let _ = self
                    .globals
                    .services()
                    .cache
                    .reload_channel(rid, thread_id)
                    .await;
            }
        }
        // Permission caches removed - permissions are recalculated on-demand
    }

    pub fn invalidate_user_ranks(&self, _room_id: RoomId) {
        // Rank cache removed - ranks are recalculated on-demand
    }

    /// check if two users share a common room
    pub async fn is_mutual(&self, a: UserId, b: UserId) -> Result<bool> {
        if a == b {
            return Ok(true);
        }
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        let mut data = self.globals.begin_read().await?;
        self.cache_is_mutual
            .try_get_with((a, b), data.permission_is_mutual(a, b))
            .await
            .map_err(|err| err.fake_clone())
    }

    pub fn invalidate_is_mutual(&self, user_id: UserId) {
        self.cache_is_mutual
            .invalidate_entries_if(move |(a, b), _| *a == user_id || *b == user_id)
            .expect("failed to invalidate");
    }

    pub async fn permission_overwrite_upsert(
        &self,
        thread_id: ChannelId,
        overwrite_id: Uuid,
        ty: PermissionOverwriteType,
        allow: Vec<Permission>,
        deny: Vec<Permission>,
    ) -> Result<()> {
        let mut data = self.globals.begin().await?;
        data.permission_overwrite_upsert(thread_id.into(), overwrite_id, ty, allow, deny)
            .await?;
        data.commit().await?;

        // Invalidate caches
        self.invalidate_thread_all(thread_id).await;
        Ok(())
    }

    pub async fn permission_overwrite_delete(
        &self,
        thread_id: ChannelId,
        overwrite_id: Uuid,
    ) -> Result<()> {
        let mut data = self.globals.begin().await?;
        data.permission_overwrite_delete(thread_id, overwrite_id)
            .await?;
        data.commit().await?;

        // Invalidate caches
        self.invalidate_thread_all(thread_id).await;
        Ok(())
    }

    async fn invalidate_thread_all(&self, thread_id: ChannelId) {
        // Permission caches removed - permissions are recalculated on-demand

        if let Ok(t) = self.globals.services().channels.get(thread_id, None).await {
            if let Some(room_id) = t.room_id {
                let _ = self
                    .globals
                    .services()
                    .cache
                    .reload_channel(room_id, thread_id)
                    .await;
                self.invalidate_room_all(room_id).await;
            }
        }
    }

    pub async fn get_user_rank(&self, room_id: RoomId, user_id: UserId) -> Result<u16> {
        let srv = self.globals.services();
        let room = srv.rooms.load(room_id).ready(true).await?;
        let calc = room.permissions();
        Ok(calc.query(Some(user_id), None).rank())
    }

    /// get default permissions for the @everyone role
    ///
    /// for public room joining
    // TODO: move to permissions cache
    pub async fn default_for_room(&self, room_id: RoomId) -> Result<Permissions> {
        let mut data = self.globals.begin_read().await?;

        let everyone_role_id = room_id.into_inner().into();
        let role = data.role_select(room_id, everyone_role_id).await?;
        use lamprey_backend_core::types::permission::PermissionBits;
        let mut perms = PermissionBits::default();
        perms.add_all(role.allow.into());
        perms.remove_all(role.deny.into());

        // Convert to Permissions2
        let mut p = Permissions::builder();
        p.perms = perms;
        Ok(p.build())
    }

    /// Get default room permissions for the new system
    pub async fn default_for_room3(
        &self,
        room_id: RoomId,
    ) -> Result<Permissions2<CheckVisibility>> {
        let mut data = self.globals.begin_read().await?;

        let everyone_role_id = room_id.into_inner().into();
        let role = data.role_select(room_id, everyone_role_id).await?;
        use lamprey_backend_core::types::permission::{
            CheckVisibility, PermissionBits, Permissions2,
        };
        let mut bits = PermissionBits::default();
        bits.add_all(role.allow.into());
        bits.remove_all(role.deny.into());

        Ok(Permissions2 {
            visible: true,
            context: ResourceContext::Room(room_id),
            bits,
            metadata: Default::default(),
            state: CheckVisibility::default(),
        })
    }

    /// Check if target user allows DMs from source user
    pub async fn allows_dm_from_user(
        &self,
        source_user_id: UserId,
        target_user_id: UserId,
    ) -> Result<bool> {
        let mut data = self.globals.begin_read().await?;
        data.permission_allows_dm_from_user(source_user_id, target_user_id)
            .await
    }

    /// Check if target user allows friend requests from source user
    pub async fn allows_friend_request_from_user(
        &self,
        source_user_id: UserId,
        target_user_id: UserId,
    ) -> Result<bool> {
        let mut data = self.globals.begin_read().await?;
        data.permission_allows_friend_request_from_user(source_user_id, target_user_id)
            .await
    }

    /// evaluate authorization checks for a sync event
    pub async fn auth_check(
        &self,
        auth_check: &AuthCheck,
        session: &Session,
        connection_id: ConnectionId,
    ) -> Result<AuthCheckResult> {
        // PERF: surely there are ways to optimize this?
        let uid = session.user_id();
        let srv = self.globals.services();
        match auth_check {
            AuthCheck::Room(room_id) => {
                let perms = self.for_room3(uid, *room_id).await?;
                if !perms.visible {
                    Ok(AuthCheckResult::Drop)
                } else if perms.metadata.member_state != MemberState::Lurker {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Subscribed {
                        room_id: Some(*room_id),
                        channel_id: None,
                    })
                }
            }
            AuthCheck::RoomPerm(room_id, perm) => {
                let perms = self.for_room3(uid, *room_id).await?;
                if !perms.visible || !perms.has(*perm) {
                    Ok(AuthCheckResult::Drop)
                } else if perms.metadata.member_state != MemberState::Lurker {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Subscribed {
                        room_id: Some(*room_id),
                        channel_id: None,
                    })
                }
            }
            AuthCheck::Channel(channel_id) => {
                let chan = srv.channels.get(*channel_id, None).await?;
                let perms = self.for_channel3(uid, *channel_id).await?;
                if !perms.visible {
                    Ok(AuthCheckResult::Drop)
                } else if perms.metadata.member_state != MemberState::Lurker {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Subscribed {
                        room_id: chan.room_id,
                        channel_id: Some(*channel_id),
                    })
                }
            }
            AuthCheck::ChannelPerm(channel_id, perm) => {
                let chan = srv.channels.get(*channel_id, None).await?;
                let perms = self.for_channel3(uid, *channel_id).await?;
                if !perms.visible || !perms.has(*perm) {
                    Ok(AuthCheckResult::Drop)
                } else if perms.metadata.member_state != MemberState::Lurker {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Subscribed {
                        room_id: chan.room_id,
                        channel_id: Some(*channel_id),
                    })
                }
            }
            AuthCheck::Document(document_id) => {
                let Some(user_id) = uid else {
                    return Ok(AuthCheckResult::Drop);
                };
                match srv
                    .documents
                    .authorize_document(user_id, *document_id, false)
                    .await
                {
                    Ok(_) => Ok(AuthCheckResult::Forward),
                    Err(_) => Ok(AuthCheckResult::Drop),
                }
            }
            AuthCheck::User(target_user_id) => {
                if let Some(user_id) = session.user_id() {
                    if user_id == *target_user_id {
                        Ok(AuthCheckResult::Forward)
                    } else {
                        Ok(AuthCheckResult::Drop)
                    }
                } else {
                    Ok(AuthCheckResult::Drop)
                }
            }
            AuthCheck::UserVisible(target_user_id) => {
                if let Some(user_id) = session.user_id() {
                    if user_id == *target_user_id {
                        Ok(AuthCheckResult::Forward)
                    } else if self.is_mutual(user_id, *target_user_id).await? {
                        Ok(AuthCheckResult::Forward)
                    } else {
                        Ok(AuthCheckResult::Drop)
                    }
                } else {
                    Ok(AuthCheckResult::Drop)
                }
            }
            AuthCheck::Session(session_id) => {
                if session.id == *session_id {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Drop)
                }
            }
            AuthCheck::Connection(target_conn_id) => {
                if connection_id == *target_conn_id {
                    Ok(AuthCheckResult::Forward)
                } else {
                    Ok(AuthCheckResult::Drop)
                }
            }
            AuthCheck::Any(checks) => {
                let mut needs_sub = None;
                for check in checks {
                    let result = Box::pin(self.auth_check(check, session, connection_id)).await?;
                    match result {
                        AuthCheckResult::Forward => {
                            return Ok(AuthCheckResult::Forward);
                        }
                        AuthCheckResult::Subscribed {
                            room_id,
                            channel_id,
                        } => {
                            // TODO: handle this somehow?
                            if needs_sub.is_some() {
                                panic!("auth check doesn't support multiple needs_subs");
                            }

                            needs_sub = Some((room_id, channel_id));
                        }
                        AuthCheckResult::Drop => {}
                    }
                }
                if let Some((r, c)) = needs_sub {
                    Ok(AuthCheckResult::Subscribed {
                        room_id: r,
                        channel_id: c,
                    })
                } else {
                    Ok(AuthCheckResult::Drop)
                }
            }
        }
    }

    /// enforce a set of requirements
    // TODO: return permissions
    pub async fn enforce<A: Auth5>(&self, requirements: Requirements, auth: A) -> Result<()> {
        let identity = auth.identity();
        let flags = requirements.get_flags();

        if !flags.allow_suspended() {
            if let Some(u) = identity.user() {
                u.ensure_unsuspended()?;
            }
        }

        // mfa and sudo checks
        if flags.require_mfa() || flags.require_sudo() {
            let srv = self.globals.services();
            let user_id = identity.user_id();

            // PERF: only match on RequirementsContext once
            let room_id = match requirements.get_context() {
                RequirementsContext::Server => SERVER_ROOM_ID,
                RequirementsContext::Room(rid) => rid,
                RequirementsContext::Channel(cid) => srv
                    .channels
                    .get(cid, user_id)
                    .await?
                    .room_id
                    .unwrap_or(SERVER_ROOM_ID),
            };

            let room_handle = srv.rooms.load(room_id);
            let security = &room_handle.ready(false).await?.room.security;

            if security.require_mfa || flags.require_mfa() {
                if let Some(uid) = user_id {
                    let mut data = self.globals.begin_read().await?;
                    let totp = data.auth_totp_get(uid).await?;
                    if !totp.map(|(_, enabled)| enabled).unwrap_or(false) {
                        return Err(ApiError::from_code(ErrorCode::MfaRequired).into());
                    }
                } else {
                    return Err(ApiError::from_code(ErrorCode::MfaRequired).into());
                }
            }

            if security.require_sudo || flags.require_sudo() {
                auth.ensure_sudo()?;
            }
        }

        if let Some(s) = identity.scopes() {
            let s = ScopeBits::from(s);
            s.ensure_all(requirements.get_scopes())?;
        }

        let user_id = identity.user_id();
        let perms = match requirements.get_context() {
            RequirementsContext::Server => self.for_room3(user_id, SERVER_ROOM_ID).await?,
            RequirementsContext::Room(room_id) => self.for_room3(user_id, room_id).await?,
            RequirementsContext::Channel(channel_id) => {
                self.for_channel3(user_id, channel_id).await?
            }
        };

        let mut perms = if flags.always_visible() {
            perms.assume_visible()
        } else {
            perms.ensure_view()?
        };

        perms.needs_all(&requirements.get_permissions().to_vec());

        if flags.slowmode_thread() {
            perms.needs_slowmode_thread_bypass();
        }

        if flags.slowmode_message() {
            perms.needs_slowmode_message_bypass();
        }

        if !flags.allow_locked() {
            perms.needs_unlocked();
        }

        perms.check()?;

        Ok(())
    }
}
