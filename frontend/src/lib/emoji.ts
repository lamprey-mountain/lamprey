import {
	type CoreFile,
	emojiUrl,
	getEmojiHex,
	getEmojiString,
	getLangUrl,
	type LabelsFile,
} from "@lamprey/emoji";
import { go } from "fuzzysort";
import { createMemo, createResource } from "solid-js";

export { getEmojiHex, getEmojiString };

export type EmojiData = {
	char: string;
	label: string;
	hexcode: string;
	order: number;
	group: number;
	shortcodes: string[];
	spritesheetX: number;
	spritesheetY: number;
};

export const [rawEmojiResource] = createResource(async () => {
	const data: CoreFile = await fetch(emojiUrl).then((r) => r.json());
	return data;
});

export const [emojiLabels] = createResource(async () => {
	const data: LabelsFile = await fetch(getLangUrl("en")!).then((r) => r.json());
	return data;
});

export const emojiDimensions = createMemo(() => {
	const data = rawEmojiResource();
	if (!data) return { cols: 1, rows: 1 };
	return { cols: data.cols || 1, rows: data.rows || 1 };
});

export const emojiResource = createMemo((): Map<string, EmojiData> => {
	const data = rawEmojiResource();
	const labels = emojiLabels();
	const emoji = new Map();
	if (!data || !labels) return emoji;

	// Sprites and labels can disagree on the emoji presentation selector.
	// Keep the actual sprite key and inserted character intact.
	const names = new Map<string, Set<string>>();
	const key = (hex: string) => hex.toUpperCase().replaceAll("-FE0F", "");
	for (const { u, s } of labels.shortcodes) {
		const k = key(u);
		const aliases = names.get(k) ?? new Set<string>();
		for (const name of s) aliases.add(name);
		names.set(k, aliases);
	}

	for (const e of data.emoji) {
		const k = key(e.u);
		const aliases = names.get(k) ?? new Set<string>();
		if (k === "2764") aliases.add("red_heart").add("heart");
		const shortcodes = [...aliases];
		emoji.set(e.u, {
			char: getEmojiString(e.u),
			label: shortcodes[0] ?? e.u, // Fallback to hexcode
			hexcode: e.u,
			order: e.o,
			group: e.g ?? 8,
			shortcodes,
			spritesheetX: e.x,
			spritesheetY: e.y,
		});
	}

	return emoji;
});

// Rank each name separately; let each emoji take only its best slot, even
// when several aliases match. Limit the list *after* deduplication.
export function searchEmoji<T>(
	query: string,
	items: T[],
	labels: (item: T) => string[],
	limit = Infinity,
): Array<{ obj: T; score: number }> {
	const q = query.trim().replace(/^:|:$/g, "");
	if (!q) return items.slice(0, limit).map((obj) => ({ obj, score: 0 }));
	const candidates = items.flatMap((item) =>
		labels(item).map((name) => ({ item, name }))
	);
	const found = new Map<T, number>();
	for (const hit of go(q, candidates, { key: "name" })) {
		const { item } = hit.obj;
		if (!found.has(item)) found.set(item, hit.score);
		if (found.size >= limit) break;
	}
	return Array.from(found, ([obj, score]) => ({ obj, score }));
}
