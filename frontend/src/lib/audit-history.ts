import type { AuditLogChange, AuditLogEntry } from "sdk";

const MERGE_WINDOW_MS = 5 * 60 * 1000;

// A channel id alone isn't a target: two overwrites can affect different roles
// in the same channel. Keep all identifying metadata except the actual diff.
function target(entry: AuditLogEntry) {
	if (!entry.type.endsWith("Update") || !("metadata" in entry)) return;
	const fields = Object.entries(entry.metadata)
		.filter(([key]) => key !== "changes")
		.sort(([a], [b]) => a.localeCompare(b));
	if (!fields.length && entry.type !== "RoomUpdate") return;
	return JSON.stringify(fields);
}

export type AuditGroup = {
	first: AuditLogEntry;
	entries: AuditLogEntry[];
};

// Only group consecutive edits. Bound the full group, not just each adjacent
// pair, and keep the original entries intact for the detailed history.
export function groupAuditEntries(entries: AuditLogEntry[]): AuditGroup[] {
	const groups: AuditGroup[] = [];
	let previousTarget: string | undefined;
	for (const entry of entries) {
		const group = groups.at(-1);
		const first = group?.first;
		const key = target(entry);
		if (
			group &&
			first &&
			key !== undefined &&
			key === previousTarget &&
			first.type === entry.type &&
			first.room_id === entry.room_id &&
			first.user_id === entry.user_id &&
			first.application_id === entry.application_id &&
			first.session_id === entry.session_id &&
			first.reason === entry.reason &&
			first.status === "Success" &&
			entry.status === "Success" &&
			Math.abs(Date.parse(entry.started_at) - Date.parse(first.started_at)) <=
				MERGE_WINDOW_MS
		) {
			group.entries.push(entry);
		} else {
			groups.push({ first: entry, entries: [entry] });
		}
		previousTarget = key;
	}
	return groups;
}

export function changesOf(entry: AuditLogEntry): AuditLogChange[] {
	return "metadata" in entry && "changes" in entry.metadata
		? (entry.metadata.changes ?? [])
		: [];
}

// Pages are newest first. Show the net change while preserving every original
// edit (including intermediate values and reversions) in the history disclosure.
export function summarizeChanges(entries: AuditLogEntry[]) {
	const byField = new Map<string, AuditLogChange>();
	for (const entry of entries) {
		for (const change of changesOf(entry)) {
			const newer = byField.get(change.key);
			byField.set(change.key, newer ? { ...newer, old: change.old } : change);
		}
	}
	return Array.from(byField.values()).filter(
		(c) => JSON.stringify(c.old) !== JSON.stringify(c.new),
	);
}

export function idChanges(change: AuditLogChange) {
	const ids = (v: unknown) =>
		Array.isArray(v) ? v.filter((s): s is string => typeof s === "string") : [];
	const before = new Set(ids(change.old));
	const after = new Set(ids(change.new));
	const added = [...after].filter((id) => !before.has(id));
	const removed = [...before].filter((id) => !after.has(id));
	const order = [...after];
	return {
		added,
		removed,
		reordered:
			!added.length &&
			!removed.length &&
			[...before].some((id, i) => order[i] !== id),
	};
}
