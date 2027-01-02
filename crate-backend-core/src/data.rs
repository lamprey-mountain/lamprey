use async_trait::async_trait;
use common::v1::types::ack::AckBulkItem;
use common::v1::types::federation::Hostname;
use common::v1::types::redex::{
    Deploy, Eval, EvalInputSummary, EvalLogEntry, EvalOutcome, Redex, RedexFormat, RedexHandler,
    RedexMetadata, RedexStatus,
};
use common::v1::types::{
    ApplicationId, AuditLogEntry, AuditLogEntryId, AuditLogFilter, AutomodRuleId, CalendarEventId,
    Channel, ChannelId, EmojiId, InviteCode, InviteDeleteBulkItem, InvitePatch, InviteWithMetadata,
    MediaId, MessageId, MessageVerId, NotificationId, PaginationQuery, PaginationResponse,
    Permission, PermissionOverwriteType, Relationship, RelationshipPatch, RelationshipWithUserId,
    RoleId, RoomBan, RoomId, RoomMember, RoomMemberOrigin, RoomMemberPut, RoomMemberUpdate,
    SearchDlqId, TagId, ThreadMember, ThreadMemberCreate, UserId, WebhookId,
    application::{Application, Connection, Scopes},
    automod::{AutomodRule, AutomodRuleCreate, AutomodRuleUpdate},
    calendar::{
        CalendarEvent, CalendarEventCreate, CalendarEventListQuery, CalendarEventUpdate,
        CalendarOverwrite, CalendarParticipant, CalendarParticipantQuery,
    },
    email::{EmailAddr, EmailInfo, EmailInfoPatch},
    emoji::{EmojiCustom, EmojiCustomCreate, EmojiCustomPatch},
    notifications::{Notification, NotificationFlush, NotificationMarkRead, NotificationQuery},
    preferences::{PreferencesChannel, PreferencesGlobal, PreferencesRoom, PreferencesUser},
    reaction::{ReactionKeyParam, ReactionListItem},
    room_analytics::{
        AnalyticsChannel, AnalyticsChannelParams, AnalyticsInvites, AnalyticsMembersCount,
        AnalyticsMembersJoin, AnalyticsMembersLeave, AnalyticsOverview, AnalyticsParams,
    },
    tag::{Tag, TagCreate, TagPatch},
    util::Time,
    webhook::{Webhook, WebhookCreate, WebhookUpdate},
};
use common::v1::types::{DeployId, EvalId, RedexId, RepoId};
use std::collections::HashMap;
use uuid::Uuid;

use crate::types::data::{SearchReindexQueue, SearchReindexQueueTarget};
use crate::{Result, config::ConfigInternal, types::admin::AdminCollectGarbageMode};

/// a reaction a user has sent
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReactionSent {
    pub message_id: MessageId,
    pub channel_id: ChannelId,
    /// the reaction key
    pub key: String,
    pub user_id: UserId,
    pub created_at: Time,
}

#[async_trait]
pub trait DataRoleMember {
    async fn role_member_put(
        &mut self,
        room_id: RoomId,
        user_id: UserId,
        role_id: RoleId,
    ) -> Result<()>;
    async fn role_member_delete(
        &mut self,
        room_id: RoomId,
        user_id: UserId,
        role_id: RoleId,
    ) -> Result<()>;
    async fn role_member_list(
        &mut self,
        role_id: RoleId,
        paginate: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RoomMember>>;
    async fn role_member_count(&mut self, room_id: RoomId, role_id: RoleId) -> Result<u64>;
    async fn role_member_bulk_edit(
        &mut self,
        room_id: RoomId,
        role_id: RoleId,
        apply_user_ids: &[UserId],
        remove_user_ids: &[UserId],
    ) -> Result<()>;
}

#[async_trait]
pub trait DataRoomAnalytics {
    async fn room_analytics_members_count(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
    ) -> Result<Vec<AnalyticsMembersCount>>;

    async fn room_analytics_members_join(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
    ) -> Result<Vec<AnalyticsMembersJoin>>;

    async fn room_analytics_members_leave(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
    ) -> Result<Vec<AnalyticsMembersLeave>>;

    async fn room_analytics_channels(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
        q2: AnalyticsChannelParams,
    ) -> Result<Vec<AnalyticsChannel>>;

    async fn room_analytics_overview(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
    ) -> Result<Vec<AnalyticsOverview>>;

    async fn room_analytics_invites(
        &mut self,
        room_id: RoomId,
        q: AnalyticsParams,
    ) -> Result<Vec<AnalyticsInvites>>;

    async fn room_analytics_snapshot_all(&mut self) -> Result<()>;
    async fn room_analytics_get_last_snapshot_ts(
        &mut self,
    ) -> Result<Option<time::PrimitiveDateTime>>;
}

#[async_trait]
pub trait DataWebhook {
    async fn webhook_create(
        &mut self,
        channel_id: ChannelId,
        creator_id: UserId,
        create: WebhookCreate,
    ) -> Result<Webhook>;
    async fn webhook_get(&mut self, webhook_id: WebhookId) -> Result<Webhook>;
    async fn webhook_get_with_token(
        &mut self,
        webhook_id: WebhookId,
        token: &str,
    ) -> Result<Webhook>;
    async fn webhook_list_channel(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<WebhookId>,
    ) -> Result<PaginationResponse<Webhook>>;
    async fn webhook_list_room(
        &mut self,
        room_id: RoomId,
        pagination: PaginationQuery<WebhookId>,
    ) -> Result<PaginationResponse<Webhook>>;
    async fn webhook_update(
        &mut self,
        webhook_id: WebhookId,
        patch: WebhookUpdate,
    ) -> Result<Webhook>;
    async fn webhook_update_with_token(
        &mut self,
        webhook_id: WebhookId,
        token: &str,
        patch: WebhookUpdate,
    ) -> Result<Webhook>;
    async fn webhook_delete(&mut self, webhook_id: WebhookId) -> Result<()>;
    async fn webhook_delete_with_token(&mut self, webhook_id: WebhookId, token: &str)
    -> Result<()>;
}

#[async_trait]
pub trait DataAutomod {
    async fn automod_rule_create(
        &mut self,
        room_id: RoomId,
        create: AutomodRuleCreate,
    ) -> Result<AutomodRule>;
    async fn automod_rule_get(&mut self, rule_id: AutomodRuleId) -> Result<AutomodRule>;
    async fn automod_rule_update(
        &mut self,
        rule_id: AutomodRuleId,
        update: AutomodRuleUpdate,
    ) -> Result<AutomodRule>;
    async fn automod_rule_delete(&mut self, rule_id: AutomodRuleId) -> Result<()>;
    async fn automod_rule_list(&mut self, room_id: RoomId) -> Result<Vec<AutomodRule>>;
}

#[async_trait]
pub trait DataRoomMember {
    async fn room_member_put(
        &mut self,
        room_id: RoomId,
        user_id: UserId,
        origin: Option<RoomMemberOrigin>,
        put: RoomMemberPut,
    ) -> Result<()>;
    async fn room_member_patch(
        &mut self,
        room_id: RoomId,
        user_id: UserId,
        patch: RoomMemberUpdate,
    ) -> Result<()>;
    async fn room_member_set_quarantined(
        &mut self,
        room_id: RoomId,
        user_id: UserId,
        quarantined: bool,
    ) -> Result<()>;

    /// soft delete a room member
    async fn room_member_leave(&mut self, room_id: RoomId, user_id: UserId) -> Result<()>;

    // NOTE: this is unused. consider removing it?
    // i might want some kind of way to prune room members
    async fn room_member_delete(&mut self, room_id: RoomId, user_id: UserId) -> Result<()>;

    async fn room_member_get(&mut self, room_id: RoomId, user_id: UserId) -> Result<RoomMember>;
    async fn room_member_get_many(
        &mut self,
        room_id: RoomId,
        user_ids: &[UserId],
    ) -> Result<Vec<RoomMember>>;
    async fn room_member_get_many_for_user(
        &mut self,
        user_id: UserId,
        room_ids: &[RoomId],
    ) -> Result<Vec<RoomMember>>;
    async fn room_member_list(
        &mut self,
        room_id: RoomId,
        paginate: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RoomMember>>;

    async fn room_member_list_all(&mut self, room_id: RoomId) -> Result<Vec<RoomMember>>;

    async fn room_ban_create(
        &mut self,
        room_id: RoomId,
        ban_id: UserId,
        reason: Option<String>,
        expires_at: Option<Time>,
    ) -> Result<()>;
    async fn room_ban_delete(&mut self, room_id: RoomId, ban_id: UserId) -> Result<()>;
    async fn room_ban_get(&mut self, room_id: RoomId, ban_id: UserId) -> Result<RoomBan>;
    async fn room_ban_list(
        &mut self,
        room_id: RoomId,
        paginate: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RoomBan>>;
    async fn room_ban_search(
        &mut self,
        room_id: RoomId,
        query: String,
        paginate: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RoomBan>>;
    async fn room_ban_create_bulk(
        &mut self,
        room_id: RoomId,
        ban_ids: &[UserId],
        reason: Option<String>,
        expires_at: Option<Time>,
    ) -> Result<()>;

    async fn room_bot_list(
        &mut self,
        room_id: RoomId,
        paginate: PaginationQuery<ApplicationId>,
    ) -> Result<PaginationResponse<ApplicationId>>;
}

#[async_trait]
pub trait DataTag {
    async fn tag_create(&mut self, forum_channel_id: ChannelId, create: TagCreate) -> Result<Tag>;
    async fn tag_update(&mut self, tag_id: TagId, patch: TagPatch) -> Result<Tag>;
    async fn tag_delete(&mut self, tag_id: TagId) -> Result<()>;
    async fn tag_get(&mut self, tag_id: TagId) -> Result<Tag>;
    async fn tag_get_for_room(&mut self, room_id: RoomId, tag_ids: &[TagId]) -> Result<Vec<Tag>>;
    async fn tag_get_many(&mut self, channel_id: ChannelId, tag_ids: &[TagId]) -> Result<Vec<Tag>>;
    async fn tag_get_forum_id(&mut self, tag_id: TagId) -> Result<ChannelId>;
    async fn tag_search(
        &mut self,
        forum_channel_id: ChannelId,
        query: String,
        archived: Option<bool>,
        pagination: PaginationQuery<TagId>,
    ) -> Result<PaginationResponse<Tag>>;
    async fn tag_list(
        &mut self,
        forum_channel_id: ChannelId,
        archived: Option<bool>,
        pagination: PaginationQuery<TagId>,
    ) -> Result<PaginationResponse<Tag>>;
}

#[async_trait]
pub trait DataPermission {
    async fn permission_is_mutual(&mut self, a: UserId, b: UserId) -> Result<bool>;
    async fn permission_overwrite_upsert(
        &mut self,
        channel_id: ChannelId,
        overwrite_id: Uuid,
        ty: PermissionOverwriteType,
        allow: Vec<Permission>,
        deny: Vec<Permission>,
    ) -> Result<()>;
    async fn permission_overwrite_delete(
        &mut self,
        channel_id: ChannelId,
        overwrite_id: Uuid,
    ) -> Result<()>;

    /// Check if target user allows DMs from source user (via global or any shared room)
    async fn permission_allows_dm_from_user(
        &mut self,
        source_user_id: UserId,
        target_user_id: UserId,
    ) -> Result<bool>;

    /// Check if target user allows friend requests from source user (via global or any shared room)
    async fn permission_allows_friend_request_from_user(
        &mut self,
        source_user_id: UserId,
        target_user_id: UserId,
    ) -> Result<bool>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DbReadState {
    pub last_read_id: Option<MessageId>,
    pub last_read_at: Option<Time>,
    pub mention_count: u64,
    pub unread: bool,
    pub pins_read_at: Option<Time>,
}

#[async_trait]
pub trait DataUnread {
    /// apply a batch of acks for a user
    async fn unread_ack_bulk(&mut self, user_id: UserId, acks: &[AckBulkItem]) -> Result<()>;

    /// get a user's read state for a channel
    async fn unread_read_state_get(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
    ) -> Result<Option<DbReadState>>;

    /// apply a batch of read states for a user
    async fn unread_read_state_put(
        &mut self,
        user_id: UserId,
        states: &[(ChannelId, DbReadState)],
    ) -> Result<()>;

    /// get when a user last read each channel's pins
    async fn unread_pins_read_at_many(
        &mut self,
        user_id: UserId,
        channel_ids: &[ChannelId],
    ) -> Result<HashMap<ChannelId, Option<Time>>>;

    /// get the last message in every channel in a room
    async fn unread_room_last_messages(
        &mut self,
        room_id: RoomId,
    ) -> Result<Vec<(ChannelId, MessageId)>>;
}

#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct InstanceMetrics {
    pub user_count_total: i64,
    pub user_count_guest: i64,
    pub user_count_registered: i64,
    pub user_count_bot: i64,
    pub user_count_webhook: i64,
    pub user_count_puppet: i64,
    pub user_count_puppet_bot: i64,
    pub room_count_total: i64,
    pub room_count_private: i64,
    pub room_count_public: i64,
    pub channel_count_total: i64,
    pub channel_count_text: i64,
    pub channel_count_voice: i64,
    pub channel_count_broadcast: i64,
    pub channel_count_calendar: i64,
    pub channel_count_thread_public: i64,
    pub channel_count_thread_private: i64,
    pub channel_count_dm: i64,
    pub channel_count_gdm: i64,
}

#[async_trait]
pub trait DataMetrics {
    async fn get_metrics(&mut self) -> Result<InstanceMetrics>;
}

#[async_trait]
pub trait DataInvite {
    async fn invite_get(&mut self, code: InviteCode) -> Result<InviteWithMetadata>;
    async fn invite_get_remote(
        &mut self,
        hostname: &Hostname,
        origin_code: &InviteCode,
    ) -> Result<InviteWithMetadata>;
    async fn invite_delete(&mut self, code: InviteCode) -> Result<()>;
    async fn invite_delete_room(&mut self, room_id: RoomId) -> Result<Vec<InviteDeleteBulkItem>>;
    async fn invite_delete_channel(
        &mut self,
        channel_id: ChannelId,
    ) -> Result<Vec<InviteDeleteBulkItem>>;
    async fn invite_delete_user(&mut self, user_id: UserId) -> Result<Vec<InviteDeleteBulkItem>>;

    async fn invite_insert_room(
        &mut self,
        room_id: RoomId,
        creator_id: UserId,
        code: InviteCode,
        expires_at: Option<Time>,
        max_uses: Option<u16>,
        role_ids: &[RoleId],
    ) -> Result<()>;
    async fn invite_list_room(
        &mut self,
        room_id: RoomId,
        paginate: PaginationQuery<InviteCode>,
    ) -> Result<PaginationResponse<InviteWithMetadata>>;

    async fn invite_insert_server(
        &mut self,
        creator_id: UserId,
        code: InviteCode,
        expires_at: Option<Time>,
        max_uses: Option<u16>,
    ) -> Result<()>;
    async fn invite_list_server(
        &mut self,
        paginate: PaginationQuery<InviteCode>,
    ) -> Result<PaginationResponse<InviteWithMetadata>>;

    async fn invite_list_server_by_creator(
        &mut self,
        creator_id: UserId,
        paginate: PaginationQuery<InviteCode>,
    ) -> Result<PaginationResponse<InviteWithMetadata>>;

    async fn invite_insert_user(
        &mut self,
        user_id: UserId,
        creator_id: UserId,
        code: InviteCode,
        expires_at: Option<Time>,
        max_uses: Option<u16>,
    ) -> Result<()>;
    async fn invite_list_user(
        &mut self,
        user_id: UserId,
        paginate: PaginationQuery<InviteCode>,
    ) -> Result<PaginationResponse<InviteWithMetadata>>;

    async fn invite_insert_channel(
        &mut self,
        channel_id: ChannelId,
        creator_id: UserId,
        code: InviteCode,
        expires_at: Option<Time>,
        max_uses: Option<u16>,
        role_ids: &[RoleId],
    ) -> Result<()>;
    async fn invite_list_channel(
        &mut self,
        channel_id: ChannelId,
        paginate: PaginationQuery<InviteCode>,
    ) -> Result<PaginationResponse<InviteWithMetadata>>;

    async fn invite_incr_use(&mut self, code: InviteCode) -> Result<()>;
    async fn invite_update(
        &mut self,
        code: InviteCode,
        patch: InvitePatch,
    ) -> Result<InviteWithMetadata>;
}

#[async_trait]
pub trait DataSearchQueue {
    /// create a new reindex queue or update the checkpoint for an existing one
    async fn search_reindex_queue_upsert(
        &mut self,
        target: SearchReindexQueueTarget,
        last_id: Option<Uuid>,
    ) -> Result<()>;

    /// delete a finished queue
    async fn search_reindex_queue_delete(&mut self, target: SearchReindexQueueTarget)
    -> Result<()>;

    /// look for new queues that need to be to reindexed
    async fn search_reindex_queue_poll(&mut self, limit: u32) -> Result<Vec<SearchReindexQueue>>;

    /// delete all queue entries
    async fn search_reindex_queue_clear(&mut self) -> Result<()>;

    // bulk queue updates
    async fn search_reindex_queue_reset_all_messages(&mut self) -> Result<()>;
    async fn search_reindex_queue_reset_all_audit_logs(&mut self) -> Result<()>;
    async fn search_reindex_queue_reset_all_room_members(&mut self) -> Result<()>;
    async fn search_reindex_queue_reset_room(&mut self, room_id: RoomId) -> Result<()>;

    // dead letter queue stuff
    async fn search_ingestion_dlq_insert(
        &mut self,
        entity_id: Uuid,
        entity_type: &str,
        error_message: &str,
    ) -> Result<()>;
    async fn search_ingestion_dlq_list(
        &mut self,
        pagination: PaginationQuery<SearchDlqId>,
    ) -> Result<PaginationResponse<crate::types::admin::DlqEntry>>;
    async fn search_ingestion_dlq_delete(&mut self, id: SearchDlqId) -> Result<()>;
}

#[async_trait]
pub trait DataAuditLogs {
    async fn audit_logs_room_fetch(
        &mut self,
        room_id: RoomId,
        paginate: PaginationQuery<AuditLogEntryId>,
        filter: AuditLogFilter,
    ) -> Result<PaginationResponse<AuditLogEntry>>;
    async fn audit_logs_room_append(&mut self, entry: AuditLogEntry) -> Result<()>;
    async fn audit_logs_get(&mut self, id: AuditLogEntryId) -> Result<AuditLogEntry>;
    async fn audit_logs_list_indexed(
        &mut self,
        last_id: Option<AuditLogEntryId>,
        limit: u32,
    ) -> Result<Vec<AuditLogEntry>>;
}

#[async_trait]
pub trait DataThreadMember {
    /// is a no-op if membership won't change
    async fn thread_member_put(
        &mut self,
        thread_id: ChannelId,
        user_id: UserId,
        put: ThreadMemberCreate,
    ) -> Result<()>;
    async fn thread_member_put_bulk(
        &mut self,
        thread_id: ChannelId,
        user_ids: &[UserId],
    ) -> Result<()>;
    async fn thread_member_leave(&mut self, thread_id: ChannelId, user_id: UserId) -> Result<()>;
    async fn thread_member_delete(&mut self, thread_id: ChannelId, user_id: UserId) -> Result<()>;
    async fn thread_member_get(
        &mut self,
        thread_id: ChannelId,
        user_id: UserId,
    ) -> Result<ThreadMember>;
    async fn thread_member_get_many(
        &mut self,
        thread_id: ChannelId,
        user_ids: &[UserId],
    ) -> Result<Vec<ThreadMember>>;
    async fn thread_member_get_many_for_user(
        &mut self,
        user_id: UserId,
        thread_ids: &[ChannelId],
    ) -> Result<Vec<ThreadMember>>;
    async fn thread_member_list(
        &mut self,
        thread_id: ChannelId,
        paginate: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<ThreadMember>>;
    async fn thread_member_list_all(&mut self, thread_id: ChannelId) -> Result<Vec<ThreadMember>>;

    /// Joined user ids grouped by thread, for bulk presence counts.
    async fn thread_joined_users(
        &mut self,
        channel_ids: &[ChannelId],
    ) -> Result<Vec<(ChannelId, UserId)>>;

    /// fetch thread member object for all of these threads
    async fn thread_member_bulk_fetch(
        &mut self,
        user_id: UserId,
        thread_ids: &[ChannelId],
    ) -> Result<Vec<(ChannelId, ThreadMember)>>;
}

#[async_trait]
pub trait DataThread {
    // returns all public threads and private threads the user is in by default. include_all should return all threads and should be set for thread moderators.
    async fn thread_list_active(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: ChannelId,
        include_all: bool,
    ) -> Result<PaginationResponse<Channel>>;
    async fn thread_list_archived(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: ChannelId,
        include_all: bool,
    ) -> Result<PaginationResponse<Channel>>;
    async fn thread_list_removed(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: ChannelId,
        include_all: bool,
    ) -> Result<PaginationResponse<Channel>>;

    /// archive threads that have been inactive beyond their auto-archive duration
    async fn thread_auto_archive(&mut self) -> Result<Vec<ChannelId>>;

    /// list all active threads in a room
    async fn thread_all_active_room(&mut self, room_id: RoomId) -> Result<Vec<Channel>>;
}

#[async_trait]
pub trait DataUserRelationship {
    async fn user_relationship_put(
        &mut self,
        user_id: UserId,
        other_id: UserId,
        rel: Relationship,
    ) -> Result<()>;
    async fn user_relationship_edit(
        &mut self,
        user_id: UserId,
        other_id: UserId,
        patch: RelationshipPatch,
    ) -> Result<()>;
    async fn user_relationship_delete(&mut self, user_id: UserId, other_id: UserId) -> Result<()>;
    async fn user_relationship_get(
        &mut self,
        user_id: UserId,
        other_id: UserId,
    ) -> Result<Option<Relationship>>;

    /// paginate users who have relationship Block
    async fn user_relationship_list_blocked(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RelationshipWithUserId>>;

    /// paginate users who have relationship Friend
    async fn user_relationship_list_friends(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RelationshipWithUserId>>;

    /// paginate users who have relationship Incoming or Outgoing
    async fn user_relationship_list_pending(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RelationshipWithUserId>>;

    /// paginate users who are currently ignored
    async fn user_relationship_list_ignored(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RelationshipWithUserId>>;

    /// check if two users share a room (both are members)
    async fn user_shares_room(&mut self, user_a: UserId, user_b: UserId) -> Result<bool>;

    /// get shared room IDs between two users (both are members)
    async fn user_shared_rooms(&mut self, user_a: UserId, user_b: UserId) -> Result<Vec<RoomId>>;

    /// check if two users have at least one mutual friend
    async fn user_has_mutual_friend(&mut self, user_a: UserId, user_b: UserId) -> Result<bool>;
}

#[async_trait]
pub trait DataPreferences {
    async fn preferences_set(&mut self, user_id: UserId, config: &PreferencesGlobal) -> Result<()>;
    async fn preferences_get(&mut self, user_id: UserId) -> Result<PreferencesGlobal>;
    async fn preferences_room_set(
        &mut self,
        user_id: UserId,
        room_id: RoomId,
        config: &PreferencesRoom,
    ) -> Result<()>;
    async fn preferences_room_get(
        &mut self,
        user_id: UserId,
        room_id: RoomId,
    ) -> Result<PreferencesRoom>;
    async fn preferences_room_get_many(
        &mut self,
        user_id: UserId,
        room_ids: &[RoomId],
    ) -> Result<HashMap<RoomId, PreferencesRoom>>;
    async fn preferences_channel_set(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
        config: &PreferencesChannel,
    ) -> Result<()>;
    async fn preferences_channel_get(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
    ) -> Result<PreferencesChannel>;
    async fn preferences_channel_get_many(
        &mut self,
        user_id: UserId,
        channel_ids: &[ChannelId],
    ) -> Result<HashMap<ChannelId, PreferencesChannel>>;
    async fn preferences_user_set(
        &mut self,
        user_id: UserId,
        other_id: UserId,
        config: &PreferencesUser,
    ) -> Result<()>;
    async fn preferences_user_get(
        &mut self,
        user_id: UserId,
        other_id: UserId,
    ) -> Result<PreferencesUser>;
}

#[async_trait]
pub trait DataReaction {
    async fn reaction_put(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
        message_id: MessageId,
        key: ReactionKeyParam,
    ) -> Result<()>;
    async fn reaction_list(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
        key: ReactionKeyParam,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<ReactionListItem>>;
    async fn reaction_delete(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
        message_id: MessageId,
        key: ReactionKeyParam,
    ) -> Result<()>;
    async fn reaction_delete_key(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
        key: ReactionKeyParam,
    ) -> Result<()>;
    async fn reaction_delete_all(
        &mut self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<()>;
    // TODO: make this return type less terrible
    async fn reaction_fetch_all(
        &mut self,
        user_id: UserId,
        messages: &[MessageId],
    ) -> Result<Vec<(MessageId, Vec<(ReactionKeyParam, u64, bool)>)>>;
    /// list all reactions a user has sent, paginated by (message_id, key)
    async fn reaction_list_by_author(
        &mut self,
        user_id: UserId,
        after: Option<(MessageId, String)>,
        limit: u16,
    ) -> Result<Vec<ReactionSent>>;
    /// list all reactions on the given messages, paginated by (message_id, key, user_id)
    async fn reaction_list_many(
        &mut self,
        channel_id: ChannelId,
        messages: &[MessageId],
        after: Option<(MessageId, String, UserId)>,
        limit: u16,
    ) -> Result<Vec<ReactionSent>>;
}

/// Authentication-only projection. Never include the verifier in an API model.
pub struct DbOauthClient {
    pub id: ApplicationId,
    pub name: String,
    pub oauth_confidential: bool,
    pub oauth_secret_hash: Option<Vec<u8>>,
}

#[async_trait]
pub trait DataApplication {
    async fn application_insert(&mut self, data: Application) -> Result<()>;
    async fn application_update(&mut self, data: Application) -> Result<()>;
    async fn application_delete(&mut self, id: ApplicationId) -> Result<()>;
    async fn application_get(&mut self, id: ApplicationId) -> Result<Application>;
    async fn application_list(
        &mut self,
        owner_id: UserId,
        q: PaginationQuery<ApplicationId>,
    ) -> Result<PaginationResponse<Application>>;

    async fn application_oauth_client(&mut self, id: ApplicationId) -> Result<DbOauthClient>;
    async fn application_set_oauth_secret_hash(
        &mut self,
        id: ApplicationId,
        hash: &[u8; 32],
    ) -> Result<()>;

    /// record that an oauth token was issued for this application
    async fn application_oauth_token_issued(&mut self, id: ApplicationId) -> Result<()>;

    /// soft delete dynamically registered clients that have expired
    ///
    /// returns the ids of the applications that were marked as deleted.
    async fn application_gc_dynamic(&mut self, now: Time) -> Result<Vec<ApplicationId>>;
}

#[async_trait]
pub trait DataConnection {
    async fn connection_create(
        &mut self,
        user_id: UserId,
        application_id: ApplicationId,
        scopes: Scopes,
    ) -> Result<()>;
    async fn connection_get(
        &mut self,
        user_id: UserId,
        application_id: ApplicationId,
    ) -> Result<Connection>;
    async fn connection_list(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<ApplicationId>,
    ) -> Result<PaginationResponse<Connection>>;
    async fn connection_delete(
        &mut self,
        user_id: UserId,
        application_id: ApplicationId,
    ) -> Result<()>;
}

#[async_trait]
pub trait DataEmoji {
    async fn emoji_create(
        &mut self,
        creator_id: UserId,
        room_id: RoomId,
        create: EmojiCustomCreate,
    ) -> Result<EmojiCustom>;
    async fn emoji_get(&mut self, emoji_id: EmojiId) -> Result<EmojiCustom>;
    async fn emoji_get_many(&mut self, emoji_ids: &[EmojiId]) -> Result<Vec<EmojiCustom>>;
    async fn emoji_list(
        &mut self,
        room_id: RoomId,
        pagination: PaginationQuery<EmojiId>,
    ) -> Result<PaginationResponse<EmojiCustom>>;
    async fn emoji_update(&mut self, emoji_id: EmojiId, patch: EmojiCustomPatch) -> Result<()>;
    async fn emoji_delete(&mut self, emoji_id: EmojiId) -> Result<()>;
    async fn emoji_search(
        &mut self,
        user_id: UserId,
        query: String,
        pagination: PaginationQuery<EmojiId>,
    ) -> Result<PaginationResponse<EmojiCustom>>;
}

#[async_trait]
pub trait DataUserEmail {
    async fn user_email_add(
        &mut self,
        user_id: UserId,
        email: EmailInfo,
        max_user_emails: usize,
    ) -> Result<()>;
    async fn user_email_delete(&mut self, user_id: UserId, email_addr: EmailAddr) -> Result<()>;
    async fn user_email_list(&mut self, user_id: UserId) -> Result<Vec<EmailInfo>>;
    async fn user_email_lookup(&mut self, email_addr: &EmailAddr) -> Result<UserId>;

    /// check and delete a code, and update is_verified
    async fn user_email_verify_use(
        &mut self,
        user_id: UserId,
        email_addr: EmailAddr,
        code: String,
    ) -> Result<()>;

    /// create a code and update last_updated_at
    async fn user_email_verify_create(
        &mut self,
        user_id: UserId,
        email_addr: EmailAddr,
    ) -> Result<String>;

    async fn user_email_update(
        &mut self,
        user_id: UserId,
        email_addr: EmailAddr,
        patch: EmailInfoPatch,
    ) -> Result<()>;
}

#[async_trait]
pub trait DataDm {
    /// create a dm channel between two users
    ///
    /// dm is hidden for everyone except `creator_id` until a message is sent
    async fn dm_put(
        &mut self,
        user_a_id: UserId,
        user_b_id: UserId,
        channel_id: ChannelId,
        creator_id: UserId,
    ) -> Result<()>;
    /// hide or show a dm/gdm for a single user. returns true if visibility changed.
    async fn dm_set_hidden(
        &mut self,
        user_id: UserId,
        channel_id: ChannelId,
        hidden: bool,
    ) -> Result<bool>;
    /// show a dm/gdm for all members. returns the user ids that were newly unhidden.
    async fn dm_unhide(&mut self, channel_id: ChannelId) -> Result<Vec<UserId>>;
    async fn dm_get(&mut self, user_a_id: UserId, user_b_id: UserId) -> Result<Option<ChannelId>>;
    /// IDs of non-hidden DMs and GDMs the user is still a recipient of.
    async fn dm_list_visible_ids(&mut self, user_id: UserId) -> Result<Vec<ChannelId>>;
    async fn dm_list(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<MessageVerId>,
    ) -> Result<PaginationResponse<Channel>>;
}

#[async_trait]
pub trait DataNotification {
    async fn notification_add(&mut self, user_id: UserId, notif: Notification) -> Result<()>;
    async fn notification_delete(&mut self, user_id: UserId, notif: NotificationId) -> Result<()>;
    async fn notification_list(
        &mut self,
        user_id: UserId,
        pagination: PaginationQuery<NotificationId>,
        params: NotificationQuery,
    ) -> Result<PaginationResponse<Notification>>;
    async fn notification_mark_read(
        &mut self,
        user_id: UserId,
        params: NotificationMarkRead,
    ) -> Result<()>;
    async fn notification_mark_unread(
        &mut self,
        user_id: UserId,
        params: NotificationMarkRead,
    ) -> Result<()>;
    async fn notification_flush(
        &mut self,
        user_id: UserId,
        params: NotificationFlush,
    ) -> Result<()>;
    async fn notification_get_unpushed(
        &mut self,
        limit: u32,
    ) -> Result<Vec<(UserId, Notification)>>;
    async fn notification_set_pushed(&mut self, ids: &[NotificationId]) -> Result<()>;
}

#[async_trait]
pub trait DataCalendar {
    async fn calendar_event_create(
        &mut self,
        create: CalendarEventCreate,
        channel_id: ChannelId,
        creator_id: UserId,
    ) -> Result<CalendarEvent>;
    async fn calendar_event_get(&mut self, event_id: CalendarEventId) -> Result<CalendarEvent>;
    async fn calendar_event_list(
        &mut self,
        channel_id: ChannelId,
        query: CalendarEventListQuery,
    ) -> Result<PaginationResponse<CalendarEvent>>;
    async fn calendar_event_update(
        &mut self,
        event_id: CalendarEventId,
        patch: CalendarEventUpdate,
    ) -> Result<CalendarEvent>;
    async fn calendar_event_delete(&mut self, event_id: CalendarEventId) -> Result<()>;

    // RSVP methods for the event (series)
    async fn calendar_event_rsvp_put(
        &mut self,
        event_id: CalendarEventId,
        user_id: UserId,
    ) -> Result<()>;
    async fn calendar_event_rsvp_delete(
        &mut self,
        event_id: CalendarEventId,
        user_id: UserId,
    ) -> Result<()>;
    async fn calendar_event_rsvp_get(
        &mut self,
        event_id: CalendarEventId,
        user_id: UserId,
    ) -> Result<CalendarParticipant>;
    async fn calendar_event_rsvp_list(
        &mut self,
        event_id: CalendarEventId,
        query: CalendarParticipantQuery,
    ) -> Result<Vec<CalendarParticipant>>;

    // Overwrite methods
    async fn calendar_overwrite_put(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
        put: CalendarOverwrite,
    ) -> Result<CalendarOverwrite>;
    async fn calendar_overwrite_get(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
    ) -> Result<CalendarOverwrite>;
    async fn calendar_overwrite_list(
        &mut self,
        event_id: CalendarEventId,
    ) -> Result<Vec<CalendarOverwrite>>;
    async fn calendar_overwrite_delete(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
    ) -> Result<()>;

    // TODO: rename to calendar_instance_rsvp_put
    async fn calendar_overwrite_rsvp_put(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
        user_id: UserId,
        attending: bool,
    ) -> Result<()>;
    // TODO: rename to calendar_instance_rsvp_delete
    async fn calendar_overwrite_rsvp_delete(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
        user_id: UserId,
    ) -> Result<()>;
    // TODO: rename to calendar_instance_rsvp_list
    async fn calendar_overwrite_rsvp_list(
        &mut self,
        event_id: CalendarEventId,
        seq: u64,
        query: CalendarParticipantQuery,
    ) -> Result<Vec<CalendarParticipant>>;
}

#[async_trait]
pub trait DataAdmin {
    /// garbage collect room analytics data
    ///
    /// returns rows affected
    async fn gc_room_analytics(&mut self, mode: AdminCollectGarbageMode) -> Result<u64>;

    /// garbage collect messages data
    ///
    /// returns rows affected
    async fn gc_messages(&mut self, mode: AdminCollectGarbageMode) -> Result<u64>;

    /// marks media for garbage collection
    async fn gc_media_mark(&mut self) -> Result<u64>;

    /// gets candidates for media garbage collection sweep
    async fn gc_media_get_sweep_candidates(&mut self, limit: u32) -> Result<Vec<MediaId>>;

    /// deletes media that has been swept
    async fn gc_media_delete_swept(&mut self, ids: &[MediaId]) -> Result<u64>;

    /// counts media marked for deletion
    async fn gc_media_count_deleted(&mut self) -> Result<u64>;

    /// garbage collect sessions
    ///
    /// returns rows affected
    async fn gc_sessions(&mut self, mode: AdminCollectGarbageMode) -> Result<u64>;

    /// garbage collect deleted users
    ///
    /// profile media links are removed first; media rows are intentionally left
    /// untouched and must be handled by the media gc
    ///
    /// returns rows affected
    async fn gc_users(&mut self, mode: AdminCollectGarbageMode) -> Result<u64>;

    /// garbage collect audit logs
    ///
    /// returns rows affected
    async fn gc_audit_logs(&mut self, mode: AdminCollectGarbageMode) -> Result<u64>;
}

#[async_trait]
pub trait DataConfigInternal {
    async fn config_put(&mut self, config: ConfigInternal) -> Result<()>;
    async fn config_get(&mut self) -> Result<Option<ConfigInternal>>;
}

// TODO: split into multiple traits
#[async_trait]
pub trait DataRedex {
    async fn redex_create(
        &mut self,
        redex_id: RedexId,
        shortname: &str,
        channel_id: ChannelId,
        repo_id: RepoId,
        format: RedexFormat,
        creator_id: UserId,
    ) -> Result<()>;
    async fn redex_update_format(&mut self, redex_id: RedexId, format: RedexFormat) -> Result<()>;
    async fn redex_delete(&mut self, redex_id: RedexId) -> Result<()>;
    async fn redex_get(&mut self, redex_id: RedexId) -> Result<Option<Redex>>;
    async fn redex_get_by_shortname(&mut self, shortname: &str) -> Result<Option<Redex>>;
    async fn redex_list_by_channel(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<RedexId>,
    ) -> Result<PaginationResponse<Redex>>;
    async fn redex_list_all(
        &mut self,
        pagination: PaginationQuery<RedexId>,
    ) -> Result<PaginationResponse<Redex>>;

    async fn redex_deploy_create(&mut self, deploy: &Deploy) -> Result<()>;
    async fn redex_deploy_update(
        &mut self,
        deploy_id: DeployId,
        status: RedexStatus,
        metadata: RedexMetadata,
        handlers: &[RedexHandler],
    ) -> Result<()>;
    async fn redex_deploy_delete(&mut self, redex_id: RedexId, deploy_id: DeployId) -> Result<()>;
    async fn redex_deploy_get(
        &mut self,
        redex_id: RedexId,
        deploy_id: DeployId,
    ) -> Result<Option<Deploy>>;
    async fn redex_deploy_get_latest_valid(&mut self, redex_id: RedexId) -> Result<Option<Deploy>>;
    async fn redex_deploy_list(
        &mut self,
        redex_id: RedexId,
        pagination: PaginationQuery<DeployId>,
    ) -> Result<PaginationResponse<Deploy>>;

    async fn redex_log_insert(&mut self, eval_id: EvalId, entry: &EvalLogEntry) -> Result<()>;
    async fn redex_log_insert_batch(
        &mut self,
        eval_id: EvalId,
        entries: &[EvalLogEntry],
    ) -> Result<()>;
    async fn redex_log_list(
        &mut self,
        eval_id: EvalId,
        pagination: PaginationQuery<u64>,
    ) -> Result<PaginationResponse<EvalLogEntry>>;

    async fn redex_eval_create(&mut self, eval: &Eval) -> Result<()>;
    async fn redex_eval_get(&mut self, eval_id: EvalId) -> Result<Option<Eval>>;
    async fn redex_eval_list(
        &mut self,
        redex_id: RedexId,
        pagination: PaginationQuery<EvalId>,
    ) -> Result<PaginationResponse<Eval>>;
    async fn redex_eval_mark_started(&mut self, eval_id: EvalId) -> Result<Option<Time>>;
    async fn redex_eval_finish(&mut self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool>;
    async fn redex_eval_update_input(
        &mut self,
        eval_id: EvalId,
        input: &EvalInputSummary,
    ) -> Result<()>;
}
