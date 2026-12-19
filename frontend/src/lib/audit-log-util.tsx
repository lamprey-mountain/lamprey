import en from "@/i18n/en.json";
import { changesOf, idChanges } from "./audit-history";
import { type AuditLogChange, type AuditLogEntry, type api } from "sdk";
import type { JSX } from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { renderTemplate } from "@/lib/render-template.ts";

type AuditLogVariant = api["AuditLogEntryType"];
type AuditLogType = AuditLogVariant["type"];
// the generated schema drops `metadata` for variants whose fields are all
// optional (e.g. SessionDeleteAll), so only consider variants that have it
type AuditLogVariantWithMetadata = Extract<
	AuditLogVariant,
	{ metadata: unknown }
>;
type AuditLogMetadata = AuditLogVariantWithMetadata["metadata"];

// compile-time guards: the sdk types and the translations must stay in sync
type AssertNever<T extends never> = T;
type AuditLogMessages = typeof import("@/i18n/en.json")["audit_log"];
type _AllAuditLogTypesListed = AssertNever<
	Exclude<AuditLogType, keyof AuditLogMessages["actions"]>
>;
type _AllAuditLogTypesTranslated = AssertNever<
	Exclude<AuditLogType, keyof AuditLogMessages>
>;

type _OnlyKnownActions = AssertNever<
	Exclude<keyof AuditLogMessages["actions"], AuditLogType>
>;

export function useAuditLogOptions() {
	const { t } = useCtx();
	const actions = Object.keys(en.audit_log.actions) as AuditLogType[];
	return () => [
		{ item: "", label: t("audit_log.all_actions") },
		...actions.map((item) => ({ item, label: t(`audit_log.actions.${item}`) })),
	];
}

function metadataOf(
	entry: AuditLogEntry,
): AuditLogMetadata | Record<string, never> {
	return "metadata" in entry ? entry.metadata : {};
}

const resolveName = (
	api2: ReturnType<typeof useApi>,
	room_id: string,
	id: string | undefined,
	type: "user" | "channel" | "role" | "webhook" | "room",
	metadataName?: string,
) => {
	if (!id) return metadataName ?? useCtx().t("audit_log.unknown");

	switch (type) {
		case "user": {
			const roomMembers2 = api2.roomMembers;
			const member = roomMembers2.cache.get(`${room_id}:${id}`);
			if (member?.override_name) return member.override_name;
			const user = api2.users.cache.get(id);
			if (user) return user.name;
			return metadataName ?? id;
		}
		case "channel": {
			const chan = api2.channels.cache.get(id);
			return chan?.name ?? metadataName ?? id;
		}
		case "role": {
			const role = api2.roles.cache.get(id);
			return role?.name ?? metadataName ?? id;
		}
		case "webhook": {
			const webhook = api2.webhooks.cache.get(id);
			return webhook?.name ?? metadataName ?? id;
		}
		case "room": {
			const room = api2.rooms.cache.get(id);
			return room?.name ?? metadataName ?? id;
		}
	}
	return id;
};

/** read a raw field out of the (union typed) audit log metadata */
function getField(
	metadata: AuditLogMetadata | Record<string, never>,
	key: string,
): unknown {
	return (metadata as Record<string, unknown>)[key];
}

function getStringField(
	metadata: AuditLogMetadata | Record<string, never>,
	key: string,
): string | undefined {
	const value = getField(metadata, key);
	return typeof value === "string" ? value : undefined;
}

/** reaction key params are `t:<unicode emoji>` or `c:<custom emoji id>` */
function resolveEmoji(
	api2: ReturnType<typeof useApi>,
	key: string | undefined,
): string {
	if (!key) return useCtx().t("audit_log.unknown");
	if (key.startsWith("c:")) {
		const id = key.slice(2);
		return api2.emoji.cache.get(id)?.name ?? id;
	}
	return key.startsWith("t:") ? key.slice(2) : key;
}

/** the room a lookup should use: nicknames are keyed by the entry's own room */
function resolveRoomId(room_id: string, ent: AuditLogEntry): string {
	return ent.room_id || room_id;
}

export function formatAuditLogEntry(
	room_id: string,
	ent: AuditLogEntry,
): string | JSX.Element {
	const { t } = useCtx();
	const api2 = useApi();

	const entryRoom = resolveRoomId(room_id, ent);
	const metadata = metadataOf(ent);

	const actor = resolveName(api2, entryRoom, ent.user_id, "user");
	const messageIds = getField(metadata, "message_ids");
	const pruned = getField(metadata, "pruned");

	const tagId = getStringField(metadata, "tag_id");
	const tagName =
		tagId && changesOf(ent).find((change) => change.key === "name");
	const historicalName = tagName ? (tagName.new ?? tagName.old) : undefined;
	const params: Record<string, JSX.Element | string | number> = {
		tag_name:
			typeof historicalName === "string"
				? historicalName
				: (tagId && api2.tags.cache.get(tagId)?.name) ||
					t("audit_log.unknown_tag"),
		actor,
		channel_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "channel_id"),
			"channel",
			getStringField(metadata, "channel_name"),
		),
		role_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "role_id"),
			"role",
			getStringField(metadata, "role_name"),
		),
		webhook_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "webhook_id"),
			"webhook",
			getStringField(metadata, "webhook_name"),
		),
		room_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "room_id"),
			"room",
			getStringField(metadata, "room_name"),
		),
		thread_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "thread_id"),
			"channel",
			getStringField(metadata, "thread_name"),
		),
		target: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "user_id") ??
				getStringField(metadata, "overwrite_id"),
			getStringField(metadata, "type") === "Role" ? "role" : "user",
			getStringField(metadata, "target_name"),
		),
		bot_name: resolveName(
			api2,
			entryRoom,
			getStringField(metadata, "bot_id"),
			"user",
			getStringField(metadata, "bot_name"),
		),
		emoji: resolveEmoji(api2, getStringField(metadata, "key")),
		invite_code: getStringField(metadata, "code") ?? t("audit_log.unknown"),
		count: Array.isArray(messageIds)
			? messageIds.length
			: typeof pruned === "number"
				? pruned
				: 0,
	};

	// NOTE: never pass `params` to `t`; it stringifies JSX params and leaves
	// unresolved `{{placeholders}}` behind
	const template = t(`audit_log.${ent.type}`);
	if (!template) return `${actor} - ${ent.type}`;

	return renderTemplate(template, params);
}

// TODO: format users, roles, channels as mentions
export function formatChanges(
	room_id: string,
	ent: AuditLogEntry,
	changes: AuditLogChange[] = changesOf(ent),
): Array<JSX.Element> {
	const formatted: Array<JSX.Element> = [];
	const api2 = useApi();
	const { t } = useCtx();

	const entryRoom = resolveRoomId(room_id, ent);
	const channelName = resolveName(
		api2,
		entryRoom,
		getStringField(metadataOf(ent), "channel_id"),
		"channel",
	);

	switch (ent.type) {
		case "MessageDelete":
		case "MessageVersionDelete":
		case "MessageDeleteBulk": {
			formatted.push(
				<li>{t("audit_log.changes.in_channel", { name: channelName })}</li>,
			);
			break;
		}
		case "InviteDelete": {
			formatted.push(
				<li>
					{renderTemplate(t("audit_log.changes.invite_deleted"), {
						invite_code: <em class="light">{ent.metadata.code}</em>,
					})}
				</li>,
			);
			break;
		}
		case "InviteDeleteBulk": {
			for (const invite of ent.metadata.invites) {
				formatted.push(
					<li>
						{renderTemplate(t("audit_log.changes.invite_deleted"), {
							invite_code: <em class="light">{invite.code}</em>,
						})}
						{invite.description ? ` — ${invite.description}` : ""}
					</li>,
				);
			}
			break;
		}
		case "PermissionOverwriteCreate":
		case "PermissionOverwriteUpdate":
		case "PermissionOverwriteDelete": {
			const overwriteName = resolveName(
				api2,
				entryRoom,
				ent.metadata.overwrite_id,
				ent.metadata.type === "Role" ? "role" : "user",
			);
			formatted.push(
				<li>
					{t("audit_log.changes.permission_overwrite_for", {
						type: ent.metadata.type,
						target: overwriteName,
					})}
				</li>,
			);
			break;
		}
		case "RoleApply": {
			formatted.push(
				<li>
					{t("audit_log.changes.role_added", {
						role_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.role_id,
							"role",
						),
					})}
				</li>,
			);
			break;
		}
		case "RoleUnapply": {
			formatted.push(
				<li>
					{t("audit_log.changes.role_removed", {
						role_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.role_id,
							"role",
						),
					})}
				</li>,
			);
			break;
		}
		case "BotAdd": {
			formatted.push(
				<li>
					{t("audit_log.changes.bot_added", {
						bot_name: resolveName(api2, entryRoom, ent.metadata.bot_id, "user"),
					})}
				</li>,
			);
			break;
		}
		case "MemberKick": {
			formatted.push(
				<li>
					{t("audit_log.changes.user_kicked", {
						user_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.user_id,
							"user",
						),
					})}
				</li>,
			);
			break;
		}
		case "MemberBan": {
			formatted.push(
				<li>
					{t("audit_log.changes.user_banned", {
						user_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.user_id,
							"user",
						),
					})}
				</li>,
			);
			break;
		}
		case "MemberUnban": {
			formatted.push(
				<li>
					{t("audit_log.changes.user_unbanned", {
						user_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.user_id,
							"user",
						),
					})}
				</li>,
			);
			break;
		}
		case "ThreadMemberAdd": {
			formatted.push(
				<li>
					{t("audit_log.changes.user_added_to_thread", {
						user_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.user_id,
							"user",
						),
					})}
				</li>,
			);
			formatted.push(
				<li>
					{t("audit_log.changes.to_thread", {
						channel_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.thread_id,
							"channel",
						),
					})}
				</li>,
			);
			break;
		}
		case "ThreadMemberRemove": {
			formatted.push(
				<li>
					{t("audit_log.changes.user_removed_from_thread", {
						user_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.user_id,
							"user",
						),
					})}
				</li>,
			);
			formatted.push(
				<li>
					{t("audit_log.changes.to_thread", {
						channel_name: resolveName(
							api2,
							entryRoom,
							ent.metadata.thread_id,
							"channel",
						),
					})}
				</li>,
			);
			break;
		}
	}

	for (const c of changes) {
		const overwrite =
			ent.type === "PermissionOverwriteCreate" ||
			ent.type === "PermissionOverwriteUpdate";
		if (
			(ent.type === "RoleUpdate" || overwrite) &&
			(c.key === "allow" || c.key === "deny")
		) {
			const allow = c.key === "allow";
			const { added, removed } = idChanges(c);
			const add = allow
				? "permission_granted"
				: overwrite
					? "permission_revoked"
					: "permission_denied";
			const remove =
				!overwrite && allow ? "permission_revoked" : "permission_unset";
			for (const [ids, label] of [
				[added, add],
				[removed, remove],
			] as const) {
				for (const permission of ids)
					formatted.push(
						<li>
							{renderTemplate(t(`audit_log.changes.${label}`), {
								permission: <em class="light">{permission}</em>,
							})}
						</li>,
					);
			}
		} else if (ent.type === "ChannelUpdate" && c.key === "deleted_at") {
			formatted.push(
				<li>
					{c.new
						? t("audit_log.changes.channel_removed")
						: t("audit_log.changes.channel_restored")}
				</li>,
			);
		} else if (ent.type === "ChannelUpdate" && c.key === "archived_at") {
			formatted.push(
				<li>
					{c.new
						? t("audit_log.changes.channel_archived")
						: t("audit_log.changes.channel_unarchived")}
				</li>,
			);
		} else if (
			(ent.type === "ChannelUpdate" || ent.type === "ChannelCreate") &&
			c.key === "nsfw"
		) {
			formatted.push(
				<li>
					{c.new
						? t("audit_log.changes.channel_marked_nsfw")
						: t("audit_log.changes.channel_unmarked_nsfw")}
				</li>,
			);
		} else if (
			(ent.type === "ChannelUpdate" || ent.type === "ChannelCreate") &&
			c.key === "pinned_thread_ids"
		) {
			// order changes are reorders, not pins/unpins, so compare as sets
			const { added, removed, reordered } = idChanges(c);
			for (const thread_id of added) {
				formatted.push(
					<li>
						{t("audit_log.changes.thread_pinned", {
							thread_name: resolveName(api2, entryRoom, thread_id, "channel"),
						})}
					</li>,
				);
			}
			for (const thread_id of removed) {
				formatted.push(
					<li>
						{t("audit_log.changes.thread_unpinned", {
							thread_name: resolveName(api2, entryRoom, thread_id, "channel"),
						})}
					</li>,
				);
			}
			if (reordered) {
				formatted.push(<li>{t("audit_log.changes.thread_pins_reordered")}</li>);
			}
		} else if (ent.type === "RoomUpdate" && c.key === "icon") {
			if (c.old && c.new) {
				formatted.push(<li>{t("audit_log.changes.icon_changed")}</li>);
			} else if (c.old) {
				formatted.push(<li>{t("audit_log.changes.icon_removed")}</li>);
			} else if (c.new) {
				formatted.push(<li>{t("audit_log.changes.icon_added")}</li>);
			}
		} else if (ent.type === "MemberUpdate" && c.key === "roles") {
			const { added, removed } = idChanges(c);
			for (const r of added) {
				formatted.push(
					<li>
						{t("audit_log.changes.role_added", {
							role_name: resolveName(api2, entryRoom, r, "role"),
						})}
					</li>,
				);
			}
			for (const r of removed) {
				formatted.push(
					<li>
						{t("audit_log.changes.role_removed", {
							role_name: resolveName(api2, entryRoom, r, "role"),
						})}
					</li>,
				);
			}
		} else if (
			(ent.type === "ChannelUpdate" || ent.type === "ChannelCreate") &&
			c.key === "tags"
		) {
			const { added, removed } = idChanges(c);
			for (const [ids, key] of [
				[added, "tag_added"],
				[removed, "tag_removed"],
			] as const) {
				for (const id of ids) {
					const tag = api2.tags.cache.get(id);
					formatted.push(
						<li>
							{renderTemplate(t(`audit_log.changes.${key}`), {
								tag: (
									<span
										class="audit-tag"
										title={id}
										style={{ "--tag-color": tag?.color ?? undefined }}
									>
										{tag?.name ?? t("audit_log.unknown_tag")}
									</span>
								),
							})}
						</li>,
					);
				}
			}
		} else {
			const field = <em class="light">{c.key}</em>;
			// Only absence removes a field. In particular false, 0 and "" are values.
			if (c.new == null) {
				formatted.push(
					<li>
						{renderTemplate(t("audit_log.changes.removed_field"), { field })}
					</li>,
				);
			} else {
				const value =
					typeof c.new === "boolean"
						? t(c.new ? "audit_log.enabled" : "audit_log.disabled")
						: JSON.stringify(c.new);
				formatted.push(
					<li>
						{renderTemplate(t("audit_log.changes.set_field"), { field, value })}
					</li>,
				);
			}
		}
	}
	return formatted;
}
