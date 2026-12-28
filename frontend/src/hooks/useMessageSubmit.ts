import { isRatelimitError, ratelimitFromError } from "sdk";
import { useApi, useChannels } from "@/api";
import { useCtx } from "@/app/context";
import { useVoice } from "@/components/features/voice/context";
import type { SlashCommands } from "@/lib/commands/registry";

export function useMessageSubmit(
	channel_id: string | (() => string),
	slashCommands?: SlashCommands,
) {
	const ctx = useCtx();
	const commands = slashCommands ?? ctx.slashCommands;
	const api2 = useApi();
	const channels2 = useChannels();
	const store = useApi();
	const [, voice] = useVoice();

	return async (
		text: string,
		bypassSlowmode?: boolean,
		target_channel_id?: string,
	) => {
		const cid = typeof channel_id === "function" ? channel_id() : channel_id;
		const dest = target_channel_id ?? cid;

		const channelContext = ctx.channel_contexts.get(cid);
		const [ch, chUpdate] = channelContext ?? [null, null];

		if (text.startsWith("/")) {
			await commands.run(ctx, api2, channels2, dest, text, store, voice);
			return true;
		}

		const atts = ch?.attachments ?? [];
		const reply_id = ch?.reply_id;
		if (text.length === 0 && atts.length === 0) return false;
		if (!atts.every((i) => i.status === "uploaded")) return false;

		const attachments = atts.map((i) => ({
			type: "Media" as const,
			media_id: i.media?.id,
			media: i.media, // ADDED for optimistic update
			spoiler: i.spoiler,
		})) as any;

		const channel = channels2.cache.get(dest);
		const messagesService = store.messages;

		messagesService
			.send(dest, {
				content: text || null,
				reply_id,
				attachments,
				embeds: [],
			})
			.catch((err: unknown) => {
				if (!isRatelimitError(err)) throw err;

				const info = ratelimitFromError(err);
				if (!info) return;

				chUpdate?.(
					"slowmode_expire_at",
					new Date(Date.now() + info.retry_after * 1000),
				);
			});

		if (channel?.slowmode_message && !bypassSlowmode) {
			const now = new Date();
			const expireAt = new Date(
				now.getTime() + channel.slowmode_message * 1000,
			);
			chUpdate?.("slowmode_expire_at", expireAt);
		}

		chUpdate?.("attachments", []);
		chUpdate?.("reply_id", undefined);
		return true;
	};
}
