use std::collections::{HashMap, HashSet};
use std::time::Duration;

use common::v1::types::document::{ChannelDocument, DocumentKind};
use common::v1::types::presence::Status;
use common::v1::types::repo::{RepoKind, RepoOwner};
use common::v1::types::util::{Diff, Time};
use common::v1::types::{
    BookmarkId, Channel, ChannelCreate, ChannelId, ChannelPatch, ChannelType,
    DEFAULT_AUTO_ARCHIVE_DURATION, DocumentId, FileId, MAX_PINNED_THREADS, Message,
    MessageChannelIcon, MessageChannelMoved, MessageChannelRename, MessageChannelTagged, MessageId,
    MessageSync, MessageThreadCreated, MessageType, Permission, PermissionOverwrite, RepoId,
    RoomFeature, RoomId, ThreadMemberCreate, UserId,
};
use common::v2::types::MessageVerId;
use kerosene_core::error::{ApiError, ErrorCode};
use kerosene_core::types::auth::{Auth5, Auth5Ext};
use kerosene_search::visibility::ChannelVisibility;
use moka::future::Cache;
use moka::ops::compute::Op as CacheOp;
use time::OffsetDateTime;
use tracing::{debug, info, warn};
use validator::Validate;

use crate::globals::messaging::Broadcast;
use crate::prelude::*;
use crate::services::automod::AutomodContext;
use crate::services::read_states::ReadStateKey;
use crate::types::{
    DbChannelCreate, DbChannelPrivate, DbChannelType, DbMessageCreate, DbRepoCreate, DbRepoFile,
    DbRepoFileContent, MediaLinkType,
};

mod actor;
mod create2;
mod permission_overwrite;
mod util;

// TODO: split caches more
// have a cache for public data, per-user data, member counts, etc
// then only invalidate (or directly update) that one part of the cache at a time
// NOTE: should cache_private be Cache<ChannelId, Cache<UserId, ()>> or Cache<UserId, Cache<ChannelId, ()>>?
// PERF: return arcs instead of cloning channels in get(), etc
/// metadata used for tracking channel read state
#[derive(Debug, Default, Clone, Copy)]
pub struct ChannelReadMetadata {
    pub(crate) last_message_id: Option<MessageId>,
    // TODO: deprecate and remove
    pub(crate) last_version_id: Option<MessageVerId>,
    pub(crate) pins_updated_at: Option<Time>,
}

pub struct ServiceChannels {
    globals: Globals,
    cache: Cache<ChannelId, Arc<Channel>>,
    cache_private: Cache<(ChannelId, UserId), DbChannelPrivate>,
    cache_recipients: Cache<ChannelId, Vec<UserId>>,
    read_metadata: Cache<ChannelId, Arc<ChannelReadMetadata>>,
    // PERF: remove expired typing entries
    typing: Cache<(ChannelId, UserId), OffsetDateTime>,
    idempotency_keys: Cache<String, Arc<Channel>>,
}

impl ServiceChannels {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            cache: Cache::builder()
                .max_capacity(100_000)
                .support_invalidation_closures()
                .build(),
            cache_private: Cache::builder()
                .max_capacity(100_000)
                .support_invalidation_closures()
                .build(),
            cache_recipients: Cache::builder()
                .max_capacity(10_000)
                .support_invalidation_closures()
                .build(),
            read_metadata: Cache::builder().max_capacity(100_000).build(),
            typing: Cache::builder()
                .max_capacity(100_000)
                .time_to_live(Duration::from_secs(10))
                .build(),
            idempotency_keys: Cache::builder()
                .time_to_live(Duration::from_secs(300))
                .build(),
        }
    }

    /// add private user data to each channel
    pub async fn populate_private(&self, channels: &mut [Channel], user_id: UserId) -> Result<()> {
        if channels.is_empty() {
            return Ok(());
        }

        let mut data = self.globals.begin_read().await?;

        let channel_ids: Vec<_> = channels.iter().map(|c| c.id).collect();

        // TODO: update caches
        let preferences_map = data
            .preferences_channel_get_many(user_id, &channel_ids)
            .await?;

        // NOTE: maybe each thread should store its full thread member list
        let thread_members: HashMap<_, _> = data
            .thread_member_get_many_for_user(user_id, &channel_ids)
            .await?
            .into_iter()
            .map(|a| (a.thread_id, a))
            .collect();

        let channel_private: HashMap<_, _> = data
            .channel_get_private_many(user_id, &channel_ids)
            .await?
            .into_iter()
            .map(|a| (a.id, a))
            .collect();

        let pins_read_at = data.unread_pins_read_at_many(user_id, &channel_ids).await?;

        // populate each channel with private data
        for channel in channels {
            if let Some(p) = channel_private.get(&channel.id) {
                channel.is_unread = Some(p.is_unread);
                channel.last_read_id = p.last_read_id.map(Into::into);
                channel.mention_count = Some(p.mention_count as u64);
                channel.slowmode_thread_expire_at = p.slowmode_thread_expire_at.map(Into::into);
                if matches!(channel.ty, ChannelType::Dm | ChannelType::Gdm) {
                    channel.hidden = Some(p.hidden);
                }
            }

            channel.pins_read_at = pins_read_at.get(&channel.id).copied().flatten();

            // prefer the read state cache, which may contain unflushed updates
            if let Some(state) = self
                .globals
                .services()
                .read_states
                .cached(ReadStateKey::channel(user_id, channel.id))
                .await
            {
                state.apply(channel);
            }

            if let Some(config) = preferences_map.get(&channel.id) {
                channel.preferences = Some(config.clone());
            }

            if let Some(a) = thread_members.get(&channel.id) {
                channel.thread_member = Some(Box::new(a.clone()));
            }
        }

        Ok(())
    }

    pub async fn populate_recipients(&self, channels: &mut [Channel]) -> Result<()> {
        let dm_channels: Vec<_> = channels
            .iter_mut()
            .filter(|c| c.ty == ChannelType::Dm || c.ty == ChannelType::Gdm)
            .collect();

        if dm_channels.is_empty() {
            return Ok(());
        }

        for channel in dm_channels {
            let srv = self.globals.services();
            let recipients = self
                .cache_recipients
                .try_get_with(channel.id, async {
                    let mut data = self.globals.begin_read().await?;
                    let members = data.thread_member_list_all(channel.id).await?;
                    let user_ids: Vec<_> = members.into_iter().map(|m| m.user_id).collect();
                    Result::Ok(user_ids)
                })
                .await
                .map_err(|err| err.fake_clone())?;
            channel.recipients = srv.users.get_many(&recipients).await?;
        }

        Ok(())
    }

    #[tracing::instrument(
        name = "channels.get",
        level = "debug",
        skip_all,
        fields(channel_id = %channel_id, user_id = ?user_id),
        err,
    )]
    pub async fn get(&self, channel_id: ChannelId, user_id: Option<UserId>) -> Result<Channel> {
        let mut thread = self
            .cache
            .try_get_with(channel_id, async move {
                let mut data = self.globals.begin_read().await?;
                let chan = data.channel_get(channel_id).await?;
                Result::Ok(Arc::new(chan))
            })
            .await
            .map_err(|err| err.fake_clone())?
            .as_ref()
            .clone();

        if let Some(user_id) = user_id {
            self.populate_private(std::slice::from_mut(&mut thread), user_id)
                .await?;
        }

        self.populate_recipients(std::slice::from_mut(&mut thread))
            .await?;

        let members = self
            .globals
            .begin_read()
            .await?
            .thread_member_list_all(channel_id)
            .await?;

        let mut online_count = 0;
        for member in members {
            if self.globals.services().presence.get(member.user_id).status != Status::Offline {
                online_count += 1;
            }
        }
        thread.online_count = online_count;

        Ok(thread)
    }

    #[tracing::instrument(
        name = "channels.get_many",
        level = "debug",
        skip_all,
        fields(channel_count = channel_ids.len(), user_id = ?user_id),
        err,
    )]
    pub async fn get_many(
        &self,
        channel_ids: &[ChannelId],
        user_id: Option<UserId>,
    ) -> Result<Vec<Channel>> {
        if channel_ids.is_empty() {
            return Ok(vec![]);
        }

        let mut out = Vec::with_capacity(channel_ids.len());
        let mut missing = Vec::new();

        for id in channel_ids {
            if let Some(chan) = self.cache.get(id).await {
                out.push((*chan).clone());
            } else {
                missing.push(*id);
            }
        }

        if !missing.is_empty() {
            let mut data = self.globals.begin_read().await?;
            let more_channels = data.channel_get_many(&missing).await?;
            for chan in more_channels {
                self.cache.insert(chan.id, Arc::new(chan.clone())).await;
                out.push(chan);
            }
        }

        let mut channels = out;

        if let Some(user_id) = user_id {
            self.populate_private(&mut channels, user_id).await?;
        }

        self.populate_recipients(&mut channels).await?;

        self.populate_online(&mut channels, channel_ids).await?;
        Ok(channels)
    }

    async fn populate_online(
        &self,
        channels: &mut [Channel],
        channel_ids: &[ChannelId],
    ) -> Result<()> {
        if channels.is_empty() {
            return Ok(());
        }
        let mut counts = HashMap::new();
        let members = self
            .globals
            .begin_read()
            .await?
            .thread_joined_users(channel_ids)
            .await?;
        let srv = self.globals.services();
        for (channel_id, member_id) in members {
            if srv.presence.get(member_id).status != Status::Offline {
                *counts.entry(channel_id).or_insert(0) += 1;
            }
        }
        for channel in channels {
            channel.online_count = counts.get(&channel.id).copied().unwrap_or_default();
        }

        Ok(())
    }

    pub async fn invalidate(&self, thread_id: ChannelId) {
        self.cache.invalidate(&thread_id).await;
        self.cache_recipients.invalidate(&thread_id).await;
        self.read_metadata.invalidate(&thread_id).await;
        self.cache_private
            .invalidate_entries_if(move |(t, _), _| *t == thread_id)
            .expect("failed to invalidate");
    }

    pub(super) async fn update_last_message_ids(
        &self,
        thread_id: ChannelId,
        message_id: MessageId,
        version_id: MessageVerId,
    ) {
        self.cache
            .entry(thread_id)
            .and_compute_with(|entry| async {
                match entry {
                    Some(e) => {
                        let mut chan = (*e.into_value()).clone();
                        chan.last_message_id = Some(message_id);
                        chan.last_version_id = Some(version_id);
                        CacheOp::Put(Arc::new(chan))
                    }
                    None => CacheOp::Nop,
                }
            })
            .await
            .unwrap();
    }

    // TODO: fn update_last_pin_timestamp

    /// get the metadata used for tracking a channel's read state
    pub async fn read_metadata(&self, channel_id: ChannelId) -> Result<ChannelReadMetadata> {
        if let Some(metadata) = self.read_metadata.get(&channel_id).await {
            return Ok(*metadata);
        }

        let channel = self
            .globals
            .begin_read()
            .await?
            .channel_get(channel_id)
            .await?;
        let metadata = ChannelReadMetadata {
            last_message_id: channel.last_message_id,
            last_version_id: channel.last_version_id,
            pins_updated_at: channel.last_pin_timestamp,
        };
        self.read_metadata
            .insert(channel_id, Arc::new(metadata))
            .await;

        Ok(metadata)
    }

    /// update cached channel read metadata
    pub async fn update_read_metadata(
        &self,
        channel_id: ChannelId,
        update: impl FnOnce(&mut ChannelReadMetadata),
    ) {
        let Some(metadata) = self.read_metadata.get(&channel_id).await else {
            return;
        };

        let mut metadata = *metadata;
        update(&mut metadata);
        self.read_metadata
            .insert(channel_id, Arc::new(metadata))
            .await;
    }

    pub async fn invalidate_user(&self, thread_id: ChannelId, user_id: UserId) {
        self.cache_private.invalidate(&(thread_id, user_id)).await
    }

    pub fn purge_cache(&self) {
        self.cache.invalidate_all();
        self.cache_private.invalidate_all();
        self.cache_recipients.invalidate_all();
        self.read_metadata.invalidate_all();
    }

    // FIXME: does this need to be pinboxed?
    #[tracing::instrument(
        name = "channels.create",
        skip_all,
        fields(
            room_id = ?room_id,
            channel_type = ?json.ty,
            nonce = ?nonce,
        ),
        err,
    )]
    pub async fn create<A: Auth5>(
        &self,
        auth: &mut A,
        room_id: Option<RoomId>,
        json: ChannelCreate,
        nonce: Option<String>,
    ) -> Result<Channel> {
        if let Some(n) = &nonce {
            self.idempotency_keys
                .try_get_with(
                    n.clone(),
                    Box::pin(async move {
                        let res = self
                            .create_inner(auth, room_id, json, nonce.clone())
                            .await?;
                        Result::Ok(Arc::new(res))
                    }),
                )
                .await
                .map_err(|err| err.fake_clone())
                .map(|arc| (*arc).clone())
        } else {
            Box::pin(self.create_inner(auth, room_id, json, nonce)).await
        }
    }

    // WARNING: this fn is too big and needs to be pinboxed to prevent a stack overflow
    async fn create_inner<A: Auth5>(
        &self,
        auth: &mut A,
        room_id: Option<RoomId>,
        mut json: ChannelCreate,
        nonce: Option<String>,
    ) -> Result<Channel> {
        json.validate()?;
        // TODO(al2): use this when creating a channel
        let _channel_id = ChannelId::new();

        // every channel needs a name, except dms and threads/document branches
        // with an auto name
        if json.ty != ChannelType::Dm
            && json.name.is_none()
            && !(json.ty.can_be_nameless() && json.auto_name.is_some())
        {
            return Err(ApiError::from_code(ErrorCode::FieldMissingName).into());
        }

        let srv = self.globals.services();
        let mut data = self.globals.begin().await?;
        let user = auth.ensure_user()?;
        let user_id = user.id;

        let parent = if let Some(parent_id) = json.parent_id {
            Some(srv.channels.get(parent_id, Some(user.id)).await?)
        } else {
            None
        };

        if json.ty.is_thread() {
            if let Some(parent) = &parent {
                if json.auto_archive_duration.is_none() {
                    json.auto_archive_duration = parent.default_auto_archive_duration;
                }
            }
        }

        if json.ty.has_threads() && json.default_auto_archive_duration.is_none() {
            json.default_auto_archive_duration = Some(Some(DEFAULT_AUTO_ARCHIVE_DURATION));
        }

        let perms = if let Some(parent_id) = json.parent_id {
            srv.perms.for_channel(user.id, parent_id).await?
        } else if let Some(room_id) = room_id {
            srv.perms.for_room(user.id, room_id).await?
        } else {
            // TODO: error code for this
            return Err(Error::BadStatic(
                "Channel must have a parent or be in a room",
            ));
        };
        perms.ensure(Permission::ChannelView)?;

        let parent_ty = parent.as_ref().map(|c| c.ty);
        if !json.ty.can_be_in(parent_ty) {
            return Err(ApiError::from_code(ErrorCode::InvalidParentChannelType).into());
        }

        match json.ty {
            ChannelType::Text
            | ChannelType::Announcement
            | ChannelType::Forum
            | ChannelType::Forum2
            | ChannelType::Voice
            | ChannelType::Broadcast
            | ChannelType::Category
            | ChannelType::Calendar
            | ChannelType::Ticket
            | ChannelType::Info
            | ChannelType::Wiki
            | ChannelType::Scripts => {
                perms.ensure(Permission::ChannelManage)?;
            }
            ChannelType::ThreadPublic => {
                match parent_ty {
                    Some(ChannelType::Forum) => {
                        if !perms.has(Permission::ThreadCreatePublic) {
                            // TODO: indicate that ThreadCreatePublic is also an acceptable permission?
                            perms.ensure(Permission::MessageCreate)?;
                        }
                    }
                    _ => perms.ensure(Permission::ThreadCreatePublic)?,
                }
            }
            ChannelType::ThreadForum2 => {
                match parent_ty {
                    Some(ChannelType::Forum2) => {
                        if !perms.has(Permission::ThreadCreatePublic) {
                            // TODO: indicate that ThreadCreatePublic is also an acceptable permission?
                            perms.ensure(Permission::MessageCreate)?;
                        }
                    }
                    _ => perms.ensure(Permission::ThreadCreatePublic)?,
                }
            }
            ChannelType::ThreadPrivate => {
                match parent_ty {
                    Some(ChannelType::Ticket) => {
                        if !perms.has(Permission::ThreadCreatePrivate) {
                            // TODO: indicate that ThreadCreatePrivate is also an acceptable permission?
                            perms.ensure(Permission::MessageCreate)?;
                        }
                    }
                    _ => perms.ensure(Permission::ThreadCreatePrivate)?,
                }
            }
            ChannelType::Dm | ChannelType::Gdm => {
                return Err(ApiError::from_code(ErrorCode::DmGdmOnlyOutsideRoom).into());
            }
            ChannelType::Document => {
                if parent_ty == Some(ChannelType::Wiki) {
                    perms.ensure(Permission::DocumentCreate)?;
                } else {
                    // TODO: enforce that documents can only be created in rooms (top level), categories, or wikis
                    perms.ensure(Permission::ChannelManage)?;
                }
            }
            ChannelType::DocumentComment => {
                perms.ensure(Permission::DocumentComment)?;
            }
            ChannelType::DocumentBranch => {
                // TODO: error code for this
                return Err(Error::BadStatic(
                    "can't manually create a document branch thread",
                ));
            }
        };

        // TODO: require feature for calendar channels
        let required_feature = match json.ty {
            ChannelType::Scripts => Some(RoomFeature::Scripts),
            ChannelType::Wiki => Some(RoomFeature::Documents),
            ChannelType::Document => Some(RoomFeature::Documents),
            ChannelType::DocumentComment => Some(RoomFeature::Documents),
            _ => None,
        };

        if let Some(f) = required_feature {
            let room_id = room_id.ok_or(Error::BadStatic("Channel type must be in a room"))?;
            let room = srv.rooms.load_snapshot(room_id, false).await?;
            room.ensure_feature(&f)?;
        }

        if json.ty.is_thread() && !perms.can_bypass_slowmode() {
            if let Some(parent) = &parent {
                if let Some(thread_slowmode_expire_at) = data
                    .channel_get_thread_slowmode_expire_at(parent.id, user.id)
                    .await?
                {
                    if thread_slowmode_expire_at > Time::now_utc() {
                        // TODO: include thread_slowmode_expire_at in error (as ratelimit?)
                        return Err(ApiError::from_code(ErrorCode::SlowmodeThread).into());
                    }
                }

                if let Some(slowmode_delay) = parent.slowmode_thread {
                    let next_thread_time = Time::now_utc() + Duration::from_secs(slowmode_delay);
                    data.channel_set_thread_slowmode_expire_at(
                        parent.id,
                        user.id,
                        next_thread_time,
                    )
                    .await?;
                }
            }
        }

        if json
            .bitrate
            .is_some_and(|b| b > self.globals.config().limits.room.max_bitrate as u64)
        {
            return Err(ApiError::from_code(ErrorCode::BitrateTooHigh).into());
        }

        // TODO: move some of this validation to common
        if json.bitrate.is_some() {
            json.ty.ensure_has_voice()?;
        }
        if json.user_limit.is_some() {
            json.ty.ensure_has_voice()?;
        }
        if json.icon.is_some() {
            json.ty.ensure_has_icon()?;
        }
        if json.url.is_some() {
            json.ty.ensure_has_url()?;
        }

        if json.default_auto_archive_duration.is_some() {
            json.ty.ensure_has_threads()?;
        }

        if json.auto_archive_duration.is_some() {
            json.ty.ensure_is_thread()?;
        }

        if json.ty == ChannelType::ThreadForum2 && json.starter_message.is_none() {
            // TODO: error code for this
            return Err(Error::BadStatic(
                "starter_message is required for Forum2 threads",
            ));
        }

        if json.starter_message.is_some() {
            json.ty.ensure_is_thread()?;
        }

        if let Some(icon) = json.icon {
            let media = data.media_select(icon).await?;
            if !media.metadata.is_image() {
                return Err(ApiError::from_code(ErrorCode::MediaNotAnImage).into());
            }
        }

        if let Some(tags) = &json.tags {
            if !json.ty.is_taggable() {
                return Err(ApiError::from_code(ErrorCode::ChannelDoesNotSupportTags).into());
            }

            // TODO: error code for this
            let parent_id = json.parent_id.ok_or(Error::BadStatic(
                "threads must have a parent channel to have tags",
            ))?;

            let available_tags = data.tag_get_many(parent_id, tags).await?;
            if available_tags.len() != tags.len() {
                // TODO: error code for this
                return Err(Error::BadStatic("invalid tag(s) for this forum"));
            }

            let available_tags_map: HashMap<_, _> =
                available_tags.iter().map(|t| (t.id, t)).collect();

            // check permissions for each tag
            for tag_id in tags {
                let Some(tag) = available_tags_map.get(tag_id) else {
                    // TODO: return tag id in error
                    return Err(ApiError::from_code(ErrorCode::UnknownTag).into());
                };

                // TODO(?): allow users with ChannelEdit and ChannelManage
                if tag.restricted {
                    if !perms.has(Permission::ThreadEdit) && !perms.has(Permission::ThreadManage) {
                        return Err(ApiError {
                            // NOTE: only ONE of these permissions are required. maybe i should add some way to indicate that?
                            required_permissions: vec![
                                Permission::ThreadEdit,
                                Permission::ThreadManage,
                            ],
                            ..ApiError::with_message(
                                ErrorCode::MissingPermissions,
                                "you don't have permission to apply restricted tags".to_string(),
                            )
                        }
                        .into());
                    }
                }
            }
        }

        if let Some(room_id) = room_id {
            let automod = srv.automod.load(room_id).await?;
            let ctx = AutomodContext {
                room_id,
                user_id,
                channel_id: json.parent_id,
                message_id: None,
            };
            let scan = automod.scan(&json, &ctx).await;
            if scan.is_triggered() {
                srv.automod.enforce(&scan, &ctx).await?;
                scan.ensure_unblocked()?;
                // NOTE: currently i treat the remove action the same as as block
                // TODO: remove should behave the same for channels as messages: not deleted, but requires approval from a moderator to appear
                if scan.should_remove() {
                    return Err(
                        ApiError::with_message(ErrorCode::Automod, "(removed)".to_owned()).into(),
                    );
                }
            }

            // scan the starter message before creating the thread so a blocked starter message
            // doesn't leave an orphaned thread behind. other actions are enforced on message creation.
            if let Some(starter_message) = &json.starter_message {
                let scan = automod.scan(starter_message, &ctx).await;
                if scan.is_triggered() && scan.should_block() {
                    srv.automod.enforce(&scan, &ctx).await?;
                    scan.ensure_unblocked()?;
                }
            }
        }

        let channel_id = ChannelId::new();
        let archived = data
            .channel_create_with_id(
                channel_id,
                DbChannelCreate {
                    room_id: room_id.map(|id| id.into_inner()),
                    creator_id: user.id,
                    name: json.name.clone(),
                    description: json.description.clone(),
                    auto_name: json.auto_name,
                    auto_description: json.auto_description,
                    ty: match json.ty {
                        ChannelType::Dm | ChannelType::Gdm => {
                            // this should be unreachable due to the check above
                            unreachable!("dm/gdm thread creation in room");
                        }
                        ty => ty.into(),
                    },
                    nsfw: json.nsfw,
                    bitrate: json.bitrate.map(|b| b as i32),
                    user_limit: json.user_limit.map(|u| u as i32),
                    parent_id: json.parent_id.map(|i| *i),
                    owner_id: None,
                    icon: json.icon.map(|i| *i),
                    invitable: json.invitable,
                    auto_archive_duration: json.auto_archive_duration.map(|d| d as i64),
                    default_auto_archive_duration: json
                        .default_auto_archive_duration
                        .flatten()
                        .map(|d| d as i64),
                    slowmode_thread: json.slowmode_thread.map(|d| d as i64),
                    slowmode_message: json.slowmode_message.map(|d| d as i64),
                    default_slowmode_message: json.default_slowmode_message.map(|d| d as i64),
                    tags: json.tags,
                    url: json.url,
                    locked: false,
                },
            )
            .await?;

        if let Some(room_id) = room_id {
            data.room_template_mark_dirty(room_id).await?;
        }

        if let Some(icon) = json.icon {
            data.media_link_create_exclusive(icon, *channel_id, MediaLinkType::ChannelIcon)
                .await?;
        }

        for overwrite in json.permission_overwrites {
            data.permission_overwrite_upsert(
                channel_id,
                *overwrite.id,
                overwrite.ty,
                overwrite.allow,
                overwrite.deny,
            )
            .await?;
        }

        if json.ty == ChannelType::Document {
            let repo_id = RepoId::new();
            let default_bookmark_id = BookmarkId::new();
            let default_document_id = DocumentId::new();
            let root_file_id = FileId::new();

            let (repo, _bookmark, _initial_change) = data
                .repo_create(DbRepoCreate {
                    id: repo_id,
                    kind: RepoKind::Prose,
                    owner: RepoOwner::Channel { channel_id },
                    creator_id: user.id,
                    default_bookmark_id,
                    default_bookmark_name: Some("main".to_string()),
                })
                .await?;

            data.document_create(
                default_document_id,
                DocumentKind::Prose,
                repo.id,
                default_bookmark_id,
                Some(crate::services::documents::util::empty_doc_snapshot(
                    DocumentKind::Prose,
                )),
            )
            .await?;

            data.file_create(DbRepoFile {
                id: root_file_id,
                bookmark_id: default_bookmark_id,
                parent_id: None,
                name: "doc".to_string(),
                content: DbRepoFileContent::Document {
                    document_id: default_document_id,
                },
            })
            .await?;

            data.channel_document_insert(
                channel_id,
                &ChannelDocument {
                    repo_id: repo.id,
                    default_bookmark_id,
                    default_document_id,
                    draft: false,
                    archived: None,
                    template: false,
                    slug: None,
                    published: None,
                },
            )
            .await?;
        }

        data.thread_member_put(channel_id, user.id, ThreadMemberCreate {})
            .await?;
        data.commit().await?;
        if let Some(id) = archived {
            self.notify_auto_archive(id).await;
        }

        let thread_member = self
            .globals
            .begin_read()
            .await?
            .thread_member_get(channel_id, user.id)
            .await?;
        let channel = srv.channels.get(channel_id, Some(user.id)).await?;

        // TODO: immediately create an audit log entry, add changes later
        // even if the request fails part of the way through, i should still save audit logs
        if let Some(room_id) = room_id {
            let ty = util::calculate_audit_log_entry_from_create(&channel);
            auth.set_room_id(room_id);
            auth.al_push(ty);
        }

        let broadcast = Broadcast::sync(MessageSync::ChannelCreate {
            channel: Box::new(channel.clone()),
        })
        .with_option_nonce(nonce);

        if let Some(room_id) = room_id {
            self.globals
                .messaging()
                .broadcast_room(room_id, broadcast)
                .await?;
        } else if let Some(parent_id) = json.parent_id {
            self.globals
                .messaging()
                .broadcast_channel(parent_id, broadcast)
                .await?;
        }

        if json.ty.is_thread() {
            // send a ThreadInitial message to the thread (starter_message)
            if let Some(starter_message) = json.starter_message {
                srv.messages
                    .create3(channel_id, user_id)
                    .id((*channel_id).into())
                    .create_thread_initial(starter_message)
                    .await?;
            }

            // send a ThreadCreated message to the parent channel
            if let Some(parent) = &parent {
                if parent.ty.has_text() {
                    let mut data = self.globals.begin().await?;
                    let system_message_id = data
                        .message_create(DbMessageCreate {
                            id: None,
                            channel_id: parent.id,
                            attachments: vec![],
                            author_id: user_id,
                            embeds: vec![],
                            components: vec![],
                            message_type: MessageType::ThreadCreated(MessageThreadCreated {
                                source_message_id: None,
                                thread_id: Some(channel.id),
                            })
                            .into(),
                            created_at: None,
                            removed_at: None,
                            flume: None,
                            mentions: Default::default(),
                            interaction: None,
                            ephemeral: false,
                        })
                        .await?;
                    data.commit().await?;

                    let system_message = srv
                        .messages
                        .get(parent.id, system_message_id, Some(user_id))
                        .await?;

                    self.globals
                        .messaging()
                        .broadcast_channel(
                            parent.id,
                            MessageSync::MessageCreate {
                                message: system_message,
                            },
                        )
                        .await?;
                }
            }
        }

        self.globals
            .messaging()
            .broadcast_channel(
                channel.id,
                MessageSync::ThreadMemberUpsert {
                    room_id: channel.room_id,
                    thread_id: channel.id,
                    added: vec![thread_member],
                    removed: vec![],
                },
            )
            .await?;

        Ok(channel)
    }

    #[tracing::instrument(
        name = "channels.thread.create",
        skip_all,
        fields(
            parent_channel_id = %parent_channel_id,
            source_message_id = %source_message_id,
            channel_type = ?json.ty,
        ),
        err,
    )]
    pub async fn create_thread_from_message<A: Auth5>(
        &self,
        auth: &mut A,
        parent_channel_id: ChannelId,
        source_message_id: MessageId,
        mut json: ChannelCreate,
    ) -> Result<Channel> {
        let srv = self.globals.services();
        let mut data = self.globals.begin().await?;
        let user = auth.ensure_user()?;

        let perms = srv.perms.for_channel(user.id, parent_channel_id).await?;
        perms.ensure(Permission::ChannelView)?;
        perms.ensure(Permission::ThreadCreatePublic)?;

        let parent_channel = srv.channels.get(parent_channel_id, Some(user.id)).await?;
        if !parent_channel.ty.has_public_threads() && !parent_channel.ty.has_forum2_threads() {
            // TODO: error code for this
            return Err(Error::BadStatic(
                "Cannot create a thread in this channel type",
            ));
        }

        let source_message = srv
            .messages
            .get(parent_channel_id, source_message_id, Some(user.id))
            .await?;
        if !source_message.latest_version.message_type.is_threadable() {
            // TODO: error code for this
            return Err(Error::BadStatic(
                "Cannot create a thread from this message type",
            ));
        }

        // NOTE: i use source_message_id to be able to easily tell if a thread
        // ready exists or not. however, it might be a good idea to use a
        // different id from the message?
        let thread_id: ChannelId = (*source_message_id).into();
        if data.channel_get(thread_id).await.is_ok() {
            return Err(Error::Conflict);
        }

        let room_id = parent_channel.room_id;

        if json.auto_archive_duration.is_none() {
            json.auto_archive_duration = parent_channel.default_auto_archive_duration;
        }

        json.parent_id = Some(parent_channel_id);
        json.validate()?;

        if json.name.is_none() && json.auto_name.is_none() {
            return Err(ApiError::from_code(ErrorCode::FieldMissingName).into());
        }

        let create = DbChannelCreate {
            room_id: room_id.map(|id| id.into_inner()),
            creator_id: user.id,
            name: json.name.clone(),
            description: json.description.clone(),
            auto_name: json.auto_name,
            auto_description: json.auto_description,
            url: json.url.clone(),
            ty: if parent_channel.ty.has_forum2_threads() {
                DbChannelType::ThreadForum2
            } else {
                DbChannelType::ThreadPublic
            },
            nsfw: json.nsfw,
            bitrate: json.bitrate.map(|b| b as i32),
            user_limit: json.user_limit.map(|u| u as i32),
            parent_id: json.parent_id.map(|i| *i),
            owner_id: None,
            icon: None,
            invitable: json.invitable,
            auto_archive_duration: json.auto_archive_duration.map(|i| i as i64),
            default_auto_archive_duration: json
                .default_auto_archive_duration
                .flatten()
                .map(|i| i as i64),
            slowmode_thread: json.slowmode_thread.map(|d| d as i64),
            slowmode_message: json.slowmode_message.map(|d| d as i64),
            default_slowmode_message: json.default_slowmode_message.map(|d| d as i64),
            locked: false,
            tags: json.tags,
        };

        let archived = data.channel_create_with_id(thread_id, create).await?;

        data.thread_member_put(thread_id, user.id, ThreadMemberCreate::default())
            .await?;
        data.commit().await?;
        if let Some(id) = archived {
            self.notify_auto_archive(id).await;
        }

        let channel = srv.channels.get(thread_id, Some(user.id)).await?;

        self.globals
            .messaging()
            .broadcast_channel(
                parent_channel_id,
                MessageSync::ChannelCreate {
                    channel: Box::new(channel.clone()),
                },
            )
            .await?;

        let four_hours_ago = time::OffsetDateTime::now_utc() - time::Duration::hours(4);
        if source_message.created_at.into_inner() < four_hours_ago {
            // TODO: move this to messages service
            let mut data = self.globals.begin().await?;
            let system_message_id = data
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: parent_channel_id,
                    attachments: vec![],
                    author_id: user.id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::ThreadCreated(MessageThreadCreated {
                        source_message_id: Some(source_message_id),
                        thread_id: Some(channel.id),
                    })
                    .into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            data.commit().await?;

            let system_message = srv
                .messages
                .get(parent_channel_id, system_message_id, Some(user.id))
                .await?;
            self.globals
                .messaging()
                .broadcast_channel(
                    parent_channel_id,
                    MessageSync::MessageCreate {
                        message: system_message,
                    },
                )
                .await?;
        }

        if let Some(room_id) = room_id {
            let ty = util::calculate_audit_log_entry_from_create(&channel);
            auth.set_room_id(room_id);
            auth.al_push(ty);
        }

        Ok(channel)
    }

    #[tracing::instrument(
        name = "channels.update",
        skip_all,
        fields(thread_id = %thread_id),
        err,
    )]
    pub async fn update<A: Auth5>(
        &self,
        auth: &mut A,
        thread_id: ChannelId,
        patch: ChannelPatch,
    ) -> Result<Channel> {
        let user = auth.ensure_user()?;
        let user_id = user.id;
        // check update perms
        let perms = self
            .globals
            .services()
            .perms
            .for_channel(user.id, thread_id)
            .await?;
        perms.ensure(Permission::ChannelView)?;
        let mut data = self.globals.begin().await?;
        let srv = self.globals.services();
        let chan_old = srv.channels.get(thread_id, None).await?;
        if chan_old.is_archived() {
            let can_unarchive = patch.archived == Some(false);
            let mut other_changes = patch.clone();
            other_changes.archived = None;
            let has_other_changes = other_changes.changes(&chan_old);

            if !can_unarchive || has_other_changes {
                return Err(ApiError::from_code(ErrorCode::ThreadArchived).into());
            }
        }
        if chan_old.is_removed() {
            return Err(ApiError::from_code(ErrorCode::ThreadRemoved).into());
        }

        perms.ensure_unlocked()?;

        // if the patch contains more than just archive/lock/pin changes, do a general permission check
        let mut other_changes = patch.clone();
        other_changes.archived = None;
        other_changes.locked = None;
        // pinned threads have their own permission check
        other_changes.pinned_thread_ids = None;
        if other_changes.changes(&chan_old) {
            if chan_old.is_thread() {
                if chan_old.creator_id != user.id {
                    perms.ensure(Permission::ThreadEdit)?;
                }
            } else {
                perms.ensure(Permission::ChannelEdit)?;
            }
        }

        if patch
            .auto_archive_duration
            .as_ref()
            .is_some_and(|val| val != &chan_old.auto_archive_duration)
            || patch
                .default_auto_archive_duration
                .as_ref()
                .is_some_and(|val| val != &chan_old.default_auto_archive_duration)
            || patch
                .slowmode_thread
                .as_ref()
                .is_some_and(|val| val != &chan_old.slowmode_thread)
            || patch
                .slowmode_message
                .as_ref()
                .is_some_and(|val| val != &chan_old.slowmode_message)
            || patch
                .default_slowmode_message
                .as_ref()
                .is_some_and(|val| val != &chan_old.default_slowmode_message)
        {
            if !perms.has(Permission::ThreadManage) && !perms.has(Permission::ChannelManage) {
                return Err(Error::MissingPermissions);
            }
        }

        // shortcut if it wont modify the thread
        if !patch.changes(&chan_old) {
            return Ok(chan_old);
        }

        let name_new = patch.name.clone().unwrap_or_else(|| chan_old.name.clone());
        let auto_name_new = patch
            .auto_name
            .clone()
            .unwrap_or_else(|| chan_old.auto_name.clone());
        let ty_new = patch.ty.unwrap_or(chan_old.ty);

        // every channel needs a name, except dms and threads/document branches
        // with an auto name
        if ty_new != ChannelType::Dm
            && name_new.is_none()
            && !(ty_new.can_be_nameless() && auto_name_new.is_some())
        {
            return Err(ApiError::from_code(ErrorCode::FieldMissingName).into());
        }

        if let Some(new_ty) = patch.ty {
            if !chan_old.ty.can_change_to(new_ty) {
                // TODO: error code for this
                return Err(Error::BadStatic("invalid channel type change"));
            }

            if chan_old.is_thread() && new_ty.is_thread() && chan_old.ty != new_ty {
                perms.ensure(Permission::ThreadManage)?;
            }
        }

        if patch.parent_id.is_some() || patch.ty.is_some() {
            let target_ty = ty_new;
            let target_parent_id = match patch.parent_id {
                Some(Some(id)) => Some(id),
                Some(None) => None,
                None => chan_old.parent_id,
            };

            let target_parent = if let Some(parent_id) = target_parent_id {
                Some(self.get(parent_id, None).await?)
            } else {
                None
            };

            if !target_ty.can_be_in(target_parent.map(|c| c.ty)) {
                return Err(ApiError::from_code(ErrorCode::InvalidParentChannelType).into());
            }
        }

        if let Some(new_parent_id_opt) = patch.parent_id {
            if new_parent_id_opt != chan_old.parent_id {
                if let Some(old_parent_id) = chan_old.parent_id {
                    let old_parent_perms = srv.perms.for_channel(user.id, old_parent_id).await?;
                    old_parent_perms.ensure(Permission::ThreadManage)?;
                }

                if let Some(new_parent_id) = new_parent_id_opt {
                    let new_parent_perms = srv.perms.for_channel(user.id, new_parent_id).await?;
                    new_parent_perms.ensure(Permission::ThreadManage)?;
                }
            }
        }

        if patch.bitrate.is_some_and(|b| {
            b.is_some_and(|b| (b as u32) > self.globals.config().limits.room.max_bitrate)
        }) {
            return Err(ApiError::from_code(ErrorCode::BitrateTooHigh).into());
        }
        if patch.bitrate.is_some() {
            chan_old.ensure_has_voice()?;
        }
        if patch.user_limit.is_some() {
            chan_old.ensure_has_voice()?;
        }
        if patch.url.is_some() {
            chan_old.ensure_has_url()?;
        }

        if patch.archived.is_some_and(|a| a != chan_old.is_archived()) {
            chan_old.ensure_is_thread()?;
            data.thread_member_get(thread_id, user.id).await?;
        }

        if patch.locked.as_ref().is_some_and(|a| a != &chan_old.locked) {
            if chan_old.is_thread() {
                perms.ensure(Permission::ThreadManage)?;
            } else {
                perms.ensure(Permission::ChannelManage)?;
            }
        }

        if let Some(Some(icon)) = patch.icon {
            chan_old.ensure_has_icon()?;
            let media = data.media_select(icon).await?;
            if !media.metadata.is_image() {
                return Err(ApiError::from_code(ErrorCode::MediaNotAnImage).into());
            }
        }

        if let Some(tags) = &patch.tags {
            if !chan_old.is_taggable() {
                return Err(ApiError::from_code(ErrorCode::ChannelDoesNotSupportTags).into());
            }

            // allow creator to edit tags, otherwise require ThreadEdit or ThreadManage
            if chan_old.creator_id != user.id {
                // TODO(?): allow users with ChannelEdit and ChannelManage
                if !perms.has(Permission::ThreadEdit) && !perms.has(Permission::ThreadManage) {
                    // TODO: return what permissions are missing
                    return Err(Error::MissingPermissions);
                }
            }

            // TODO: copy channel create errors instead of using BadStatic below

            // check if all tags are valid for this forum
            let forum_id = chan_old
                .parent_id
                .ok_or(Error::BadStatic("thread has no parent forum"))?;

            let available_tags = data.tag_get_many(forum_id, tags).await?;
            if available_tags.len() != tags.len() {
                return Err(Error::BadStatic("invalid tag(s) for this forum"));
            }

            let available_tag_ids: HashSet<_> = available_tags.iter().map(|t| t.id).collect();

            for tag_id in tags {
                if !available_tag_ids.contains(tag_id) {
                    return Err(Error::BadStatic("invalid tag for this forum"));
                }
            }

            // Enforce restricted tags
            let old_tags: HashSet<_> = chan_old
                .tags
                .as_ref()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            let new_tags: HashSet<_> = tags.iter().cloned().collect();
            let added_tags = new_tags.difference(&old_tags);

            for added_tag_id in added_tags {
                let tag = available_tags
                    .iter()
                    .find(|t| t.id == *added_tag_id)
                    .unwrap();
                if tag.restricted {
                    if !perms.has(Permission::ThreadEdit) && !perms.has(Permission::ThreadManage) {
                        return Err(Error::BadStatic(
                            "missing permission to apply restricted tag",
                        ));
                    }
                }
            }
        }

        if patch.default_auto_archive_duration.is_some() {
            chan_old.ensure_has_threads()?;
        }

        if patch.auto_archive_duration.is_some() {
            chan_old.ensure_is_thread()?;
        }

        if let Some(pinned_thread_ids) = &patch.pinned_thread_ids {
            if !matches!(chan_old.ty, ChannelType::Forum | ChannelType::Forum2) {
                return Err(ApiError::from_code(ErrorCode::InvalidData).into());
            }
            perms.ensure(Permission::ThreadManage)?;

            if pinned_thread_ids.len() > MAX_PINNED_THREADS {
                return Err(Error::BadStatic("too many pinned threads"));
            }

            let mut seen = HashSet::new();
            for pinned_thread_id in pinned_thread_ids {
                if !seen.insert(*pinned_thread_id) {
                    return Err(Error::BadStatic("duplicate pinned thread"));
                }

                let pinned_thread = srv.channels.get(*pinned_thread_id, None).await?;
                if pinned_thread.parent_id != Some(thread_id) {
                    return Err(ApiError::from_code(ErrorCode::InvalidParentChannelType).into());
                }

                // archived threads can't be newly pinned
                if pinned_thread.is_archived()
                    && !chan_old.pinned_thread_ids.contains(pinned_thread_id)
                {
                    return Err(ApiError::from_code(ErrorCode::ChannelArchived).into());
                }
            }
        }

        // archiving a pinned thread also unpins it, which normally requires ThreadManage.
        // require the same here and remove it from the parent forum's pins.
        let unpinned_parent = if patch.archived == Some(true) {
            match chan_old.parent_id {
                Some(parent_id) => {
                    let parent = srv.channels.get(parent_id, None).await?;
                    if parent.pinned_thread_ids.contains(&thread_id) {
                        srv.perms
                            .for_channel(user_id, parent_id)
                            .await?
                            .ensure(Permission::ThreadManage)?;

                        let pinned_thread_ids = parent
                            .pinned_thread_ids
                            .iter()
                            .copied()
                            .filter(|id| *id != thread_id)
                            .collect();
                        data.channel_update(
                            parent_id,
                            ChannelPatch {
                                pinned_thread_ids: Some(pinned_thread_ids),
                                ..Default::default()
                            },
                        )
                        .await?;

                        Some(parent)
                    } else {
                        None
                    }
                }
                None => None,
            }
        } else {
            None
        };

        if let Some(room_id) = chan_old.room_id {
            let automod = srv.automod.load(room_id).await?;
            let ctx = AutomodContext {
                room_id,
                user_id,
                channel_id: Some(thread_id),
                message_id: None,
            };
            let scan = automod.scan(&patch, &ctx).await;
            if scan.is_triggered() {
                srv.automod.enforce(&scan, &ctx).await?;
                scan.ensure_unblocked()?;
                if scan.should_remove() {
                    return Err(
                        ApiError::with_message(ErrorCode::Automod, "(removed)".to_owned()).into(),
                    );
                }
            }
        }

        // update and refetch
        data.channel_update(thread_id, patch.clone()).await?;
        if let Some(room_id) = chan_old.room_id {
            data.room_template_mark_dirty(room_id).await?;
        }
        // FIXME: link icon media
        data.commit().await?;

        self.invalidate(thread_id).await;
        self.invalidate_user(thread_id, user.id).await;
        let chan_new = self.get(thread_id, Some(user.id)).await?;
        if let Some(room_id) = chan_new.room_id {
            let ty = util::calculate_audit_log_entry_from_update(&chan_old, &chan_new);
            auth.set_room_id(room_id);
            auth.al_push(ty);
        }

        if let Some(parent_old) = unpinned_parent {
            self.invalidate(parent_old.id).await;
            let parent_new = self.get(parent_old.id, None).await?;
            if let Some(room_id) = parent_new.room_id {
                auth.set_room_id(room_id);
                auth.al_push(util::calculate_audit_log_entry_from_update(
                    &parent_old,
                    &parent_new,
                ));
                self.globals
                    .messaging()
                    .broadcast_room(
                        room_id,
                        MessageSync::ChannelUpdate {
                            channel: Box::new(parent_new),
                        },
                    )
                    .await?;
            }
        }

        // TODO: dry up channel update message logic (move stuff to messages service)
        if chan_old.name != chan_new.name {
            // send thread renamed message to thread
            // TODO: move this to messages service
            let mut data = self.globals.begin().await?;
            let rename_message_id = data
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: thread_id,
                    attachments: vec![],
                    author_id: user_id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::ChannelRename(MessageChannelRename {
                        name_new: chan_new.name.clone().or_else(|| chan_new.auto_name.clone()),
                        name_old: chan_old.name.clone().or_else(|| chan_old.auto_name.clone()),
                    })
                    .into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            let rename_message = data.message_get(thread_id, rename_message_id).await?;
            data.commit().await?;
            self.globals
                .messaging()
                .broadcast_channel(
                    thread_id,
                    MessageSync::MessageCreate {
                        message: rename_message,
                    },
                )
                .await?;
        }

        if chan_old.icon != chan_new.icon {
            // send channel icon changed message
            // TODO: move this to messages service
            let mut data = self.globals.begin().await?;
            let icon_message_id = data
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: thread_id,
                    attachments: vec![],
                    author_id: user_id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::ChannelIcon(MessageChannelIcon {
                        icon_id_old: chan_old.icon,
                        icon_id_new: chan_new.icon,
                    })
                    .into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            let icon_message = data.message_get(thread_id, icon_message_id).await?;
            data.commit().await?;
            self.globals
                .messaging()
                .broadcast_channel(
                    thread_id,
                    MessageSync::MessageCreate {
                        message: icon_message,
                    },
                )
                .await?;
        }

        let tags_old: HashSet<_> = chan_old
            .tags
            .as_ref()
            .map(|t| t.iter())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        let tags_new: HashSet<_> = chan_new
            .tags
            .as_ref()
            .map(|t| t.iter())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        let tags_added: Vec<_> = tags_new.difference(&tags_old).copied().collect();
        let tags_removed: Vec<_> = tags_old.difference(&tags_new).copied().collect();

        if !tags_added.is_empty() || !tags_removed.is_empty() {
            // send thread renamed message to thread
            // TODO: move this to messages service
            let mut data = self.globals.begin().await?;
            let message_id = data
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: thread_id,
                    attachments: vec![],
                    author_id: user_id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::ChannelTagged(MessageChannelTagged {
                        tags_added,
                        tags_removed,
                    })
                    .into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            let message = data.message_get(thread_id, message_id).await?;
            data.commit().await?;
            self.globals
                .messaging()
                .broadcast_channel(thread_id, MessageSync::MessageCreate { message })
                .await?;
        }

        if chan_old.parent_id != chan_new.parent_id {
            // send thread moved message to thread
            // TODO: move this to messages service
            let mut data = self.globals.begin().await?;
            let move_message_id = data
                .message_create(DbMessageCreate {
                    id: None,
                    channel_id: thread_id,
                    attachments: vec![],
                    author_id: user_id,
                    embeds: vec![],
                    components: vec![],
                    message_type: MessageType::ChannelMoved(MessageChannelMoved {
                        parent_id_old: chan_old.parent_id,
                        parent_id_new: chan_new.parent_id,
                    })
                    .into(),
                    created_at: None,
                    removed_at: None,
                    flume: None,
                    mentions: Default::default(),
                    interaction: None,
                    ephemeral: false,
                })
                .await?;
            let move_message = data.message_get(thread_id, move_message_id).await?;
            data.commit().await?;
            self.globals
                .messaging()
                .broadcast_channel(
                    thread_id,
                    MessageSync::MessageCreate {
                        message: move_message,
                    },
                )
                .await?;
        }

        let msg = MessageSync::ChannelUpdate {
            channel: Box::new(chan_new.clone()),
        };
        if let Some(room_id) = chan_new.room_id {
            self.globals
                .messaging()
                .broadcast_room(room_id, msg)
                .await?;
        }

        Ok(chan_new)
    }

    pub async fn typing_set(&self, thread_id: ChannelId, user_id: UserId, until: OffsetDateTime) {
        self.typing.insert((thread_id, user_id), until).await;
    }

    pub fn typing_list(&self) -> Vec<(ChannelId, UserId, OffsetDateTime)> {
        self.typing
            .iter()
            .map(|(key, until)| (key.0, key.1, until))
            .collect()
    }

    pub fn start_background_tasks(&self) {
        tokio::spawn(Self::spawn_auto_archive_task(self.globals.clone()));
    }

    /// get all channels a user can see that are in rooms, along with whether the user has the ThreadManage permission. does not include dm channels
    pub async fn list_user_room_channels(&self, user_id: UserId) -> Result<Vec<ChannelVisibility>> {
        let room_snapshots = self
            .globals
            .services()
            .rooms
            .load_all_for_user(user_id)
            .await;
        let mut out = vec![];

        for snapshot_res in room_snapshots {
            let snapshot = snapshot_res?;
            let vis = snapshot.channel_visibilities(user_id, self.globals.clone());
            out.extend(vis);
        }

        Ok(out)
    }

    async fn notify_auto_archive(&self, thread_id: ChannelId) {
        self.invalidate(thread_id).await;

        if let Ok(channel) = self.get(thread_id, None).await {
            let room_id = channel.room_id;
            let parent_id = channel.parent_id;
            let msg = MessageSync::ChannelUpdate {
                channel: Box::new(channel),
            };
            if let Some(room_id) = room_id {
                let _ = self.globals.messaging().broadcast_room(room_id, msg).await;
            } else if let Some(parent_id) = parent_id {
                let _ = self
                    .globals
                    .messaging()
                    .broadcast_channel(parent_id, msg)
                    .await;
            } else {
                warn!(channel_id = %thread_id, "auto archived thread channel has no room_id or parent_id");
            }

            // the thread was unpinned from its parent forum
            if let Some(parent_id) = parent_id {
                self.invalidate(parent_id).await;
                if let Ok(parent) = self.get(parent_id, None).await {
                    let msg = MessageSync::ChannelUpdate {
                        channel: Box::new(parent),
                    };
                    if let Some(room_id) = room_id {
                        let _ = self.globals.messaging().broadcast_room(room_id, msg).await;
                    } else {
                        let _ = self
                            .globals
                            .messaging()
                            .broadcast_channel(parent_id, msg)
                            .await;
                    }
                }
            }
        }
    }

    pub async fn spawn_auto_archive_task(globals: Globals) {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        let srv = globals.services();

        loop {
            interval.tick().await;

            let res = async {
                let mut txn = globals.begin().await?;
                let archived_thread_ids = txn.thread_auto_archive().await?;
                txn.commit().await?;

                if !archived_thread_ids.is_empty() {
                    info!("auto-archived {} threads", archived_thread_ids.len());

                    // PERF: invalidate + broadcast in parallel
                    for thread_id in archived_thread_ids {
                        srv.channels.notify_auto_archive(thread_id).await;
                    }
                } else {
                    debug!("no threads were auto-archived");
                }

                Result::Ok(())
            };

            if let Err(err) = res.await {
                warn!("Failed to auto-archive threads: {:?}", err);
            }
        }
    }

    /// fetch the full list of permission overwrites from topmost parent channel to this current channel
    pub async fn fetch_overwrite_ancestors(
        &self,
        channel_id: ChannelId,
    ) -> Result<Vec<Vec<PermissionOverwrite>>> {
        // TODO: optimize
        let srv = self.globals.services();
        let mut top = self.get(channel_id, None).await?;
        let mut overwrites = vec![top.permission_overwrites.clone()];
        while let Some(parent_id) = top.parent_id {
            let chan = srv.channels.get(parent_id, None).await?;
            let mut ows = chan.permission_overwrites.clone();
            // sort overwrites into a canonical ordering
            ows.sort_by_key(|o| o.id);
            overwrites.push(ows);
            top = chan;
        }
        overwrites.reverse();
        Ok(overwrites)
    }
}

pub fn calculate_hotness(_channel: &Channel, _first_message: &Message) -> f64 {
    // TODO
    0.0
}

#[cfg(any())]
pub fn _calculate_hotness(channel: &Channel, first_message: &Message) -> f64 {
    let gravity: f64 = 1.8;
    let dampening: f64 = 0.8;
    let freshness: f64 = 2.0;

    // per-reaction-key weight, defaults to 0.0 if not configured
    let weights: HashMap<ReactionKey, f64> = channel
        .threaded
        .as_ref()
        .map(|t| {
            t.sorting
                .reactions
                .iter()
                .map(|r| (r.key.clone(), r.score as f64))
                .collect()
        })
        .unwrap_or_default();

    let points: f64 = first_message
        .reactions
        .0
        .iter()
        .filter_map(|r| weights.get(&r.key).map(|w| w * r.count as f64))
        .sum();

    let sign = points.partial_cmp(&0.0).map_or(0.0, |o| match o {
        std::cmp::Ordering::Greater => 1.0,
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
    });

    let points_dampened = points.abs().max(1.0).powf(dampening) * sign;

    let age_hours = (Time::now_utc() - first_message.created_at) / Duration::from_hours(1);

    let score = points_dampened / (age_hours + freshness).powf(gravity);

    score
}
