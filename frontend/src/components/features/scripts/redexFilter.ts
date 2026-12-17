import fuzzysort from "fuzzysort";
import type { Redex } from "sdk";

export type RedexFilterKey = "status" | "input" | "sort";
export type RedexStatusKey = "Draft" | "Valid" | "Invalid" | "Processing";
export type RedexInputKey = "Http" | "Manual" | "Event" | "None";
export type RedexSortKey = "deployed" | "created" | "name";

export type ParsedToken = {
	raw: string;
	negated: boolean;
	key: RedexFilterKey;
	value: string;
	valid: boolean;
	start: number;
	end: number;
};

export type RedexFilterChipSpan = {
	from: number;
	to: number;
	keyFrom: number;
	keyTo: number;
	valueFrom: number;
	valueTo: number;
	key: RedexFilterKey;
	value: string;
	negated: boolean;
	valid: boolean;
	followedBySpace: boolean;
};

export type RedexPendingKeySpan = {
	from: number;
	to: number;
	key: RedexFilterKey;
	negated: boolean;
};

export type ActiveRedexToken = {
	start: number;
	end: number;
	raw: string;
	negated: boolean;
	key: RedexFilterKey | null;
	hasColon: boolean;
	valuePrefix: string;
	tokenLower: string;
};

export type ParsedRedexFilter = {
	statuses: RedexStatusKey[];
	excludedStatuses: RedexStatusKey[];
	inputs: RedexInputKey[];
	excludedInputs: RedexInputKey[];
	sort: RedexSortKey;
	explicitSort: boolean;
	text: string;
	tokens: ParsedToken[];
};

export type RedexFilterValueDef = {
	value: string;
	label: string;
	description: string;
};

export type RedexFilterDef = {
	key: RedexFilterKey;
	label: string;
	desc: string;
	values: readonly RedexFilterValueDef[];
};

export type RedexSearchPreset = {
	label: string;
	query: string;
};

export const REDEX_STATUS_LABELS: Record<RedexStatusKey, string> = {
	Draft: "Draft",
	Valid: "Deployed",
	Invalid: "Deploy failed",
	Processing: "Processing",
};

const STATUS_ALIASES: Record<string, RedexStatusKey> = {
	deployed: "Valid",
	valid: "Valid",
	draft: "Draft",
	failed: "Invalid",
	invalid: "Invalid",
	processing: "Processing",
};

const STATUS_CANONICAL: Record<string, string> = {
	deployed: "deployed",
	valid: "deployed",
	draft: "draft",
	failed: "failed",
	invalid: "failed",
	processing: "processing",
};

const INPUT_ALIASES: Record<string, RedexInputKey> = {
	http: "Http",
	manual: "Manual",
	event: "Event",
	none: "None",
};

const SORT_ALIASES: Record<string, RedexSortKey> = {
	deployed: "deployed",
	recent: "deployed",
	created: "created",
	name: "name",
};

export const REDEX_FILTER_DEFS: readonly RedexFilterDef[] = [
	{
		key: "status",
		label: "By deploy status",
		desc: "status:deployed",
		values: [
			{
				value: "deployed",
				label: "Deployed",
				description: "Latest deploy is valid",
			},
			{
				value: "draft",
				label: "Draft",
				description: "Never deployed yet",
			},
			{
				value: "failed",
				label: "Deploy failed",
				description: "Latest deploy failed",
			},
			{
				value: "processing",
				label: "Processing",
				description: "Deploy in progress",
			},
		],
	},
	{
		key: "input",
		label: "By handler input",
		desc: "input:http",
		values: [
			{
				value: "http",
				label: "HTTP",
				description: "Has HTTP site endpoint",
			},
			{
				value: "manual",
				label: "Manual",
				description: "Has manual trigger handler",
			},
			{
				value: "event",
				label: "Event",
				description: "Has event handler",
			},
			{
				value: "none",
				label: "None",
				description: "No detected inputs",
			},
		],
	},
	{
		key: "sort",
		label: "Sort order",
		desc: "sort:created",
		values: [
			{
				value: "deployed",
				label: "Last deployed",
				description: "Last deployed first, drafts after",
			},
			{
				value: "created",
				label: "Newest created",
				description: "Newest created first",
			},
			{
				value: "name",
				label: "Name",
				description: "Alphabetical by name",
			},
		],
	},
];

export const REDEX_SEARCH_PRESETS: readonly RedexSearchPreset[] = [
	{ label: "Deployed HTTP sites", query: "status:deployed input:http" },
	{ label: "Manual triggers", query: "input:manual" },
	{ label: "Failed deploys", query: "status:failed" },
	{ label: "Drafts", query: "status:draft" },
	{ label: "Newest created", query: "sort:created" },
];

export function canonicalizeRedexFilterToken(
	raw: string,
): { key: RedexFilterKey; value: string; negated: boolean } | null {
	const match = /^(-?)(status|input|sort):(\S+)$/i.exec(raw);
	if (!match) return null;
	const negated = match[1] === "-";
	const key = match[2]!.toLowerCase() as RedexFilterKey;
	const valueLower = match[3]!.toLowerCase();

	if (key === "status") {
		const canonical = STATUS_CANONICAL[valueLower];
		return canonical ? { key, value: canonical, negated } : null;
	}
	if (key === "input") {
		return INPUT_ALIASES[valueLower]
			? { key, value: valueLower, negated }
			: null;
	}
	if (!negated && SORT_ALIASES[valueLower]) {
		return { key, value: SORT_ALIASES[valueLower], negated: false };
	}
	return null;
}

/**
 * Extracts exact character spans for CM6 chip decorations and atomic ranges
 * directly from the raw search string.
 */
export function extractRedexTokenSpans(raw: string): {
	chips: RedexFilterChipSpan[];
	pendingKeys: RedexPendingKeySpan[];
} {
	const chips: RedexFilterChipSpan[] = [];
	const pendingKeys: RedexPendingKeySpan[] = [];

	const regex = /\S+/g;
	for (const match of raw.matchAll(regex)) {
		const token = match[0];
		const from = match.index ?? 0;
		const to = from + token.length;
		const parsed = /^(-?)(status|input|sort):(.*)$/i.exec(token);
		if (!parsed) continue;

		const negated = parsed[1] === "-";
		const key = parsed[2]!.toLowerCase() as RedexFilterKey;
		const value = parsed[3] ?? "";
		const colonIdx = raw.indexOf(":", from);
		if (colonIdx === -1 || colonIdx >= to) continue;

		if (!value) {
			pendingKeys.push({ from, to, key, negated });
			continue;
		}

		const canon = canonicalizeRedexFilterToken(token);
		const followedBySpace = to < raw.length && /\s/.test(raw[to] ?? "");

		chips.push({
			from,
			to,
			keyFrom: from,
			keyTo: colonIdx + 1,
			valueFrom: colonIdx + 1,
			valueTo: to,
			key,
			value: value.toLowerCase(),
			negated: key === "sort" ? false : negated,
			valid: Boolean(canon),
			followedBySpace,
		});
	}

	return { chips, pendingKeys };
}

/**
 * Computes the atomic deletion span for Backspace or Delete when the caret sits
 * at (or immediately after the single separator space of) a valid filter chip.
 */
export function getAtomicChipDeleteRange(
	raw: string,
	head: number,
	direction: "backward" | "forward",
): { from: number; to: number } | null {
	const { chips } = extractRedexTokenSpans(raw);
	for (const chip of chips) {
		if (!chip.valid) continue;

		if (direction === "backward") {
			if (head === chip.to + 1 && raw[chip.to] === " ") {
				return { from: chip.from, to: chip.to + 1 };
			}
			if (head === chip.to) {
				if (
					chip.to < raw.length &&
					raw[chip.to] === " " &&
					(chip.from === 0 || raw[chip.from - 1] === " ")
				) {
					return { from: chip.from, to: chip.to + 1 };
				}
				return { from: chip.from, to: chip.to };
			}
			if (head > chip.from && head < chip.to) {
				return { from: chip.from, to: chip.to };
			}
		} else {
			if (head === chip.from) {
				if (chip.to < raw.length && raw[chip.to] === " ") {
					return { from: chip.from, to: chip.to + 1 };
				}
				if (
					chip.from > 0 &&
					raw[chip.from - 1] === " " &&
					chip.to === raw.length
				) {
					return { from: chip.from - 1, to: chip.to };
				}
				return { from: chip.from, to: chip.to };
			}
			if (head > chip.from && head < chip.to) {
				return { from: chip.from, to: chip.to };
			}
		}
	}
	return null;
}

export function getActiveRedexToken(
	raw: string,
	caret: number,
): ActiveRedexToken {
	const safeCaret = Math.max(0, Math.min(raw.length, caret));
	let start = safeCaret;
	while (start > 0 && !/\s/.test(raw[start - 1] ?? "")) start--;
	let end = safeCaret;
	while (end < raw.length && !/\s/.test(raw[end] ?? "")) end++;

	const tokenRaw = raw.slice(start, end);
	const negated = tokenRaw.startsWith("-");
	const unsigned = negated ? tokenRaw.slice(1) : tokenRaw;
	const colonIdx = unsigned.indexOf(":");

	if (colonIdx > 0) {
		const candidate = unsigned.slice(0, colonIdx).toLowerCase();
		if (
			candidate === "status" ||
			candidate === "input" ||
			candidate === "sort"
		) {
			return {
				start,
				end,
				raw: tokenRaw,
				negated: candidate === "sort" ? false : negated,
				key: candidate,
				hasColon: true,
				valuePrefix: unsigned.slice(colonIdx + 1).toLowerCase(),
				tokenLower: unsigned.toLowerCase(),
			};
		}
	}

	return {
		start,
		end,
		raw: tokenRaw,
		negated,
		key: null,
		hasColon: false,
		valuePrefix: unsigned.toLowerCase(),
		tokenLower: unsigned.toLowerCase(),
	};
}

export function applyRedexTokenCompletion(
	raw: string,
	active: Pick<ActiveRedexToken, "start" | "end" | "negated">,
	insertWithoutNegation: string,
	appendSpace: boolean,
): { nextValue: string; nextCaret: number } {
	const isSort = insertWithoutNegation.startsWith("sort:");
	const prefix = active.negated && !isSort ? "-" : "";

	const workingRaw = raw;
	const start = active.start;
	const end = active.end;

	// Replace any existing sort: token when inserting a new sort: value so only one sort chip exists.
	if (isSort && appendSpace) {
		const before = workingRaw.slice(0, start);
		const after = workingRaw.slice(end);
		const cleanBefore = before
			.replace(/(?:^|\s)sort:\S*/gi, " ")
			.replace(/^\s+/, "");
		const cleanAfter = after.replace(/(?:^|\s)sort:\S*/gi, " ");
		const needsLeadingSpace =
			cleanBefore.length > 0 && !/\s$/.test(cleanBefore);
		const alreadyHasSpaceAfter = /^\s/.test(cleanAfter);
		const spaceSuffix = !alreadyHasSpaceAfter ? " " : "";
		const inserted = `${needsLeadingSpace ? " " : ""}${insertWithoutNegation}${spaceSuffix}`;
		const nextValue = `${cleanBefore}${inserted}${cleanAfter}`;
		const nextCaret =
			cleanBefore.length + inserted.length + (alreadyHasSpaceAfter ? 1 : 0);
		return { nextValue, nextCaret };
	}

	const tailAfter = workingRaw.slice(end);
	const alreadyHasSpaceAfter = tailAfter.startsWith(" ");
	const spaceSuffix = appendSpace && !alreadyHasSpaceAfter ? " " : "";
	const inserted = `${prefix}${insertWithoutNegation}${spaceSuffix}`;
	const nextValue = `${workingRaw.slice(0, start)}${inserted}${tailAfter}`;
	const nextCaret =
		start + inserted.length + (appendSpace && alreadyHasSpaceAfter ? 1 : 0);
	return { nextValue, nextCaret };
}

export const redexDisplayName = (r: Redex): string =>
	r.latest_deploy?.metadata.name || r.shortname;

export const redexStatus = (r: Redex): RedexStatusKey =>
	r.latest_deploy?.status.type ?? "Draft";

export function parseRedexFilter(query: string): ParsedRedexFilter {
	const statuses: RedexStatusKey[] = [];
	const excludedStatuses: RedexStatusKey[] = [];
	const inputs: RedexInputKey[] = [];
	const excludedInputs: RedexInputKey[] = [];
	let sort: RedexSortKey = "deployed";
	let explicitSort = false;
	const tokens: ParsedToken[] = [];
	const textParts: string[] = [];

	const regex = /\S+/g;
	for (const match of query.matchAll(regex)) {
		const raw = match[0];
		const start = match.index ?? 0;
		const end = start + raw.length;
		const tokenMatch = /^(-?)(status|input|sort):(.*)$/i.exec(raw);
		if (!tokenMatch) {
			textParts.push(raw);
			continue;
		}

		const negated = tokenMatch[1] === "-";
		const key = tokenMatch[2]!.toLowerCase() as RedexFilterKey;
		const value = tokenMatch[3]!.toLowerCase();

		if (key === "status") {
			const mapped = STATUS_ALIASES[value];
			const valid = Boolean(mapped);
			tokens.push({ raw, negated, key, value, valid, start, end });
			if (mapped) {
				if (negated) excludedStatuses.push(mapped);
				else statuses.push(mapped);
			}
			continue;
		}

		if (key === "input") {
			const mapped = INPUT_ALIASES[value];
			const valid = Boolean(mapped);
			tokens.push({ raw, negated, key, value, valid, start, end });
			if (mapped) {
				if (negated) excludedInputs.push(mapped);
				else inputs.push(mapped);
			}
			continue;
		}

		const mappedSort = !negated ? SORT_ALIASES[value] : undefined;
		const valid = Boolean(mappedSort);
		tokens.push({ raw, negated, key, value, valid, start, end });
		if (mappedSort) {
			sort = mappedSort;
			explicitSort = true;
		}
	}

	return {
		statuses,
		excludedStatuses,
		inputs,
		excludedInputs,
		sort,
		explicitSort,
		text: textParts.join(" ").trim(),
		tokens,
	};
}

function matchesInputKey(redex: Redex, key: RedexInputKey): boolean {
	if (key === "None") return redex.handlers.length === 0;
	return redex.handlers.some((h) => h.type === key);
}

export function filterAndSortRedexes(
	items: Redex[],
	parsed: ParsedRedexFilter,
): Redex[] {
	const hasInvalidNonEmptyToken = parsed.tokens.some(
		(t) => !t.valid && t.value.length > 0 && t.key !== "sort",
	);
	if (hasInvalidNonEmptyToken) return [];

	const filtered = items.filter((r) => {
		const st = redexStatus(r);
		if (parsed.statuses.length > 0 && !parsed.statuses.includes(st)) {
			return false;
		}
		if (parsed.excludedStatuses.includes(st)) {
			return false;
		}
		if (
			parsed.inputs.length > 0 &&
			!parsed.inputs.some((k) => matchesInputKey(r, k))
		) {
			return false;
		}
		if (parsed.excludedInputs.some((k) => matchesInputKey(r, k))) {
			return false;
		}
		return true;
	});

	const matched = parsed.text
		? fuzzysort
				.go(parsed.text, filtered, {
					key: (r) =>
						[
							redexDisplayName(r),
							r.shortname,
							r.latest_deploy?.metadata.description,
							...r.handlers.flatMap((h) => [h.type, h.label, h.id]),
						].join(" "),
				})
				.map((m) => m.obj)
		: [...filtered];

	return matched.sort((a, b) => {
		if (parsed.sort === "name") {
			return redexDisplayName(a).localeCompare(redexDisplayName(b));
		}
		if (parsed.sort === "created") {
			return b.created_at.localeCompare(a.created_at);
		}
		// sort:deployed — deployed redexes newest-deploy first, then drafts newest-created first
		const aDeployed = a.latest_deploy?.created_at;
		const bDeployed = b.latest_deploy?.created_at;
		if (aDeployed && bDeployed) return bDeployed.localeCompare(aDeployed);
		if (aDeployed && !bDeployed) return -1;
		if (!aDeployed && bDeployed) return 1;
		return b.created_at.localeCompare(a.created_at);
	});
}
