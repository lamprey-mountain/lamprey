import { expect, test } from "@playwright/test";
import type { AuditLogEntry } from "sdk";
import {
	groupAuditEntries,
	idChanges,
	summarizeChanges,
} from "../src/lib/audit-history";

function edit(
	minutes: number,
	channel = "thread",
	oldValue: unknown = "one",
	newValue: unknown = "two",
): AuditLogEntry {
	const at = new Date(minutes * 60000).toISOString();
	return {
		id: `entry-${minutes}`,
		room_id: "room",
		user_id: "actor",
		started_at: at,
		ended_at: at,
		type: "ChannelUpdate",
		status: "Success",
		metadata: {
			channel_type: "ThreadForum2",
			channel_id: channel,
			changes: [{ key: "name", old: oldValue, new: newValue }],
		},
	};
}

test("newest-first edits stay within one five minute window", () => {
	const entries = [edit(9), edit(6), edit(4), edit(3), edit(-20)];
	const groups = groupAuditEntries(entries);
	expect(groups.map((g) => g.entries.length)).toEqual([3, 1, 1]);
	expect(groups.flatMap((g) => g.entries)).toEqual(entries);
	expect(groupAuditEntries([edit(6), edit(0)])).toHaveLength(2);
});

test("only adjacent successful edits by the same actor on the same target merge", () => {
	const first = edit(2),
		other = edit(1);
	for (const row of [
		edit(1, "other"),
		{ ...other, room_id: "elsewhere" },
		{ ...other, user_id: "someone" },
		{ ...other, session_id: "different" },
		{ ...other, application_id: "bot" },
		{ ...other, reason: "moderation" },
		{ ...other, status: "Failed" as const },
		{ ...other, started_at: "invalid" },
	]) {
		expect(groupAuditEntries([first, row, edit(0)])).toHaveLength(3);
	}
	const overwrite = (id: string): AuditLogEntry => ({
		...other,
		type: "PermissionOverwriteUpdate",
		metadata: {
			channel_id: "thread",
			overwrite_id: id,
			type: "Role",
			changes: [],
		},
	});
	expect(groupAuditEntries([overwrite("a"), overwrite("b")])).toHaveLength(2);
});

test("summaries preserve false, zero and empty values and don't erase reverted edits", () => {
	const before = edit(1, "thread", false, 0),
		after = edit(2, "thread", 0, "");
	expect(summarizeChanges([after, before])).toEqual([
		{ key: "name", old: false, new: "" },
	]);
	const original = [edit(3, "thread", "", false), after, before];
	const history = structuredClone(original);
	expect(summarizeChanges(original)).toEqual([]);
	expect(original).toEqual(history);
});

test("a pin reorder is different from a tag replacement", () => {
	expect(
		idChanges({ key: "pinned_thread_ids", old: ["a", "b"], new: ["b", "a"] }),
	).toEqual({ added: [], removed: [], reordered: true });
	expect(idChanges({ key: "tags", old: ["a", "b"], new: ["a", "c"] })).toEqual({
		added: ["c"],
		removed: ["b"],
		reordered: false,
	});
});
