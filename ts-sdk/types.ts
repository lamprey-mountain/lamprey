import type { components, operations } from "./schema.d.ts";

export type Room = components["schemas"]["Room"];
export type RoomType = components["schemas"]["RoomType"];
export type RolePatch = components["schemas"]["RolePatch"];
export type Channel = Omit<components["schemas"]["Channel"], "type"> & {
	type: ChannelType;
	/** @description the user this broadcast channel belongs to */
	broadcaster_id?: string | null;
	/** @description the stream schedule, points to a calendar channel */
	schedule_id?: string | null;
	/** @description threads pinned in this channel, in display order */
	pinned_thread_ids?: string[];
};
export type ChannelType = components["schemas"]["ChannelType"] | "Scripts";
export type User = components["schemas"]["User"] & {
	/** @description relationship with current user (for UserWithRelationship endpoints) */
	relationship?: components["schemas"]["Relationship"];
};
// HACK: add local fields to schema
export type Message = components["schemas"]["Message"] & {
	/** @description mentions parsed from message content */
	mentions?: components["schemas"]["Mentions"];
	/** @description mark as local message */
	is_local?: true;
	/** @description idempotency key nonce (client-side only) */
	nonce?: string;
	/** @description lamprey components (for flumes) */
	components?: LampreyComponent[];
	/** @description blocked by automod */
	automodded?: { message: string };
};
export type MessageVersion = components["schemas"]["MessageVersion"];
export type Role = components["schemas"]["Role"];
export type Invite = components["schemas"]["Invite"];
export type InviteWithMetadata = components["schemas"]["InviteWithMetadata"];
export type Session = components["schemas"]["Session"];
export type RoomMember = components["schemas"]["RoomMember"];
export type RoomMemberSearchResponse =
	components["schemas"]["RoomMemberSearchResponse"];
export type ThreadMember = components["schemas"]["ThreadMember"];
export type ThreadList = components["schemas"]["ThreadList"];
export type Media = components["schemas"]["Media"];
export type MediaLinkType = components["schemas"]["MediaLinkType"];
export type MessageCreate = components["schemas"]["MessageCreate"];
export type PaginationResponseMessage =
	components["schemas"]["PaginationResponse_Message"];
export type AuditLogEntry = components["schemas"]["AuditLogEntry"];
export type AuditLogChange = components["schemas"]["AuditLogChange"];
export type Permission = components["schemas"]["Permission"];
export type PermissionOverwrite = components["schemas"]["PermissionOverwrite"];
export type Embed = components["schemas"]["Embed"];
export type EmojiCustom = components["schemas"]["EmojiCustom"];
export type RelationshipWithUserId =
	components["schemas"]["RelationshipWithUserId"];
export type Relationship = components["schemas"]["Relationship"] & {
	/** @description user note for relationship (client-side extension) */
	note?: string | null;
	/** @description petname for relationship (client-side extension) */
	petname?: string | null;
};
export type Ignore = components["schemas"]["Ignore"];
export type UserListFilter = components["schemas"]["UserListFilter"];
export type UserWithRelationship =
	components["schemas"]["UserWithRelationship"] & {
		/** @description relationship with current user (with client-side extensions) */
		relationship: Relationship;
	};
export type Preferences = Omit<
	components["schemas"]["PreferencesGlobal"],
	"frontend"
> & {
	frontend: components["schemas"]["PreferencesGlobalFrontend"] & {
		/** @description custom and unicode emoji reaction key params marked as favorites */
		favorite_emoji?: string[];
	};
};
export type PreferencesGlobal = components["schemas"]["PreferencesGlobal"];
export type PreferencesUser = components["schemas"]["PreferencesUser"];
export type PreferencesRoom = components["schemas"]["PreferencesRoom"];
export type PreferencesChannel = components["schemas"]["PreferencesChannel"];
export type ApplicationCreate = components["schemas"]["ApplicationCreate"];
export type ApplicationPatch = components["schemas"]["ApplicationPatch"];
export type Application = components["schemas"]["Application"] & {
	/** @description application avatar (not in canonical schema but used in frontend) */
	avatar?: components["schemas"]["Id"];
	/** @description whether this is a bot */
	bot?: boolean;
	/** @description whether this is a system application */
	system?: boolean;
	/** @description application version id */
	version_id?: components["schemas"]["Id"];
};
export type RoomMemberOrigin = components["schemas"]["RoomMemberOrigin"];
export type MessageSync = components["schemas"]["MessageSync"] | ScriptSync;
export type MessageClient = components["schemas"]["MessageClient"];
export type RoomBan = components["schemas"]["RoomBan"] & {
	/** @description room id (client-side context, not in canonical schema) */
	room_id?: components["schemas"]["Id"];
};
export type Notification = components["schemas"]["Notification"];
export type Connection = components["schemas"]["Connection"];
export type Scope = components["schemas"]["Scope"];
export type Tag = components["schemas"]["Tag"];
export type TagCreate = components["schemas"]["TagCreate"];
export type TagPatch = components["schemas"]["TagPatch"];
export type ChannelCreate = components["schemas"]["ChannelCreate"];
export type PushCreate = components["schemas"]["PushCreate"];
export type PushInfo = components["schemas"]["PushInfo"];
export type AutomodRule = components["schemas"]["AutomodRule"];
export type AutomodMatch = components["schemas"]["AutomodMatches"];
export type AutomodMatchFragment =
	components["schemas"]["AutomodMatchFragment"];
export type AutomodRuleCreate = components["schemas"]["AutomodRuleCreate"];
export type AutomodRuleUpdate = components["schemas"]["AutomodRuleUpdate"];
export type Attachment = components["schemas"]["MessageAttachment"];
export type AttachmentCreate = components["schemas"]["MessageAttachmentCreate"];
export type ReactionKey = components["schemas"]["ReactionKey"];
export type RelationshipType = components["schemas"]["RelationshipType"];
export type MemberListGroup = components["schemas"]["MemberListGroup"];
export type MemberListOp = components["schemas"]["MemberListOp"];
export type ChannelPatch = components["schemas"]["ChannelPatch"] & {
	/** @description the user this broadcast channel belongs to */
	broadcaster_id?: string | null;
	/** @description the stream schedule, points to a calendar channel */
	schedule_id?: string | null;
	/** @description threads pinned in this channel, in display order */
	pinned_thread_ids?: string[] | null;
};
export type Document = components["schemas"]["Document"];
export type DocumentKind = components["schemas"]["DocumentKind"];
export type DocumentContent = components["schemas"]["DocumentContent"];
export type DocumentContentPut = components["schemas"]["DocumentContentPut"];
export type DocumentCrdtDiffParams =
	components["schemas"]["DocumentCrdtDiffParams"];
export type DocumentMediaAttach = components["schemas"]["DocumentMediaAttach"];
export type ChannelDocument = components["schemas"]["ChannelDocument"];
export type DocumentArchived = components["schemas"]["DocumentArchived"];
export type DocumentPublished = components["schemas"]["DocumentPublished"];
export type DocumentPatch = components["schemas"]["DocumentPatch"];
export type Wiki = components["schemas"]["Wiki"];
export type WikiPatch = components["schemas"]["WikiPatch"];
export type WikiGraph = components["schemas"]["WikiGraph"];
export type WikiGraphDocument = components["schemas"]["WikiGraphDocument"];
export type WikiGraphQuery = components["schemas"]["WikiGraphQuery"];
export type SyncSubscribeDocument =
	components["schemas"]["SyncSubscribeDocument"];

export type Repo = components["schemas"]["Repo"];
export type RepoKind = components["schemas"]["RepoKind"];
export type RepoOwner = components["schemas"]["RepoOwner"];
export type RepoPatch = components["schemas"]["RepoPatch"];
export type Bookmark = components["schemas"]["Bookmark"];
export type BookmarkState = components["schemas"]["BookmarkState"];
export type BookmarkListParams = components["schemas"]["BookmarkListParams"];
export type BookmarkCreate = components["schemas"]["BookmarkCreate"];
export type BookmarkSource = components["schemas"]["BookmarkSource"];
export type BookmarkPatch = components["schemas"]["BookmarkPatch"];
export type BookmarkSync = components["schemas"]["BookmarkSync"];
export type BookmarkMerge = components["schemas"]["BookmarkMerge"];
export type BookmarkFlush = components["schemas"]["BookmarkFlush"];
export type RepoFile = components["schemas"]["File"];
export type FileContent = components["schemas"]["FileContent"];
export type FileContentCreate = components["schemas"]["FileContentCreate"];
export type FileCreate = components["schemas"]["FileCreate"];
export type FilePatch = components["schemas"]["FilePatch"];
export type Change = components["schemas"]["Change"];
export type ChangeSource = components["schemas"]["ChangeSource"];
export type ChangeDetail = components["schemas"]["ChangeDetail"];
export type ChangeFile = components["schemas"]["ChangeFile"];
export type ChangeFileContent = components["schemas"]["ChangeFileContent"];
export type ChangeGroup = components["schemas"]["ChangeGroup"];
export type ChangeListParams = components["schemas"]["ChangeListParams"];
export type HistoryParams = components["schemas"]["HistoryParams"];
export type HistoryPagination = components["schemas"]["HistoryPagination"];
export type MergeConflict = components["schemas"]["MergeConflict"];
export type MergeSide = components["schemas"]["MergeSide"];
export type MergeFileResolution = components["schemas"]["MergeFileResolution"];
export type MergeFileState = components["schemas"]["MergeFileState"];

export type DispatchRepo =
	| { type: "RepoUpdate"; repo: Repo }
	| { type: "BookmarkCreate"; bookmark: Bookmark }
	| { type: "BookmarkUpdate"; bookmark: Bookmark }
	| { type: "BookmarkDelete"; repo_id: string; bookmark_id: string }
	| { type: "FileCreate"; repo_id: string; file: RepoFile }
	| { type: "FileUpdate"; repo_id: string; file: RepoFile }
	| {
			type: "FileDelete";
			repo_id: string;
			bookmark_id: string;
			file_id: string;
	  }
	| { type: "ChangeCreate"; change: Change };
export type RepliesChildren = components["schemas"]["RepliesChildren"];
export type RepliesMessage = components["schemas"]["RepliesMessage"];
export type RepliesResponse = components["schemas"]["RepliesResponse"];
export type PaginationResponse<T = unknown> = {
	items: Array<T>;
	total: number;
	has_more: boolean;
	cursor?: string | null;
};
export type Webhook = components["schemas"]["Webhook"];
export type NotifsChannel = components["schemas"]["NotifsChannel"];
export type Time = components["schemas"]["Time"];
export type PermissionOverwriteType =
	components["schemas"]["PermissionOverwriteType"];
export type NotifsRoom = components["schemas"]["NotifsRoom"];

export type RedexId = string;
export type DeployId = string;
export type EvalId = string;
export type Redex = components["schemas"]["Redex"];
export type Deploy = components["schemas"]["Deploy"];
export type DeployCreate = components["schemas"]["DeployCreate"];
export type DeployDeleteQuery = components["schemas"]["DeployDeleteQuery"];
export type DeploySource = components["schemas"]["DeploySource"];
export type RedexStatus = components["schemas"]["RedexStatus"];
export type RedexFormat = components["schemas"]["RedexFormat"];
export type RedexCreate = components["schemas"]["RedexCreate"];
export type RedexUpdate = components["schemas"]["RedexUpdate"];
export type EvalInputSummary = components["schemas"]["EvalInputSummary"];
export type EvalCreateManual = components["schemas"]["EvalCreateManual"];
export type EvalLogEntry = components["schemas"]["EvalLogEntry"];
export type Eval = components["schemas"]["Eval"];
export type EvalStatus = components["schemas"]["EvalStatus"];

export type DispatchRedex =
	| { type: "RedexCreate"; redex: Redex }
	| { type: "RedexUpdate"; redex: Redex }
	| { type: "RedexDelete"; channel_id: string; redex_id: RedexId }
	| {
			type: "DeployCreate";
			channel_id: string;
			redex_id: RedexId;
			deploy: Deploy;
	  }
	| {
			type: "DeployUpdate";
			channel_id: string;
			redex_id: RedexId;
			deploy: Deploy;
	  }
	| {
			type: "DeployDelete";
			channel_id: string;
			redex_id: RedexId;
			deploy_id: DeployId;
	  }
	| {
			type: "EvalCreate";
			channel_id: string;
			redex_id: RedexId;
			eval: Eval;
	  }
	| {
			type: "EvalUpdate";
			channel_id: string;
			redex_id: RedexId;
			eval: Eval;
	  };

export type RedexStreamEvent =
	| { op: "Subscribed" }
	| { op: "EvalCreate"; eval: Eval }
	| { op: "EvalUpdate"; eval: Eval }
	| { op: "LogCreate"; eval_id: EvalId; entry: EvalLogEntry };

export type ScriptSync =
	| { type: "ScriptCreate"; script: Redex }
	| { type: "ScriptUpdate"; script: Redex }
	| { type: "ScriptDelete"; redex_id: RedexId; channel_id: string }
	| { type: "ScriptRunCreate"; run: Eval; channel_id: string }
	| { type: "ScriptRunUpdate"; run: Eval; channel_id: string }
	| {
			type: "ScriptLogCreate";
			entry: EvalLogEntry;
			channel_id: string;
			run_id: string;
	  }
	| DispatchRedex;

export type RoomAnalyticsChannel = components["schemas"]["AnalyticsChannel"];
export type RoomAnalyticsInvites = components["schemas"]["AnalyticsInvites"];
export type RoomAnalyticsInvitesOrigin =
	components["schemas"]["AnalyticsInvitesOrigin"];
export type RoomAnalyticsMembersCount =
	components["schemas"]["AnalyticsMembersCount"];
export type RoomAnalyticsMembersJoin =
	components["schemas"]["AnalyticsMembersJoin"];
export type RoomAnalyticsMembersLeave =
	components["schemas"]["AnalyticsMembersLeave"];
export type RoomAnalyticsOverview = components["schemas"]["AnalyticsOverview"];
export type AutomodTrigger = components["schemas"]["AutomodTrigger"];
export type AutomodAction = components["schemas"]["AutomodAction"];
export type AutomodTarget = components["schemas"]["AutomodTarget"];
export type ReactionCount = components["schemas"]["ReactionCount"];
export type InviteTarget = components["schemas"]["InviteTarget"];
export type MentionsUser = components["schemas"]["MentionsUser"];
export type MentionsChannel = components["schemas"]["MentionsChannel"];
export type MentionsRole = components["schemas"]["MentionsRole"];
export type MentionsEmoji = components["schemas"]["MentionsEmoji"];
export type ParseMentions = components["schemas"]["ParseMentions"];
export type MessageMetadata = components["schemas"]["Metadata"];
export type MediaKind = components["schemas"]["MediaKind"];
export type TrackKey = components["schemas"]["TrackKey"];
// export type TrackKey = "user" | "screen" | string;

// TODO: use openai schema for all of the types below

export type MessageSearch = {
	results: Array<string>; // MessageId[]
	messages: Array<Message>;
	users: Array<User>;
	threads: Array<Channel>;
	room_members: Array<RoomMember>;
	thread_members: Array<ThreadMember>;
	has_more: boolean;
	approximate_total: number;
};

export type OauthInfo = {
	application: Application;
	bot_user: User;
	auth_user: User;
	authorized: boolean;
};

export type Pagination<T> = {
	total: number;
	items: Array<T>;
	has_more: boolean;
	cursor?: string | null;
};

export type PaginationQuery = {
	from?: string;
	to?: string;
	limit?: number;
	dir?: "b" | "f";
};

export type MessageReady = {
	op: "Ready";
	user: User | null;
	session: Session;
	conn: string;
	seq: number;
};

export type MessageEnvelope =
	| { op: "Ping" }
	| { op: "Sync"; data: MessageSync; seq: number; nonce?: string }
	| { op: "Error"; error: string }
	| MessageReady
	| { op: "Resumed" }
	| { op: "Reconnect"; can_resume: boolean };

export type SignallingEvent = components["schemas"]["SignallingEvent"];
export type SignallingCommand = components["schemas"]["SignallingCommand"];
export type TrackMetadata = components["schemas"]["TrackMetadata"];
export type TrackMapping = components["schemas"]["TrackMapping"];
export type TrackWhisper = components["schemas"]["TrackWhisper"];
export type TrackAnnouncement = components["schemas"]["TrackAnnouncement"];
export type TrackCreate = components["schemas"]["TrackCreate"];
export type VoiceState = components["schemas"]["VoiceState"];

export type InboxListParams = {
	from?: string;
	to?: string;
	dir?: "b" | "f";
	limit?: number;
	room_id?: string[];
	channel_id?: string[];
	include_read?: boolean;
};

export type FlumeState = "Live" | "Committed" | "Autocommitted";

export type MessageFlume = {
	state: FlumeState;
};

export type FlumeCreate = {
	reply_id?: string | null;
	mentions?: ParseMentions;
	metadata?: MessageMetadata;
	components: LampreyComponentCreate[];
};

export type FlumeDelta = {
	init?: LampreyComponentCreate[];
	append: FlumeAppend[];
	replace: FlumeReplace[];
	delete: number[];
};

export type FlumeAppend = {
	target: number;
	components: LampreyComponentCreate[];
};

export type FlumeReplace = {
	target: number;
	components: LampreyComponentCreate[];
};

export type LampreyComponentCreate =
	| string
	| ({
			id?: number;
	  } & LampreyComponentCreateType);

export type LampreyComponentCreateType =
	| { type: "Button"; label: string; style: ButtonStyle; custom_id: string }
	| { type: "LinkButton"; label: string; url: string | null }
	| {
			type: "Container";
			components: LampreyComponentCreate[];
			color: string | null;
	  }
	| { type: "Text"; content: string }
	| {
			type: "Details";
			open: boolean;
			color: string | null;
			summary: LampreyComponentCreate[];
			details: LampreyComponentCreate[];
	  }
	| {
			type: "Section";
			color: string | null;
			components: LampreyComponentCreate[];
	  }
	| { type: "Media"; items: LampreyComponentMediaCreate[] }
	| { type: "Gallery"; items: LampreyComponentMediaCreate[] };

export type LampreyComponentMediaCreate = {
	media_id: string;
	description: string | null;
	spoiler: boolean;
};

export type LampreyComponent = components["schemas"]["Component_Canonical"];
export type LampreyComponentType =
	components["schemas"]["ComponentType_Canonical"];

export type LampreyComponentMedia = {
	media: Media;
	description: string | null;
	spoiler: boolean;
};

export type ButtonStyle = "Primary" | "Secondary" | "Danger";

export type UserStatus = components["schemas"]["Status"];
export type Presence = components["schemas"]["Presence"];
export type PresenceActivity = components["schemas"]["Activity"];
export type Serdoc = { components: LampreyComponent[] };

export type Interaction = components["schemas"]["Interaction"];
export type InteractionCreate = components["schemas"]["Interaction"];
export type InteractionCreateType = components["schemas"]["InteractionType"];
export type InteractionErrorCode = "Timeout";
export type InteractionAllow = components["schemas"]["Allow"];

export type ApiError = {
	code: string;
	message: string;
};

export type CalendarEvent = components["schemas"]["CalendarEvent"];
export type CalendarEventCreate = components["schemas"]["CalendarEventCreate"];
export type CalendarEventPatch = components["schemas"]["CalendarEventUpdate"];

export type ServerInfo = components["schemas"]["ServerInfo"];

export type RoomTemplate = components["schemas"]["RoomTemplate"];
export type RoomTemplateChannel = components["schemas"]["RoomTemplateChannel"];
export type RoomTemplateRole = components["schemas"]["RoomTemplateRole"];

export type Recurrence = components["schemas"]["Recurrence"];
export type RecurrenceFrequency = components["schemas"]["RecurrenceFrequency"];
