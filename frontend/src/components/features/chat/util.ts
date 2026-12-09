import type { MessageVersion } from "ts-sdk";
import type { MessageRange } from "@/api/services/MessagesService";
import type { MessageT } from "@/types";
import { getMessageOverrideName, getMsgTs } from "@/utils/general";

export function highlight(el: Element) {
	el.getAnimations().forEach((a) => a.cancel());
	el.animate(
		[
			{
				boxShadow: "4px 0 0 -1px inset oklch(var(--color-highlight))",
				backgroundColor: "oklch(var(--color-highlight) / 0.15)",
				offset: 0,
			},
			{
				boxShadow: "4px 0 0 -1px inset oklch(var(--color-highlight))",
				backgroundColor: "oklch(var(--color-highlight) / 0.15)",
				offset: 0.8,
			},
			{
				boxShadow: "none",
				backgroundColor: "transparent",
				offset: 1,
			},
		],
		{
			duration: 2000,
		},
	);
}

export function shouldSplit(a: MessageT, b: MessageT) {
	return shouldSplitInner(a, b);
}

function shouldSplitInner(a: MessageT, b: MessageT) {
	if (!isMarkdown2(a.latest_version)) return true;
	if (!isMarkdown2(b.latest_version)) return true;
	if (a.author_id !== b.author_id) return true;
	if (a.latest_version.reply_id) return true;
	if (getMessageOverrideName(a) !== getMessageOverrideName(b)) return true; // TODO: remove?
	const ts_a = getMsgTs(a);
	const ts_b = getMsgTs(b);
	if (+ts_a - +ts_b > 1000 * 60 * 5) return true;
	if (a.thread) return true;
	return false;
}

export type TimelineItemT2 = { key: string } & (
	| { type: "info"; header: boolean }
	| { type: "skeletons" }
	| { type: "spacer-mini" }
	| { type: "divider"; unread: boolean; date?: Date }
	| {
			type: "message";
			message: MessageT;
			separate: boolean;
			// editing: boolean;
	  }
);

export const estimateSize = (item: TimelineItemT2): number => {
	switch (item.type) {
		case "skeletons":
			// matches `.spacer { max-height: 600px }` in timeline.scss
			return 600;
		case "spacer-mini":
			return 0;
		case "info":
			return 120;
		case "divider":
			return 32;
		case "message": {
			let height = item.separate ? 52 : 24;
			const v = asMarkdown2(item.message.latest_version);
			if (v) {
				if (v.reply_id) height += 20;
				if (v.content) {
					const newlines = v.content.match(/\n/g)?.length ?? 0;
					const wrapped = Math.floor(v.content.length / 90);
					height += Math.min(Math.max(newlines, wrapped), 12) * 20;
				}
				if (v.attachments?.length) height += v.attachments.length * 200;
				if (v.embeds?.length) height += v.embeds.length * 120;
			}
			if (item.message.thread) height += 64;
			if (item.message.reactions?.length) height += 28;
			return height;
		}
	}
};

/** render messages to timeline items */
export function renderTimeline2(
	range: MessageRange,
	readMarkerId: string | null,
) {
	const out: Array<TimelineItemT2> = [];

	if (range.has_backwards) {
		out.push({ type: "skeletons", key: "skeletons-top" });
	} else {
		out.push({ type: "info", key: "info", header: true });
	}

	for (let i = 0; i < range.items.length; i++) {
		const msg = range.items[i];
		const prev = range.items[i - 1] as MessageT | undefined;

		const markerTime =
			prev && getMsgTs(msg).getDay() !== getMsgTs(prev).getDay();
		const markerUnread = prev?.id === readMarkerId;
		if (markerTime || markerUnread) {
			out.push({
				type: "divider",
				key: `divider-${msg.id}`,
				unread: markerUnread,
				date: markerTime ? getMsgTs(msg) : undefined,
			});
		}

		const separate = prev ? shouldSplit(msg, prev) : true;
		out.push({
			type: "message",
			key: `message-${msg.id}`,
			message: msg,
			separate,
		});
	}

	if (range.has_forward) {
		out.push({ type: "skeletons", key: "skeletons-bottom" });
	} else {
		out.push({ type: "spacer-mini", key: "spacer-mini" });
	}

	return out;
}

export interface VirtualItem {
	index: number;
	item: TimelineItemT2;
	offset: number;
	size: number;
	key: string;
}

export interface VirtualizerLayout {
	sizes: Float64Array;
	offsets: Float64Array;
	totalSize: number;
}

type MessageVersionWithMarkdown = MessageVersion & {
	type: "DefaultMarkdown" | "ThreadInitial";
};

// TODO: add doc comments

export const isMarkdown2 = (
	v: MessageVersion,
): v is MessageVersionWithMarkdown =>
	v.type === "DefaultMarkdown" || v.type === "ThreadInitial";

export const asMarkdown2 = (
	v: MessageVersion,
): MessageVersionWithMarkdown | null => (isMarkdown2(v) ? v : null);

export const isMarkdown = (
	ty: MessageVersion["type"],
): ty is "DefaultMarkdown" =>
	ty === "DefaultMarkdown" || ty === "ThreadInitial";
