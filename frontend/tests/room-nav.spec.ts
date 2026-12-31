import { expect, test } from "@playwright/test";
import type { Preferences } from "sdk";
import {
	createRoomNavPreferences,
	findRoomNavView,
	readRoomNav,
	updateRoomNavView,
} from "../src/lib/room-nav";
import type { RoomNavConfig, RoomNavView } from "../src/types/room-nav";

const view: RoomNavView = {
	type: "view",
	id: "v",
	name: "reading",
	uncategorized_channels: [{ id: "c" }],
	categories: [{ name: "news", channels: [{ id: "n", nickname: "daily" }] }],
};
const config: RoomNavConfig = [
	{
		type: "folder",
		id: "f",
		name: "work",
		items: [{ type: "room", room_id: "a" }, view, { type: "room", room_id: "b" }],
	},
	{ ...view, id: "outside" },
];

test("mixed folders preserve order and use the same tags as top-level entries", () => {
	const prefs = { frontend: { theme: "dark" } } as Preferences;
	const saved = createRoomNavPreferences(prefs, config);
	expect(saved.frontend.room_sidebar).toMatchObject([
		{ type: "Folder", items: [{ type: "Room" }, { type: "View" }, { type: "Room" }] },
		{ type: "View" },
	]);
	expect(saved.frontend.theme).toBe("dark");
	expect(prefs.frontend.room_sidebar).toBeUndefined();
	expect(readRoomNav(saved)).toEqual(config);
});

test("view edits stay in the folder and deletion removes only the target", () => {
	const next = updateRoomNavView(config, "v", (item) => ({ ...item, name: "later" }))!;
	expect(findRoomNavView(next, "v")?.name).toBe("later");
	expect(findRoomNavView(config, "v")?.name).toBe("reading");
	expect(next).toHaveLength(2);
	expect(updateRoomNavView(next, "v", () => null)).toEqual([
		{ ...config[0], items: [{ type: "room", room_id: "a" }, { type: "room", room_id: "b" }] },
		config[1],
	]);
	expect(updateRoomNavView([{ type: "folder", id: "f", name: "work", items: [view] }], "v", () => null)).toEqual([]);
});
