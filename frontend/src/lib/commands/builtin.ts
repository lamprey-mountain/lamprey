import type { Api } from "@/api";
import type { ChatCtx } from "@/app/context";
import { command } from "./builder";
import type { SlashCommands } from "./registry";
import type { Command } from "./types";

const SHRUG = "¯\\\\_(ツ)_/¯";
const VOICE_CHANNEL_TYPES = ["Voice", "Broadcast", "Dm", "Gdm"] as const;

export function registerDefaultSlashCommands(
	ctx: ChatCtx,
	api: Api,
	provider: SlashCommands,
) {
	const commands = [
		...threadCommands(ctx, api),
		...membershipCommands(ctx, api),
		...moderationCommands(ctx, api),
		...messageCommands(ctx, api),
		...voiceCommands(ctx, api),
	];

	for (const command of commands) {
		provider.register(command);
	}
}

export function userCommand(
	api: Api,
	openUser: (userId: string) => void,
): Command {
	return command("user")
		.description("Open a user's card")
		.option("user", (b) =>
			b.name("user").description("The user to view").required(),
		)
		.executes(({ args, channel }) => {
			const userId = args.user;
			if (!userId) return;

			// Autocomplete can suggest a member before their user is cached.
			const roomId = channel.room_id;
			const id =
				api.users.cache.get(userId)?.id ??
				api.threadMembers.cache.get(`${channel.id}:${userId}`)?.user_id ??
				(roomId && api.roomMembers.cache.get(`${roomId}:${userId}`)?.user_id);
			if (id) openUser(id);
		});
}

function messageCommands(_ctx: ChatCtx, api: Api): Command[] {
	return [
		command("nudge")
			.description("nudge your buddy")
			.requires((b) => b.permission("MessageCreate").channelType("Dm", "Gdm"))
			.executes(async (ctx) => {
				await api.client.http.POST("/api/v1/channel/{channel_id}/nudge", {
					params: { path: { channel_id: ctx.channel.id } },
				});
			}),

		command("me")
			.description("Send a message with emphasis")
			.option("string", (b) =>
				b
					.name("message")
					.description("The message to send with emphasis")
					.required(),
			)
			.requires((b) => b.permission("MessageCreate"))
			.executes(async (ctx) => {
				const message = ctx.args.message;
				if (!message) return;
				const body = `*${message}*`;
				await api.client.http.POST("/api/v1/channel/{channel_id}/message", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { content: body },
				});
			}),

		command("shrug")
			.description("Append a shrug emote to a message")
			.option("string", (b) =>
				b.name("message").description("The message to append the shrug to"),
			)
			.requires((b) => b.permission("MessageCreate"))
			.executes(async (ctx) => {
				const message = ctx.args.message;
				const fullMessage = message ? `${message} ${SHRUG}` : SHRUG;
				await api.client.http.POST("/api/v1/channel/{channel_id}/message", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { content: fullMessage },
				});
			}),

		command("msg")
			.description("DM a user")
			.option("user", (b) =>
				b.name("user").description("The user to message").required(),
			)
			.option("string", (b) =>
				b.name("message").description("The message to send").required(),
			)
			.executes(async (ctx) => {
				const userId = ctx.args.user;
				const message = ctx.args.message;
				if (!userId || !message) return;

				const { data: dm } = await api.client.http.POST(
					"/api/v1/user/@self/dm/{target_id}",
					{
						params: { path: { target_id: userId } },
					},
				);

				if (!dm) {
					console.error("Failed to create DM channel");
					return;
				}

				await api.client.http.POST("/api/v1/channel/{channel_id}/message", {
					params: { path: { channel_id: dm.id } },
					body: { content: message },
				});
			}),
	];
}

function moderationCommands(_ctx: ChatCtx, api: Api): Command[] {
	return [
		command("ban")
			.description("Ban a user")
			.option("user", (b) =>
				b.name("user").description("The user to ban").required(),
			)
			.option("string", (b) =>
				b.name("reason").description("The reason for the ban"),
			)
			.requires((b) => b.permission("MemberBan").insideRoom())
			.executes(async (ctx) => {
				const userId = ctx.args.user;
				const reason = ctx.args.reason;
				if (!userId) return;
				await api.client.http.PUT("/api/v1/room/{room_id}/ban/{user_id}", {
					params: { path: { room_id: ctx.room!.id, user_id: userId } },
					headers: reason ? { "X-Reason": reason } : {},
					body: {},
				});
			}),

		command("kick")
			.description("Kick a user")
			.option("user", (b) =>
				b.name("user").description("The user to kick").required(),
			)
			.option("string", (b) =>
				b.name("reason").description("The reason for the kick"),
			)
			.requires((b) => b.permission("MemberKick").insideRoom())
			.executes(async (ctx) => {
				const userId = ctx.args.user;
				const reason = ctx.args.reason;
				if (!userId) return;
				await api.client.http.DELETE(
					"/api/v1/room/{room_id}/member/{user_id}",
					{
						params: {
							path: { room_id: ctx.room!.id, user_id: userId },
							query: { soft: false },
						},
						headers: reason ? { "X-Reason": reason } : {},
					},
				);
			}),

		command("timeout")
			.description("Timeout a user")
			.option("user", (b) =>
				b.name("user").description("The user to timeout").required(),
			)
			.option("duration", (b) =>
				b
					.name("duration")
					.description("The duration of the timeout")
					.required(),
			)
			.option("string", (b) =>
				b.name("reason").description("The reason for the timeout"),
			)
			.requires((b) => b.permission("MemberTimeout").insideRoom())
			.executes(async (ctx) => {
				const userId = ctx.args.user;
				const duration = ctx.args.duration;
				const reason = ctx.args.reason;
				if (!userId || duration === undefined) return;
				await api.client.http.PATCH("/api/v1/room/{room_id}/member/{user_id}", {
					params: { path: { room_id: ctx.room!.id, user_id: userId } },
					headers: reason ? { "X-Reason": reason } : {},
					body: {
						timeout_until: new Date(Date.now() + duration * 1000).toISOString(),
					},
				});
			}),

		command("give")
			.description("Give a role to a user")
			.option("user", (b) =>
				b.name("user").description("The user to give the role to").required(),
			)
			.option("role", (b) =>
				b.name("role").description("The role to give").required(),
			)
			.requires((b) => b.permission("RoleApply").insideRoom())
			.executes(async (ctx) => {
				const userId = ctx.args.user;
				const roleId = ctx.args.role;
				if (!userId || !roleId) return;
				await api.client.http.PUT(
					"/api/v1/room/{room_id}/role/{role_id}/member/{user_id}",
					{
						params: {
							path: {
								room_id: ctx.room!.id,
								role_id: roleId,
								user_id: userId,
							},
						},
					},
				);
			}),

		// TODO: fix permission check (ThreadManage for threads)
		command("slowmode")
			.description("Set slowmode in a channel/thread")
			.option("duration", (b) =>
				b
					.name("duration")
					.description("The duration of the slowmode")
					.literal("off", "Disable slowmode")
					.required(),
			)
			.option("string", (b) =>
				b.name("reason").description("The reason for the slowmode"),
			)
			.requires((b) => b.permission("ChannelManage"))
			.executes(async (ctx) => {
				const duration = ctx.args.duration;
				const reason = ctx.args.reason;
				if (duration === undefined) return;
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					headers: reason ? { "X-Reason": reason } : {},
					body: {
						slowmode_message: duration === "off" ? null : duration || null,
					},
				});
			}),

		// TODO: fix permission check (ThreadManage for threads)
		command("lock")
			.description("Lock a channel/thread")
			.option("string", (b) =>
				b.name("reason").description("The reason for the lock"),
			)
			.requires((b) =>
				b
					.channelType("ThreadPublic", "ThreadPrivate")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				const reason = ctx.args.reason;
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					headers: reason ? { "X-Reason": reason } : {},
					body: { locked: { until: undefined, allow_roles: [] } },
				});
			}),

		// TODO: fix permission check (ThreadManage for threads)
		command("unlock")
			.description("Unlock a channel/thread")
			.option("string", (b) =>
				b.name("reason").description("The reason for the unlock"),
			)
			.requires((b) =>
				b
					.channelType("ThreadPublic", "ThreadPrivate")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				const reason = ctx.args.reason;
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					headers: reason ? { "X-Reason": reason } : {},
					body: { locked: null },
				});
			}),
	];
}

function threadCommands(_ctx: ChatCtx, api: Api): Command[] {
	const user = () => api.users.cache.get("@self");

	return [
		command("thread")
			.description("Create a new thread in the current channel")
			.option("string", (b) =>
				b
					.name("name")
					.description("The name of the thread to create")
					.required(),
			)
			.requires((b) => b.permission("ThreadCreatePublic"))
			.executes(async (ctx) => {
				const u = user();
				if (!u) return;

				const name = ctx.args.name;
				if (!name) return;
				await api.client.http.POST("/api/v1/channel/{channel_id}/thread", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { name, type: "ThreadPublic" },
				});
			}),

		command("archive")
			.description("Archive the current thread")
			.requires((b) =>
				// TODO: require thread to be unarchived
				b
					.channelType("ThreadPublic", "ThreadPrivate", "ThreadForum2")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { archived: true },
				});
			}),

		command("unarchive")
			.description("Unarchive the current thread")
			.requires((b) =>
				// TODO: require thread to be archived
				b
					.channelType("ThreadPublic", "ThreadPrivate", "ThreadForum2")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { archived: false },
				});
			}),

		// TODO: fix
		command("remove")
			.description("Remove the current thread")
			.requires((b) =>
				b
					.channelType("ThreadPublic", "ThreadPrivate")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				await api.client.http.PUT("/api/v1/channel/{channel_id}/remove", {
					params: { path: { channel_id: ctx.channel.id } },
				});
			}),

		// TODO: fix
		command("unremove")
			.description("Restore the current thread")
			.requires((b) =>
				b
					.channelType("ThreadPublic", "ThreadPrivate")
					.permission("ThreadManage"),
			)
			.executes(async (ctx) => {
				await api.client.http.DELETE("/api/v1/channel/{channel_id}/remove", {
					params: { path: { channel_id: ctx.channel.id } },
				});
			}),

		// TODO: fix permissions
		command("topic")
			.description("Set the description of the current thread")
			.option("string", (b) =>
				b.name("description").description("The new description").required(),
			)
			.requires((b) => b.permission("ThreadManage"))
			.executes(async (ctx) => {
				const description = ctx.args.description;
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					body: {
						description: description || undefined,
					},
				});
			}),

		// TODO: fix permissions
		// TODO: disallow in Dm/Gdm
		command("tname")
			.description("Set the name of the current thread")
			.option("string", (b) =>
				b.name("name").description("The new name").required(),
			)
			.requires((b) => b.permission("ThreadManage"))
			.executes(async (ctx) => {
				const name = ctx.args.name;
				if (!name) return;
				await api.client.http.PATCH("/api/v1/channel/{channel_id}", {
					params: { path: { channel_id: ctx.channel.id } },
					body: { name: name || undefined },
				});
			}),
	];
}

function membershipCommands(_ctx: ChatCtx, api: Api): Command[] {
	const user = () => api.users.cache.get("@self");
	return [
		command("nick")
			.description("Change your nickname for this room")
			.option("string", (b) =>
				b.name("name").description("The new nickname").required(),
			)
			.requires((b) => b.permission("MemberNickname").insideRoom())
			.executes(async (ctx) => {
				const name = ctx.args.name;
				const user_id = user()?.id;
				if (!user_id) return;
				await api.client.http.PATCH("/api/v1/room/{room_id}/member/{user_id}", {
					params: {
						path: {
							room_id: ctx.room!.id,
							user_id,
						},
					},
					body: { override_name: name || null },
				});
			}),

		command("part")
			.alias("leave")
			.description("Leave a room")
			.requires((b) => b.insideRoom())
			.executes(async (ctx) => {
				await api.client.http.DELETE(
					"/api/v1/room/{room_id}/member/{user_id}",
					{
						params: {
							path: { room_id: ctx.room!.id, user_id: "@self" },
							query: { soft: false },
						},
					},
				);
			}),
	];
}

function voiceCommands(_ctx: ChatCtx, api: Api): Command[] {
	const isVoiceChannel = (type: string) =>
		(VOICE_CHANNEL_TYPES as readonly string[]).includes(type);

	return [
		command("tp")
			.description(
				"Connect to a voice channel or join the voice channel a user is in",
			)
			.option("string", (b) =>
				b
					.name("target")
					.description("A user or voice/broadcast/DM/GDM channel")
					.autocomplete(
						{ type: "channel", channelTypes: [...VOICE_CHANNEL_TYPES] },
						{ type: "user", inVoice: true },
					)
					.required(),
			)
			.executes(async (ctx) => {
				const target = ctx.args.target?.trim();
				if (!target || !ctx.voice) return;

				// 1. Explicit channel mention `<#channel_id>`
				const channelMention = /^<#([^>]+)>$/.exec(target);
				if (channelMention) {
					const ch = api.channels.cache.get(channelMention[1]);
					if (ch && isVoiceChannel(ch.type)) {
						await ctx.voice.selectChannel(ch.id);
					}
					return;
				}

				// 2. User ID (resolved from `<@user_id>`, ID, or username/nickname)
				const voiceState = api.voiceStates.get(target);
				if (voiceState) {
					await ctx.voice.selectChannel(voiceState.channel_id);
					return;
				}
				if (api.users.cache.get(target)) {
					console.error(`User is not in a voice channel: ${target}`);
					return;
				}

				// 3. Direct channel ID
				const directChannel = api.channels.cache.get(target);
				if (directChannel && isVoiceChannel(directChannel.type)) {
					await ctx.voice.selectChannel(directChannel.id);
					return;
				}

				// 4. Channel by name (prefer current room, then any DM/GDM/voice channel)
				const selfId = api.users.cache.get("@self")?.id;
				const roomId = ctx.channel.room_id;
				const matchesName = (c: {
					type: string;
					name?: string | null;
					auto_name?: string | null;
					recipients?: { id: string; name: string }[];
				}) => {
					if (!isVoiceChannel(c.type)) return false;
					if (c.name === target || c.auto_name === target) return true;
					if (c.type === "Dm" && c.recipients?.length) {
						const other =
							c.recipients.find((r) => r.id !== selfId) ?? c.recipients[0];
						return other?.name === target;
					}
					return false;
				};

				const channels = [...api.channels.cache.values()];
				const matched =
					channels.find((c) => c.room_id === roomId && matchesName(c)) ??
					channels.find((c) => matchesName(c));
				if (matched) {
					await ctx.voice.selectChannel(matched.id);
				}
			}),

		command("gommage")
			.description("Disconnect all users from your current voice channel")
			.option("string", (b) =>
				b.name("reason").description("The reason for disconnecting everyone"),
			)
			.requires((b) => b.permission("VoiceMove"))
			.executes(async (ctx) => {
				const channelId =
					api.voiceState?.channel_id ??
					(isVoiceChannel(ctx.channel.type) ? ctx.channel.id : undefined);
				if (!channelId) return;

				const reason = ctx.args.reason;
				await api.client.http.DELETE("/api/v1/voice/{channel_id}/member", {
					params: { path: { channel_id: channelId } },
					headers: reason ? { "X-Reason": reason } : {},
				});
			}),
	];
}
