pub mod postgres;
use std::collections::HashMap;

use async_trait::async_trait;
use common::v1::types::calendar::{Calendar, CalendarPatch};
use common::v1::types::document::{
    ChannelDocument, Document, DocumentKind, DocumentPatch, Wiki, WikiPatch,
};
use common::v1::types::email::EmailAddr;
use common::v1::types::embed::Embed;
use common::v1::types::federation::{Hostname, Remote, RemoteReq};
use common::v1::types::harvest::Harvest;
use common::v1::types::message::{Message, MessageVersion};
use common::v1::types::mirror::ChannelSync;
use common::v1::types::oauth::Scopes;
use common::v1::types::repo::{
    Bookmark, BookmarkListParams, BookmarkPatch, BookmarkState, Change, ChangeSource, Repo,
};
use common::v1::types::room_template::{RoomTemplateCode, RoomTemplateCreate, RoomTemplatePatch};
use common::v1::types::thread::ThreadInfo;
use common::v1::types::util::Time;
use common::v1::types::{
    ApplicationId, BookmarkId, ChangeId, Channel, ChannelId, ChannelPatch, ChannelReorder,
    ChannelVerId, DocumentId, FileId, MediaId, MediaVerId, PaginationQuery, PaginationResponse,
    PinsReorder, RedexId, RepoId, Role, RoleId, RolePatch, RoleReorder, RoleVerId, Room,
    RoomCreate, RoomId, RoomPatch, RoomVerId, Session, SessionId, SessionImprint, SessionPatch,
    SessionStatus, SessionToken, Suspended, User, UserId, UserListFilter,
};
use common::v1::types::{ChannelSeq, RoomFeature, SERVER_REGISTERED_ROLE_ID, SERVER_ROOM_ID};
use common::v2::types::HarvestId;
use common::v2::types::media::{Media, MediaPatch, MediaQuarantine};
use lamprey_backend_core::data::DataRedex;
pub use lamprey_backend_core::data::{
    DataAdmin, DataApplication, DataAuditLogs, DataAutomod, DataCalendar, DataConfigInternal,
    DataConnection, DataDm, DataEmoji, DataInvite, DataMetrics, DataNotification, DataPermission,
    DataPreferences, DataReaction, DataRoleMember, DataRoomAnalytics, DataRoomMember,
    DataSearchQueue, DataTag, DataThread, DataThreadMember, DataUnread, DataUserEmail,
    DataUserRelationship, DataWebhook, DbReadState,
};
use lamprey_backend_core::types::auth::PasswordHash;
use uuid::Uuid;

use crate::error::Result;
use crate::types::{
    DbBookmarkCreate, DbChangeCreate, DbChangeFile, DbChannelCreate, DbChannelPrivate,
    DbDocumentSnapshot, DbEmailQueue, DbFileUpdate, DbMessageCreate, DbMessageUpdate, DbRepoCreate,
    DbRepoFile, DbRoleCreate, DbRoomCreate, DbRoomTemplate, DbSessionCreate, DbUserCreate,
    DbWebauthnCredential, EmailPurpose, MediaLink, MediaLinkType, MentionsIds, MessageId,
    MessageRef, MessageVerId, MessageWithCounts, PushData, UrlEmbedQueue, UserPatch, UserVerId,
};
use common::v1::types::components::{self, Components};

/// a transaction or connection that can be used to query or update the database
#[async_trait]
pub trait Data:
    DataRoom
    + DataRoomMember
    + DataRole
    + DataRoleMember
    + DataPermission
    + DataInvite
    + DataMedia
    + DataMessage
    + DataSession
    + DataChannel
    + DataUnread
    + DataUser
    + DataSearchQueue
    + DataAuth
    + DataAuditLogs
    + DataThreadMember
    + DataThread
    + DataUserRelationship
    + DataPreferences
    + DataReaction
    + DataApplication
    + DataConnection
    + DataEmoji
    + DataCalendar
    + DataEmbed
    + DataUserEmail
    + DataEmailQueue
    + DataDm
    + DataNotification
    + DataWebhook
    + DataTag
    + DataMetrics
    + DataRoomAnalytics
    + DataAdmin
    + DataAutomod
    + DataDocument
    + DataRepo
    + DataPush
    + DataConfigInternal
    + DataRoomTemplate
    + DataRedex
    + DataHarvest
    + Send
    + Sync
{
    /// Create a local server member in the current transaction. Applications,
    /// remote users and bootstrap accounts use `user_create` without joining.
    async fn user_create_on_server(&mut self, patch: DbUserCreate) -> Result<User> {
        let user = self.user_create(patch).await?;
        self.room_member_put(SERVER_ROOM_ID, user.id, None, Default::default())
            .await?;
        if user.registered_at.is_some() {
            self.role_member_put(SERVER_ROOM_ID, user.id, SERVER_REGISTERED_ROLE_ID)
                .await?;
        }
        Ok(user)
    }

    /// Register a guest and grant the server role in the same transaction.
    /// Retries must not restore a role that was later removed by a moderator.
    async fn user_register(
        &mut self,
        user_id: UserId,
        registered_at: Time,
        parent_invite: Option<String>,
    ) -> Result<bool> {
        if !self
            .user_set_registered(user_id, registered_at, parent_invite)
            .await?
        {
            return Ok(false);
        }
        self.role_member_put(SERVER_ROOM_ID, user_id, SERVER_REGISTERED_ROLE_ID)
            .await?;
        Ok(true)
    }

    // PERF: dont require awaiting for rollback
    async fn rollback(self: Box<Self>) -> Result<()>;
    async fn commit(self: Box<Self>) -> Result<()>;
}

pub type AnyData = Box<dyn Data>;

/// a handle to the database
#[async_trait]
pub trait Database: Send + Sync {
    /// apply all pending migrations
    async fn migrate(&self) -> Result<()>;

    /// check if the database is reachable and healthy
    async fn check_database(&self) -> Result<bool>;

    /// create a new unit of work in a new transaction
    async fn begin(&self) -> Result<AnyData>;

    /// start a new unit of work with no transaction
    async fn begin_read(&self) -> Result<AnyData>;
}

#[async_trait]
pub trait DataRoom {
    async fn room_create(&mut self, create: RoomCreate, extra: DbRoomCreate) -> Result<Room>;
    async fn room_get(&mut self, room_id: RoomId) -> Result<Room>;
    async fn room_get_remote(&mut self, remote: &RemoteReq<RoomId>) -> Result<Room>;
    async fn room_list(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<RoomId>,
        include_server_room: bool,
    ) -> Result<PaginationResponse<Room>>;
    async fn room_list_all(
        &mut self,
        pagination: PaginationQuery<RoomId>,
    ) -> Result<PaginationResponse<Room>>;
    async fn room_list_user_all(&mut self, user_id: UserId) -> Result<Vec<RoomId>>;
    async fn room_list_mutual(
        &mut self,
        user_a_id: UserId,
        user_b_id: UserId,
        pagination: PaginationQuery<RoomId>,
    ) -> Result<PaginationResponse<Room>>;
    async fn room_update(&mut self, room_id: RoomId, patch: RoomPatch) -> Result<RoomVerId>;
    async fn room_set_owner(&mut self, id: RoomId, owner_id: UserId) -> Result<RoomVerId>;
    async fn room_delete(&mut self, room_id: RoomId) -> Result<()>;
    async fn room_undelete(&mut self, room_id: RoomId) -> Result<()>;
    async fn room_quarantine(&mut self, room_id: RoomId) -> Result<RoomVerId>;
    async fn room_unquarantine(&mut self, room_id: RoomId) -> Result<RoomVerId>;
    async fn user_room_count(&mut self, user_id: UserId) -> Result<u64>;
    async fn room_security_update(
        &mut self,
        room_id: RoomId,
        require_mfa: Option<bool>,
        require_sudo: Option<bool>,
    ) -> Result<RoomVerId>;
    async fn user_owns_room_requiring_mfa(&mut self, user_id: UserId) -> Result<bool>;
    /// Change one flag without overwriting concurrent edits to other features.
    /// Returns whether the stored value changed.
    async fn room_set_feature(
        &mut self,
        room_id: RoomId,
        feature: RoomFeature,
        enabled: bool,
    ) -> Result<bool>;
}

#[async_trait]
pub trait DataRole {
    async fn role_create(&mut self, create: DbRoleCreate, position: u64) -> Result<Role>;
    async fn role_list(&mut self, room_id: RoomId) -> Result<Vec<Role>>;
    async fn role_delete(&mut self, room_id: RoomId, role_id: RoleId) -> Result<()>;
    async fn role_select(&mut self, room_id: RoomId, role_id: RoleId) -> Result<Role>;
    async fn role_get_many(&mut self, room_id: RoomId, role_ids: &[RoleId]) -> Result<Vec<Role>>;
    async fn role_update(
        &mut self,
        room_id: RoomId,
        role_id: RoleId,
        patch: RolePatch,
    ) -> Result<RoleVerId>;
    async fn role_reorder(&mut self, room_id: RoomId, reorder: RoleReorder) -> Result<()>;
    async fn role_user_rank(&mut self, room_id: RoomId, user_id: UserId) -> Result<u64>;
}

#[async_trait]
pub trait DataMedia {
    // TODO: add bulk fetch query
    async fn media_insert(&mut self, media: Media) -> Result<()>;
    async fn media_select(&mut self, media_id: MediaId) -> Result<Media>;
    async fn media_update(&mut self, media_id: MediaId, patch: MediaPatch) -> Result<()>;
    async fn media_set_quarantine(
        &mut self,
        media_id: MediaId,
        quarantine: Option<MediaQuarantine>,
    ) -> Result<MediaVerId>;
    async fn media_replace(&mut self, media: Media) -> Result<()>;
    async fn media_delete(&mut self, media_id: MediaId) -> Result<()>;
    async fn media_link_insert(
        &mut self,
        media_id: MediaId,
        target_id: Uuid,
        link_type: MediaLinkType,
    ) -> Result<()>;
    async fn media_link_select(&mut self, media_id: MediaId) -> Result<Vec<MediaLink>>;
    async fn media_link_delete(&mut self, target_id: Uuid, link_type: MediaLinkType) -> Result<()>;
    async fn media_link_delete_all(&mut self, target_id: Uuid) -> Result<()>;
    async fn media_link_create_exclusive(
        &mut self,
        media_id: MediaId,
        target_id: Uuid,
        link_type: MediaLinkType,
    ) -> Result<()>;
    async fn media_migrate_batch(&mut self, limit: u32) -> Result<u64>;
    async fn media_list_indexed(
        &mut self,
        after_version_id: Option<MediaVerId>,
        limit: u32,
    ) -> Result<Vec<Media>>;
    async fn media_select_by_remote(
        &mut self,
        hostname: &Hostname,
        origin_id: Uuid,
    ) -> Result<Option<Media>>;

    async fn media_update_room_and_channel(
        &mut self,
        media_id: MediaId,
        room_id: Option<RoomId>,
        channel_id: Option<ChannelId>,
    ) -> Result<()>;
}

#[async_trait]
pub trait DataMessage {
    async fn message_create(&mut self, create: DbMessageCreate) -> Result<MessageId>;
    async fn message_update(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
        update: DbMessageUpdate,
    ) -> Result<MessageVerId>;
    async fn message_update_in_place(
        &mut self,
        channel_id: ChannelId,
        version_id: MessageVerId,
        update: DbMessageUpdate,
    ) -> Result<()>;
    async fn message_flume_update(
        &mut self,
        message_id: MessageId,
        flume: serde_json::Value,
    ) -> Result<()>;
    async fn message_get(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<Message>;
    async fn message_get_with_counts(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<MessageWithCounts>;
    async fn message_get_many(
        &mut self,
        channel_id: ChannelId,
        message_ids: &[MessageId],
    ) -> Result<Vec<Message>>;
    async fn thread_info(
        &mut self,
        channel_ids: &[ChannelId],
    ) -> Result<HashMap<ChannelId, ThreadInfo>>;
    async fn thread_messages(&mut self, posts: &[(ChannelId, MessageId)]) -> Result<Vec<Message>>;
    async fn message_list(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_list_deleted(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_list_removed(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_list_activity(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_list_all(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_list_by_author(
        &mut self,
        author_id: UserId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    /// list all call messages that have not ended yet
    async fn message_call_list_active(&mut self) -> Result<Vec<Message>>;
    /// list non-deleted messages in a channel in descending id order for search backfill,
    /// returning each message with raw mention ids populated and whether a thread exists for it
    async fn message_list_indexed(
        &mut self,
        channel_id: ChannelId,
        before_id: Option<MessageId>,
        limit: u32,
    ) -> Result<Vec<(Message, bool)>>;
    async fn message_delete(&mut self, channel_id: ChannelId, message_id: MessageId) -> Result<()>;
    async fn message_delete_bulk(
        &mut self,
        channel_id: ChannelId,
        message_ids: &[MessageId],
    ) -> Result<()>;
    async fn message_remove_bulk(
        &mut self,
        channel_id: ChannelId,
        message_ids: &[MessageId],
    ) -> Result<()>;
    async fn message_restore_bulk(
        &mut self,
        channel_id: ChannelId,
        message_ids: &[MessageId],
    ) -> Result<()>;
    async fn message_version_get(
        &mut self,
        channel_id: ChannelId,
        version_id: MessageVerId,
    ) -> Result<MessageVersion>;
    async fn message_version_delete(
        &mut self,
        channel_id: ChannelId,
        version_id: MessageVerId,
    ) -> Result<()>;
    async fn message_version_list(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
        pagination: PaginationQuery<MessageVerId>,
    ) -> Result<PaginationResponse<MessageVersion>>;
    /// list every version of the given messages, paginated by `version_id`
    async fn message_version_list_many(
        &mut self,
        channel_id: ChannelId,
        messages: &[MessageId],
        after: Option<MessageVerId>,
        limit: u16,
    ) -> Result<Vec<MessageVersion>>;
    async fn message_replies(
        &mut self,
        channel_id: ChannelId,
        root_message_id: Option<MessageId>,
        user_id: UserId,
        depth: u16,
        breadth: Option<u16>,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<MessageWithCounts>>;
    async fn message_pin_create(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<bool>;
    async fn message_pin_delete(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<()>;
    async fn message_pin_reorder(
        &mut self,
        channel_id: ChannelId,
        reorder: PinsReorder,
    ) -> Result<()>;
    async fn message_pin_list(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        pagination: PaginationQuery<MessageId>,
    ) -> Result<PaginationResponse<Message>>;
    async fn message_get_ancestors(
        &mut self,
        message_id: MessageId,
        limit: u16,
    ) -> Result<Vec<Message>>;
    async fn message_fetch_mention_ids(
        &mut self,
        version_ids: &[MessageVerId],
    ) -> Result<HashMap<MessageVerId, MentionsIds>>;
    async fn message_fetch_components(
        &mut self,
        channel_ids: &[ChannelId],
        version_ids: &[MessageVerId],
    ) -> Result<HashMap<MessageVerId, Components<components::Thin>>>;
    async fn message_id_get_by_version(
        &mut self,
        channel_id: ChannelId,
        version_id: MessageVerId,
    ) -> Result<MessageId>;

    /// Get incremental sync events for a channel since the given sequence number.
    async fn channel_sync(
        &mut self,
        channel_id: ChannelId,
        since: ChannelSeq,
        pagination: PaginationQuery<MessageId>,
        user_id: Option<UserId>,
    ) -> Result<ChannelSync>;
}

#[async_trait]
pub trait DataSession {
    async fn session_create(&mut self, create: DbSessionCreate) -> Result<Session>;
    async fn session_get(&mut self, session_id: SessionId) -> Result<Session>;
    async fn session_get_by_token(&mut self, token: SessionToken) -> Result<Session>;
    async fn session_set_status(
        &mut self,
        session_id: SessionId,
        status: SessionStatus,
    ) -> Result<()>;
    async fn session_list(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<SessionId>,
    ) -> Result<PaginationResponse<Session>>;
    async fn session_update(&mut self, session_id: SessionId, patch: SessionPatch) -> Result<()>;
    async fn session_delete(&mut self, session_id: SessionId) -> Result<()>;
    async fn session_delete_all(&mut self, user_id: UserId) -> Result<()>;
    async fn session_set_last_seen_at(&mut self, session_id: SessionId) -> Result<()>; // TODO: remove
    async fn session_update_imprint(
        &mut self,
        session_id: SessionId,
        imprint: SessionImprint,
    ) -> Result<()>;
}

#[async_trait]
pub trait DataChannel {
    // async fn channel_create(&mut self, channel: Channel) -> Result<()>;
    async fn channel_get_remote(&mut self, remote: &RemoteReq<ChannelId>) -> Result<Channel>;
    async fn channel_create(&mut self, create: DbChannelCreate) -> Result<ChannelId>;
    /// Returns the thread archived to make space, if any. Notify after commit.
    async fn channel_create_with_id(
        &mut self,
        id: ChannelId,
        create: DbChannelCreate,
    ) -> Result<Option<ChannelId>>;
    async fn channel_get(&mut self, channel_id: ChannelId) -> Result<Channel>;
    async fn channel_get_many(&mut self, channel_ids: &[ChannelId]) -> Result<Vec<Channel>>;
    async fn channel_get_private(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<DbChannelPrivate>;
    async fn channel_get_private_many(
        &mut self,
        user_id: UserId,
        channel_ids: &[ChannelId],
    ) -> Result<Vec<DbChannelPrivate>>;
    // async fn channel_list_all(&mut self, p: PaginationQuery<ChannelId>) -> Result<PaginationResult<Channel>>;
    async fn channel_list(&mut self, room_id: RoomId) -> Result<Vec<Channel>>;
    async fn channel_list_all(
        &mut self,
        p: PaginationQuery<ChannelId>,
    ) -> Result<PaginationResponse<Channel>>;
    async fn channel_list_removed(
        &mut self,
        room_id: RoomId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: Option<ChannelId>,
    ) -> Result<PaginationResponse<Channel>>;
    async fn channel_update(
        &mut self,
        channel_id: ChannelId,
        patch: ChannelPatch,
    ) -> Result<ChannelVerId>;
    async fn channel_delete(&mut self, channel_id: ChannelId) -> Result<()>;
    async fn channel_undelete(&mut self, channel_id: ChannelId) -> Result<()>;
    async fn channel_reorder(&mut self, data: ChannelReorder) -> Result<()>;
    async fn channel_upgrade_gdm(&mut self, channel_id: ChannelId, room_id: RoomId) -> Result<()>;
    async fn channel_get_message_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<Option<Time>>;
    async fn channel_set_message_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        expires_at: Time,
    ) -> Result<()>;
    async fn channel_get_thread_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<Option<Time>>;
    async fn channel_set_thread_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        expires_at: Time,
    ) -> Result<()>;
    async fn channel_ratelimit_delete_all(&mut self, channel_id: ChannelId) -> Result<()>;
    async fn channel_document_insert(
        &mut self,
        channel_id: ChannelId,
        document: &ChannelDocument,
    ) -> Result<()>;
    async fn channel_document_get(
        &mut self,
        channel_id: ChannelId,
    ) -> Result<Option<ChannelDocument>>;
    async fn channel_document_update(
        &mut self,
        channel_id: ChannelId,
        document_patch: &DocumentPatch,
    ) -> Result<()>;
    async fn channel_wiki_insert(&mut self, channel_id: ChannelId, wiki: &Wiki) -> Result<()>;
    async fn channel_wiki_get(&mut self, channel_id: ChannelId) -> Result<Option<Wiki>>;
    async fn channel_wiki_update(
        &mut self,
        channel_id: ChannelId,
        wiki_patch: &WikiPatch,
    ) -> Result<()>;
    async fn channel_calendar_insert(
        &mut self,
        channel_id: ChannelId,
        calendar: &Calendar,
    ) -> Result<()>;
    async fn channel_calendar_get(&mut self, channel_id: ChannelId) -> Result<Option<Calendar>>;
    async fn channel_calendar_update(
        &mut self,
        channel_id: ChannelId,
        calendar_patch: &CalendarPatch,
    ) -> Result<()>;
}

#[async_trait]
pub trait DataChannel2 {
    /// insert a channel into the database
    ///
    /// fails if the channel already exists
    async fn channel2_create(&mut self, channel: Channel) -> Result<()>;

    /// update a channel in the database
    ///
    /// fails if the channel doesn't exist
    async fn channel2_update(&mut self, channel: Channel) -> Result<()>;

    async fn channel2_get(&mut self, channel_id: ChannelId) -> Result<Channel>;
    async fn channel2_get_many(&mut self, channel_ids: &[ChannelId]) -> Result<Vec<Channel>>;

    /// list all channels in a room
    async fn channel2_list_room(&mut self, room_id: RoomId) -> Result<Vec<Channel>>;

    /// paginate all known channels
    async fn channel2_list(
        &mut self,
        p: PaginationQuery<ChannelId>,
    ) -> Result<PaginationResponse<Channel>>;

    /// paginate removed channels in a room
    async fn channel2_list_removed(
        &mut self,
        room_id: RoomId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: Option<ChannelId>,
    ) -> Result<PaginationResponse<Channel>>;

    // superseded by channel2_update + deleted_at
    // async fn channel2_remove(&mut self, channel_id: ChannelId) -> Result<()>;
    // async fn channel2_restore(&mut self, channel_id: ChannelId) -> Result<()>;

    /// bulk update channels with `ChannelReorder`
    async fn channel2_reorder(&mut self, reorder: ChannelReorder) -> Result<()>;

    // superseded by channel2_update + type
    // async fn channel_upgrade_gdm(&mut self, channel_id: ChannelId, room_id: RoomId) -> Result<()>;

    // move to DataSlowmode
    // async fn slowmode_message_get
    // async fn slowmode_message_set
    // async fn slowmode_message_delete_all
    // async fn slowmode_thread_get
    // async fn slowmode_thread_set
    // async fn slowmode_thread_delete_all

    // merge into channel2_create/channel2_update
    // async fn channel_document_insert(
    // async fn channel_document_get
    // async fn channel_document_update
    // async fn channel_wiki_insert
    // async fn channel_wiki_get
    // async fn channel_wiki_update
    // async fn channel_calendar_insert
    // async fn channel_calendar_get
    // async fn channel_calendar_update
}

#[async_trait]
pub trait DataUser {
    async fn user_create(&mut self, patch: DbUserCreate) -> Result<User>;
    async fn user_update(&mut self, user_id: UserId, patch: UserPatch) -> Result<UserVerId>;
    async fn user_delete(&mut self, user_id: UserId) -> Result<()>;
    async fn user_undelete(&mut self, user_id: UserId) -> Result<()>;
    async fn user_get(&mut self, user_id: UserId) -> Result<User>;
    async fn user_get_remote(&mut self, remote: &Remote<UserId>) -> Result<User>;
    async fn user_get_many(&mut self, user_ids: &[UserId]) -> Result<Vec<User>>;
    async fn user_list(
        &mut self,
        pagination: PaginationQuery<UserId>,
        filter: Option<UserListFilter>,
    ) -> Result<PaginationResponse<User>>;
    async fn user_lookup_puppet(
        &mut self,
        owner_id: UserId,
        external_id: &str,
    ) -> Result<Option<UserId>>;
    /// Record the first registration only. Used directly when the caller is
    /// already granting the role; otherwise use `Data::user_register`.
    async fn user_set_registered(
        &mut self,
        user_id: UserId,
        registered_at: Time,
        parent_invite: Option<String>,
    ) -> Result<bool>;
    async fn user_suspended(
        &mut self,
        user_id: UserId,
        suspended: Option<Suspended>,
    ) -> Result<UserVerId>;
}

#[async_trait]
pub trait DataAuth {
    async fn auth_oauth_put(
        &mut self,
        provider: String,
        user_id: UserId,
        remote_id: String,
        can_auth: bool,
    ) -> Result<()>;
    async fn auth_oauth_get_all(&mut self, user_id: UserId) -> Result<Vec<String>>;
    async fn auth_oauth_get_remote(
        &mut self,
        provider: String,
        remote_id: String,
    ) -> Result<Option<UserId>>;
    async fn auth_oauth_delete(&mut self, provider: String, user_id: UserId) -> Result<()>;
    async fn auth_password_set(&mut self, user_id: UserId, hash: &PasswordHash) -> Result<()>;
    async fn auth_password_get(&mut self, user_id: UserId) -> Result<Option<PasswordHash>>;
    async fn auth_password_delete(&mut self, user_id: UserId) -> Result<()>;
    async fn auth_email_create(
        &mut self,
        code: String,
        addr: EmailAddr,
        session_id: SessionId,
        purpose: EmailPurpose,
    ) -> Result<()>;
    async fn auth_email_use(
        &mut self,
        code: String,
    ) -> Result<(EmailAddr, SessionId, EmailPurpose)>;
    async fn auth_totp_set(
        &mut self,
        user_id: UserId,
        secret: Option<String>,
        enabled: bool,
    ) -> Result<()>;
    async fn auth_totp_get(&mut self, user_id: UserId) -> Result<Option<(String, bool)>>;
    async fn auth_totp_recovery_generate(
        &mut self,
        user_id: UserId,
        codes: &[String],
    ) -> Result<()>;
    async fn auth_totp_recovery_get_all(
        &mut self,
        user_id: UserId,
    ) -> Result<Vec<(String, Option<Time>)>>;
    async fn auth_totp_recovery_use(&mut self, user_id: UserId, code: &str) -> Result<()>;
    async fn auth_totp_recovery_delete_all(&mut self, user_id: UserId) -> Result<()>;
    async fn oauth_auth_code_create(
        &mut self,
        code: String,
        application_id: ApplicationId,
        user_id: UserId,
        redirect_uri: String,
        scopes: Scopes,
        code_challenge: Option<String>,
        code_challenge_method: Option<String>,
        auth_time: Option<Time>,
    ) -> Result<()>;
    async fn oauth_auth_code_use(
        &mut self,
        code: String,
    ) -> Result<(
        ApplicationId,
        UserId,
        String,
        Scopes,
        Option<String>,
        Option<String>,
        Option<Time>,
    )>;
    async fn oauth_refresh_token_create(
        &mut self,
        token: String,
        session_id: SessionId,
    ) -> Result<()>;
    async fn oauth_refresh_token_use(&mut self, token: String) -> Result<SessionId>;

    async fn user_lock(&mut self, user_id: UserId) -> Result<()>;

    async fn webauthn_credential_list(
        &mut self,
        user_id: UserId,
    ) -> Result<Vec<DbWebauthnCredential>>;
    async fn webauthn_credential_get(
        &mut self,
        user_id: UserId,
        id: Uuid,
    ) -> Result<Option<DbWebauthnCredential>>;
    async fn webauthn_credential_get_by_credential_id(
        &mut self,
        credential_id: &[u8],
    ) -> Result<Option<DbWebauthnCredential>>;
    async fn webauthn_credential_create(
        &mut self,
        user_id: UserId,
        name: &str,
        credential_id: &[u8],
        passkey: &str,
    ) -> Result<Uuid>;
    async fn webauthn_credential_update_passkey(
        &mut self,
        user_id: UserId,
        id: Uuid,
        passkey: &str,
    ) -> Result<()>;
    async fn webauthn_credential_rename(
        &mut self,
        user_id: UserId,
        id: Uuid,
        name: &str,
    ) -> Result<()>;
    async fn webauthn_credential_delete(&mut self, user_id: UserId, id: Uuid) -> Result<()>;
}

#[async_trait]
pub trait DataEmbed {
    async fn url_embed_queue_insert(
        &mut self,
        message_ref: Option<MessageRef>,
        user_id: Option<UserId>,
        url: String,
    ) -> Result<Uuid>;
    async fn url_embed_queue_claim(&mut self) -> Result<Option<UrlEmbedQueue>>;
    async fn url_embed_queue_finish(&mut self, id: Uuid, embed: Option<&Embed>) -> Result<()>;
}

#[async_trait]
pub trait DataEmailQueue {
    async fn email_queue_insert(
        &mut self,
        to: String,
        from: String,
        subject: String,
        plain_text_body: String,
        html_body: Option<String>,
    ) -> Result<Uuid>;
    async fn email_queue_claim(&mut self) -> Result<Option<DbEmailQueue>>;
    async fn email_queue_finish(&mut self, id: Uuid) -> Result<()>;
    async fn email_queue_fail(&mut self, error_message: String, id: Uuid) -> Result<()>;
}

#[async_trait]
pub trait DataDocument {
    /// create a new CRDT document row with an optional initial snapshot
    async fn document_create(
        &mut self,
        id: DocumentId,
        kind: DocumentKind,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        initial_snapshot: Option<Vec<u8>>,
    ) -> Result<Document>;

    /// fetch document metadata by id
    async fn document_get(&mut self, document_id: DocumentId) -> Result<Document>;

    /// update whether a document rejects writes
    async fn document_set_read_only(
        &mut self,
        document_id: DocumentId,
        read_only: bool,
    ) -> Result<()>;

    /// update read_only for every document belonging to a bookmark and return affected ids
    async fn document_set_read_only_by_bookmark(
        &mut self,
        bookmark_id: BookmarkId,
        read_only: bool,
    ) -> Result<Vec<DocumentId>>;

    /// fetch the newest persisted snapshot for a document
    async fn document_snapshot_latest(
        &mut self,
        document_id: DocumentId,
    ) -> Result<Option<DbDocumentSnapshot>>;

    /// fetch an immutable snapshot by id
    async fn document_snapshot_get(&mut self, snapshot_id: Uuid) -> Result<DbDocumentSnapshot>;

    /// persist a new immutable snapshot for a document and return its id
    async fn document_snapshot_create(
        &mut self,
        document_id: DocumentId,
        snapshot: Vec<u8>,
    ) -> Result<Uuid>;

    /// list any trailing uncompacted updates migrated from legacy `document_update`
    async fn document_legacy_updates_list(
        &mut self,
        document_id: DocumentId,
    ) -> Result<Vec<Vec<u8>>>;

    /// delete migrated legacy updates after compaction
    async fn document_legacy_updates_delete(&mut self, document_id: DocumentId) -> Result<()>;
}

#[async_trait]
pub trait DataRepo {
    /// atomically insert a repo, its empty Initial change, and its default active bookmark
    async fn repo_create(&mut self, create: DbRepoCreate) -> Result<(Repo, Bookmark, Change)>;

    /// fetch a repo by id
    async fn repo_get(&mut self, repo_id: RepoId) -> Result<Repo>;

    /// lookup a channel-owned repo by channel id
    async fn repo_get_by_channel(&mut self, channel_id: ChannelId) -> Result<Option<Repo>>;

    /// lookup a redex-owned repo by redex id
    async fn repo_get_by_redex(&mut self, redex_id: RedexId) -> Result<Option<Repo>>;

    /// update a repo's primary default bookmark
    async fn repo_update_default_bookmark(
        &mut self,
        repo_id: RepoId,
        default_bookmark_id: BookmarkId,
    ) -> Result<Repo>;

    /// create a bookmark in a repo
    async fn bookmark_create(&mut self, create: DbBookmarkCreate) -> Result<Bookmark>;

    /// fetch a non-deleted bookmark scoped to a repo
    async fn bookmark_get(&mut self, repo_id: RepoId, bookmark_id: BookmarkId) -> Result<Bookmark>;

    /// fetch a bookmark by id without scoping to a repo
    ///
    /// includes soft-deleted bookmarks so document authorization can inspect ownership.
    async fn bookmark_get_by_id(&mut self, bookmark_id: BookmarkId) -> Result<Bookmark>;

    /// paginate visible bookmarks in a repo
    async fn bookmark_list(
        &mut self,
        repo_id: RepoId,
        viewer_id: UserId,
        filter: BookmarkListParams,
        pagination: PaginationQuery<BookmarkId>,
    ) -> Result<PaginationResponse<Bookmark>>;

    /// update editable metadata, visibility, or entrypoint on a bookmark
    async fn bookmark_update(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        patch: BookmarkPatch,
    ) -> Result<Bookmark>;

    /// transition a bookmark's lifecycle state
    async fn bookmark_set_state(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        state: BookmarkState,
    ) -> Result<Bookmark>;

    /// advance a bookmark's head_id to a newer change
    async fn bookmark_advance_head(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        head_id: ChangeId,
    ) -> Result<Bookmark>;

    /// attach or detach a discussion thread on a bookmark
    async fn bookmark_set_thread_id(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        thread_id: Option<ChannelId>,
    ) -> Result<Bookmark>;

    /// soft-delete a bookmark, clear child parent_id references, and freeze its documents
    async fn bookmark_delete(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<Vec<DocumentId>>;

    /// list head_ids of visible pinned bookmarks in a repo for `by_tag` history splitting
    async fn bookmark_pinned_change_ids(
        &mut self,
        repo_id: RepoId,
        viewer_id: UserId,
    ) -> Result<Vec<ChangeId>>;

    /// list all working file inodes in a bookmark
    async fn file_list(&mut self, bookmark_id: BookmarkId) -> Result<Vec<DbRepoFile>>;

    /// fetch a working file inode by id
    async fn file_get(&mut self, bookmark_id: BookmarkId, file_id: FileId) -> Result<DbRepoFile>;

    /// insert a new file inode into a bookmark
    async fn file_create(&mut self, file: DbRepoFile) -> Result<DbRepoFile>;

    /// move, rename, or replace content on a file inode
    ///
    /// rejects parent moves that would introduce a cycle with `ErrorCode::FileCycle`.
    async fn file_update(
        &mut self,
        bookmark_id: BookmarkId,
        file_id: FileId,
        update: DbFileUpdate,
    ) -> Result<DbRepoFile>;

    /// delete a file inode and all descendants, freezing any removed documents
    async fn file_delete(
        &mut self,
        bookmark_id: BookmarkId,
        file_id: FileId,
    ) -> Result<Vec<DocumentId>>;

    /// create an immutable change with its parent links and frozen file tree
    async fn change_create(&mut self, create: DbChangeCreate) -> Result<Change>;

    /// fetch an immutable change scoped to a repo
    async fn change_get(&mut self, repo_id: RepoId, change_id: ChangeId) -> Result<Change>;

    /// check whether `change_id` is visible to `user_id` (reachable from a non-deleted
    /// public or user-owned bookmark, or referenced by an active redex deploy)
    async fn change_is_visible_to_user(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
        user_id: UserId,
    ) -> Result<bool>;

    /// list all frozen file entries in a change
    async fn change_files(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
    ) -> Result<Vec<DbChangeFile>>;

    /// fetch a single frozen file entry in a change
    async fn change_file_get(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
        file_id: FileId,
    ) -> Result<DbChangeFile>;

    /// paginate raw changes reachable from `head_id`
    async fn change_list(
        &mut self,
        repo_id: RepoId,
        head_id: ChangeId,
        file_id: Option<FileId>,
        sources: &[ChangeSource],
        pagination: PaginationQuery<ChangeId>,
    ) -> Result<PaginationResponse<Change>>;

    /// fetch a window of ancestor changes reachable from `head_id` newest-first
    async fn change_ancestors(
        &mut self,
        repo_id: RepoId,
        head_id: ChangeId,
        file_id: Option<FileId>,
        sources: &[ChangeSource],
        before_change_id: Option<ChangeId>,
        limit: u32,
    ) -> Result<Vec<Change>>;

    /// compute the lowest common ancestor of two changes in a repo
    async fn change_lca(
        &mut self,
        repo_id: RepoId,
        a: ChangeId,
        b: ChangeId,
    ) -> Result<Option<ChangeId>>;

    /// fetch a window of default-bookmark changes across all non-draft documents in a wiki
    async fn wiki_changes(
        &mut self,
        wiki_id: ChannelId,
        sources: &[ChangeSource],
        before_change_id: Option<ChangeId>,
        limit: u32,
    ) -> Result<Vec<Change>>;

    /// list public pinned bookmark head_ids across all non-draft documents in a wiki
    async fn wiki_pinned_change_ids(&mut self, wiki_id: ChannelId) -> Result<Vec<ChangeId>>;
}

#[async_trait]
pub trait DataPush {
    async fn push_insert(&mut self, push: PushData) -> Result<()>;
    async fn push_get(&mut self, session_id: SessionId) -> Result<PushData>;
    async fn push_delete(&mut self, session_id: SessionId) -> Result<()>;
    async fn push_list_for_user(&mut self, user_id: UserId) -> Result<Vec<PushData>>;
    async fn push_delete_for_user(&mut self, user_id: UserId) -> Result<()>;
}

#[async_trait]
pub trait DataRoomTemplate {
    async fn room_template_create(
        &mut self,
        creator_id: UserId,
        snapshot: serde_json::Value,
        create: RoomTemplateCreate,
    ) -> Result<DbRoomTemplate>;
    async fn room_template_get(&mut self, code: RoomTemplateCode) -> Result<DbRoomTemplate>;
    async fn room_template_list(
        &mut self,
        creator_id: UserId,
        pagination: PaginationQuery<RoomTemplateCode>,
    ) -> Result<PaginationResponse<DbRoomTemplate>>;
    async fn room_template_update(
        &mut self,
        code: RoomTemplateCode,
        patch: RoomTemplatePatch,
    ) -> Result<DbRoomTemplate>;
    async fn room_template_update_snapshot(
        &mut self,
        code: RoomTemplateCode,
        snapshot: serde_json::Value,
    ) -> Result<DbRoomTemplate>;
    async fn room_template_mark_dirty(&mut self, source_room_id: RoomId) -> Result<()>;
    async fn room_template_delete(&mut self, code: RoomTemplateCode) -> Result<()>;
}

#[async_trait]
pub trait DataHarvest {
    async fn harvest_put(&mut self, harvest: &Harvest) -> Result<()>;
    async fn harvest_get(&mut self, harvest_id: HarvestId) -> Result<Option<Harvest>>;
    async fn harvest_get_user(&mut self, user_id: UserId) -> Result<Option<Harvest>>;
    async fn harvest_get_room(&mut self, room_id: RoomId) -> Result<Option<Harvest>>;
    async fn harvest_claim(&mut self) -> Result<Option<Harvest>>;
    /// delete a harvest record
    async fn harvest_delete(&mut self, harvest_id: HarvestId) -> Result<()>;
    /// list all expired harvests
    ///
    /// completed: past `expires_at`; failed/cancelled: older than 2 weeks
    async fn harvest_gc(&mut self, now: Time) -> Result<Vec<Harvest>>;
}

// TODO: impl this trait
// trait DataServer {
//     async fn server_put(&mut self, hostname: Hostname, data: ServerData) -> Result<()>;
//     async fn server_delete(&mut self, hostname: Hostname) -> Result<()>;
//     async fn server_get(&mut self, hostname: Hostname) -> Result<ServerData>;
//     // probably need some way to list servers
// }

// #[async_trait]
// pub trait DataQueue {
//     async fn queue_insert(
//         &mut self,
//     ) -> Result<Uuid>;
//     async fn queue_claim(&mut self) -> Result<Option<DbEmailQueue>>;
//     async fn queue_finish(&mut self, id: Uuid) -> Result<()>;
//     async fn queue_fail(&mut self, error_message: String, id: Uuid) -> Result<()>;
// }
