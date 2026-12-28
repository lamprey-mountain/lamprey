import { go } from "fuzzysort";
import type {
	Channel,
	EmojiCustom,
	Role,
	RoomMember,
	ThreadMember,
	User,
} from "sdk";
import {
	createEffect,
	createMemo,
	createResource,
	createSignal,
} from "solid-js";
import { useApi } from "@/api";
import type {
	AutocompleteItem,
	AutocompleteMentionItem,
} from "@/contexts/autocomplete";
import { useAutocomplete } from "@/contexts/autocomplete";
import { useCurrentUser } from "@/contexts/currentUser";
import { useSlashCommands } from "@/contexts/slash-commands";
import { durationSuggestions } from "@/lib/commands/duration";
import type { Command } from "@/lib/commands/types";
import { type EmojiData, emojiResource, searchEmoji } from "@/lib/emoji";
import { usePermissions } from "./usePermissions";

type AutocompleteSearchResult = {
	obj: AutocompleteItem;
	score: number;
	hits: Array<{ value: string }>;
};

function channelDisplayName(c: Channel, selfId?: string): string {
	if (c.name) return c.name;
	if (c.type === "Dm" && c.recipients?.length) {
		const other = c.recipients.find((r) => r.id !== selfId) ?? c.recipients[0];
		if (other?.name) return other.name;
	}
	return c.auto_name ?? "";
}

function shortestName(shortcodes: string[], fallback: string): string {
	let best = fallback;
	for (const shortcode of shortcodes) {
		if (shortcode.length >= 3 && shortcode.length < best.length) {
			best = shortcode;
		}
	}
	return best;
}

export const useAutocompleteData = () => {
	const api = useApi();
	const currentUser = useCurrentUser();
	const { state, setResults } = useAutocomplete();

	// Get permissions for @everyone/@room mentions
	const channelForPerms = () => {
		const kind = state.kind;
		if (kind?.type === "mention" || kind?.type === "commandArg") {
			return api.channels.cache.get(kind.channelId);
		}
		return null;
	};
	const perms = usePermissions(
		() => currentUser()?.id ?? "",
		() => channelForPerms()?.room_id ?? undefined,
		() => channelForPerms()?.id ?? "",
	);
	const hasMassMention = () => perms.has("MessageMassMention");

	const [allUsers, setAllUsers] = createSignal<User[]>([]);
	const [allChannels, setAllChannels] = createSignal<Channel[]>([]);
	const [allEmoji, setAllEmoji] = createSignal<(EmojiCustom | EmojiData)[]>([]);
	const [allRoles, setAllRoles] = createSignal<Role[]>([]);

	const slashCommands = useSlashCommands();
	const allCommands = createMemo<Command[]>(() => {
		const kind = state.kind;
		if (kind?.type !== "command") return [];
		const channel = api.channels.cache.get(kind.channelId);
		if (!channel) return [];

		const commands = kind.slashCommands ?? slashCommands;
		return commands.getAll().filter((cmd) => cmd.canUse(api, channel));
	});

	const threadMembersResource = api.threadMembers.useList(() => {
		const kind = state.kind;
		return kind?.type === "mention" || kind?.type === "commandArg"
			? kind.channelId
			: undefined;
	});

	const roomMembersResource = api.roomMembers.useList(() => {
		const kind = state.kind;
		if (kind?.type !== "mention" && kind?.type !== "commandArg") return;
		const channel = api.channels.cache.get(kind.channelId);
		return kind.roomId ?? channel?.room_id ?? undefined;
	});

	const [emojiRoomsResource] = createResource(
		() => {
			if (state.kind?.type !== "emoji") return;

			// pass every room: rooms without emoji are used to drop stale cached emoji
			return [...api.rooms.cache.values()];
		},
		async (rooms) => {
			await api.emoji.loadCached();
			await api.emoji.listAllCustom(rooms);
		},
	);

	const channel = () => api.channels.get(state.kind?.channelId ?? "");

	const collectUsers = () => {
		const threadMembers = threadMembersResource();
		const roomMembers = roomMembersResource();

		const userIds = new Set<string>();
		// Access ids from PaginatedList state and fetch members from cache
		threadMembers?.state.ids.forEach((id: string) => {
			const member = api.threadMembers.cache.get(id);
			if (member?.user_id) userIds.add(member.user_id);
		});
		roomMembers?.state.ids.forEach((id: string) => {
			const member = api.roomMembers.cache.get(id);
			if (member?.user_id) userIds.add(member.user_id);
		});

		// Build user list from cache or use member data as fallback
		return [...userIds].map((id) => {
			const cachedUser = api.users.cache.get(id);
			if (cachedUser?.id) {
				return cachedUser;
			}
			// Fallback: create a minimal user object from the member data
			// Find the member to get any available name info
			const threadMember = threadMembers?.state.ids
				.map((id: string) => api.threadMembers.cache.get(id))
				.find((m) => m?.user_id === id);
			const roomMember = roomMembers?.state.ids
				.map((id: string) => api.roomMembers.cache.get(id))
				.find((m) => m?.user_id === id);
			const member: RoomMember | ThreadMember | undefined =
				threadMember || roomMember;
			// override_name only exists on RoomMember, not ThreadMember
			const name =
				member && "override_name" in member
					? ((member as RoomMember).override_name ?? undefined)
					: undefined;
			return {
				id: id,
				name: name || id,
			} as User;
		});
	};

	// Fetch data based on autocomplete type
	createEffect(() => {
		const kind = state.kind;
		if (!kind) return;

		if (kind.type === "mention" || kind.type === "commandArg") {
			const sources =
				kind.type === "commandArg" ? kind.option.autocomplete : [];
			const needUsers =
				kind.type === "mention" ||
				sources.some(
					(s) =>
						s === "user" ||
						(typeof s === "object" && s.type === "user" && !s.inVoice),
				);
			const needRoles = kind.type === "mention" || sources.includes("role");
			const channelSources = sources.filter(
				(s) =>
					s === "channel" || (typeof s === "object" && s.type === "channel"),
			);
			const needChannels = channelSources.length > 0;

			if (needUsers) {
				setAllUsers(collectUsers());
			}

			if (needRoles) {
				const roomId = kind.roomId ?? channel()?.room_id;
				if (roomId) {
					const roles = [...api.roles.cache.values()].filter(
						(r) =>
							r.room_id === roomId &&
							r.id !== roomId &&
							(kind.type !== "mention" || r.is_mentionable),
					);
					setAllRoles(roles);
				}
			}

			if (needChannels) {
				const ch = api.channels.cache.get(kind.channelId);
				const roomId = ch?.room_id;
				const includeDms = channelSources.some(
					(s) =>
						typeof s === "object" &&
						s.type === "channel" &&
						(s.channelTypes?.includes("Dm") || s.channelTypes?.includes("Gdm")),
				);
				const channels = [...api.channels.cache.values()].filter(
					(c) =>
						c.type !== "Category" &&
						(c.room_id === roomId ||
							(includeDms && (c.type === "Dm" || c.type === "Gdm"))),
				);
				setAllChannels(channels);
			}
		} else if (kind.type === "channel") {
			const channel = api.channels.cache.get(kind.channelId);
			const roomId = channel?.room_id;

			const channels = [...api.channels.cache.values()].filter(
				(c) => c.type !== "Category" && c.room_id === roomId,
			);
			setAllChannels(channels);
		} else if (kind.type === "emoji") {
			// rerun once cached emoji have been loaded
			emojiRoomsResource();

			const combined: (EmojiCustom | EmojiData)[] = [];
			for (const emoji of api.emoji.cache.values()) {
				if (emoji.owner?.owner !== "Room") continue;

				const room = api.rooms.cache.get(emoji.owner.room_id);
				if (!room || room.emoji_count === 0) continue;

				combined.push(emoji);
			}
			const unicodeEmoji = emojiResource();
			if (unicodeEmoji) {
				combined.push(...unicodeEmoji.values());
			}
			setAllEmoji(combined);
		}
	});

	// Filter results based on query
	const filtered = createMemo((): AutocompleteSearchResult[] => {
		const kind = state.kind;
		if (!kind) return [];

		const query = state.query;
		const type = kind.type;

		if (type === "mention") {
			// Combined users, roles, and @everyone search using fuzzysort
			const roomId = kind.roomId || channelForPerms()?.room_id;
			const users = allUsers().map((user) => ({
				user,
				name: user.name,
				nickname: roomId
					? api.roomMembers.cache.get(`${roomId}:${user.id}`)?.override_name
					: undefined,
			}));
			const roles = allRoles();

			const results: AutocompleteMentionItem[] = [];

			// Keep the account name searchable even when displaying a nickname.
			const userResults = go(query, users, {
				keys: ["nickname", "name"],
				limit: 10,
				all: true,
			});
			for (const result of userResults) {
				results.push({
					type: "user" as const,
					user_id: result.obj.user.id,
					name: result.obj.nickname ?? result.obj.name,
					user: result.obj.user,
				});
			}

			// Use fuzzysort for roles
			const roleResults = go(query, roles, {
				key: "name",
				limit: 10,
				all: true,
			});
			for (const result of roleResults) {
				results.push({
					type: "role" as const,
					role_id: result.obj.id,
					name: result.obj.name,
				});
			}

			// Add @everyone if has permission and query matches
			if (hasMassMention() && "everyone".startsWith(query.toLowerCase())) {
				results.push({ type: "everyone" as const, mention_type: "everyone" });
			}

			// Limit to 10 results total
			const limited = results.slice(0, 10);

			// Convert to fuzzysort-like results
			return limited.map(
				(item): AutocompleteSearchResult => ({
					obj: item,
					score: 0,
					hits: [
						{
							value: item.type === "everyone" ? "@everyone" : item.name,
						},
					],
				}),
			);
		} else if (type === "channel") {
			const results = go(query, allChannels(), {
				key: "name",
				limit: 10,
				all: true,
			});
			return results.map(
				(r): AutocompleteSearchResult => ({
					obj: {
						type: "channel" as const,
						channel: r.obj,
						channel_id: r.obj.id,
						name: r.obj.name ?? r.obj.auto_name ?? "",
					},
					score: r.score,
					hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
				}),
			);
		} else if (type === "emoji") {
			// Normalize emoji for search
			const normalizedEmoji = allEmoji().map((e) => {
				let room_name: string | undefined;
				if (!("hexcode" in e) && e.owner?.owner === "Room") {
					room_name = api.rooms.cache.get(e.owner.room_id)?.name;
				}

				return {
					...e,
					id: "hexcode" in e ? e.hexcode : e.id,
					room_name,
				};
			});
			const results = searchEmoji(
				query,
				normalizedEmoji,
				(e) => {
					if ("name" in e) return [e.name];
					return e.shortcodes.length ? e.shortcodes : [e.label];
				},
				10,
			);
			return results.map((r): AutocompleteSearchResult => {
				const name = "name" in r.obj ? r.obj.name : r.obj.label;
				const short_name =
					"shortcodes" in r.obj
						? shortestName(r.obj.shortcodes, name)
						: undefined;

				return {
					obj: {
						type: "emoji" as const,
						id: r.obj.id,
						name,
						short_name,
						char: "char" in r.obj ? r.obj.char : undefined,
						room_name: r.obj.room_name,
					},
					score: r.score,
					hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
				};
			});
		} else if (kind.type === "commandArg") {
			const combined: AutocompleteSearchResult[] = [];

			for (const source of kind.option.autocomplete) {
				if (
					source === "user" ||
					(typeof source === "object" && source.type === "user")
				) {
					const inVoice = typeof source === "object" && source.inVoice;
					const users = inVoice
						? [...api.voiceStates.keys()].map(
								(userId) =>
									api.users.cache.get(userId) ??
									({ id: userId, name: userId } as User),
							)
						: allUsers();
					const results = go(query, users, {
						key: "name",
						limit: 10,
						all: true,
					});
					for (const r of results) {
						combined.push({
							obj: {
								type: "user" as const,
								user_id: r.obj.id,
								name: r.obj.name,
								user: r.obj,
							},
							score: r.score,
							hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
						});
					}
				} else if (source === "role") {
					const results = go(query, allRoles(), {
						key: "name",
						limit: 10,
						all: true,
					});
					for (const r of results) {
						combined.push({
							obj: {
								type: "role" as const,
								role_id: r.obj.id,
								name: r.obj.name,
							},
							score: r.score,
							hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
						});
					}
				} else if (
					source === "channel" ||
					(typeof source === "object" && source.type === "channel")
				) {
					const allowedTypes =
						typeof source === "object" ? source.channelTypes : undefined;
					const selfId = currentUser()?.id;
					const candidates = allChannels()
						.filter((c) => !allowedTypes || allowedTypes.includes(c.type))
						.map((c) => ({
							channel: c,
							displayName: channelDisplayName(c, selfId),
						}));
					const results = go(query, candidates, {
						key: "displayName",
						limit: 10,
						all: true,
					});
					for (const r of results) {
						combined.push({
							obj: {
								type: "channel" as const,
								channel: r.obj.channel,
								channel_id: r.obj.channel.id,
								name: r.obj.displayName,
							},
							score: r.score,
							hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
						});
					}
				} else if (source === "duration") {
					for (const s of durationSuggestions(query)) {
						combined.push({
							obj: {
								type: "arg" as const,
								value: s.value,
								label: s.label,
								description: s.description,
							},
							score: 0,
							hits: [{ value: s.label }],
						});
					}
				} else if (source.type === "literal") {
					const results = go(query, source.choices, {
						key: "value",
						limit: 10,
						all: true,
					});
					for (const r of results) {
						combined.push({
							obj: {
								type: "arg" as const,
								value: r.obj.value,
								label: r.obj.label ?? r.obj.value,
								description: r.obj.description,
							},
							score: r.score,
							hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
						});
					}
				}
			}

			return combined.slice(0, 10);
		} else if (type === "command") {
			const entries = query
				? allCommands().flatMap((cmd) => [
						{ name: cmd.name, cmd },
						...cmd.aliases.map((alias) => ({ name: alias, cmd })),
					])
				: allCommands().map((cmd) => ({ name: cmd.name, cmd }));

			const results = go(query, entries, {
				key: "name",
				all: true,
			});

			const seen = new Set<string>();
			const deduped: AutocompleteSearchResult[] = [];
			for (const r of results) {
				if (seen.has(r.obj.cmd.id)) continue;
				seen.add(r.obj.cmd.id);
				deduped.push({
					obj: {
						type: "command" as const,
						command: r.obj.name,
						id: r.obj.cmd.id,
						description: r.obj.cmd.description,
					},
					score: r.score,
					hits: (r as { hits?: Array<{ value: string }> }).hits ?? [],
				});
				if (deduped.length >= 10) break;
			}
			return deduped;
		}

		return [];
	});

	// NOTE: this is kind of ugly, maybe i should remove it?
	createEffect(() => {
		const results = filtered().map((i) => i.obj);
		// Use untrack if setResults ends up touching parts of 'state'
		// that the logic above depends on
		setResults(results);
	});

	return {
		filtered,
		allUsers,
		allChannels,
		allEmoji,
		allCommands,
		allRoles,
	};
};
