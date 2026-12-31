import type { api, Preferences } from "sdk";
import type { RoomNavEntry, RoomNavItem, RoomNavView } from "@/types/room-nav";

type ViewChannel = api["ViewChannel"];
type ViewCategory = api["ViewCategory"];

// Rust's Toplevel::Item is untagged. The generated Toplevel type instead
// intersects { type: "Item" } with { type: "Room" | "View" } (never).
// Keep that mismatch here; the rail and its drag targets use lowercase tags.
type SidebarEntry =
	| api["Item"]
	| (api["Folder"] & { type: "Folder"; color?: string | null });

const readEntry = (item: api["Item"]): RoomNavEntry =>
	item.type === "Room" ? { ...item, type: "room" } : { ...item, type: "view" };

export const readRoomNav = (prefs: Preferences): RoomNavItem[] => {
	const sidebar: SidebarEntry[] = prefs.frontend.room_sidebar ?? [];
	return sidebar.map((item): RoomNavItem => {
		if (item.type !== "Folder") return readEntry(item);
		return {
			...item,
			type: "folder",
			color: item.color ?? undefined,
			items: item.items.map(readEntry),
		};
	});
};

const writeEntry = (item: RoomNavEntry): api["Item"] => {
	if (item.type === "room") return { ...item, type: "Room" };
	return {
		...item,
		type: "View",
		uncategorized_channels: item.uncategorized_channels ?? [],
		categories: item.categories ?? [],
	};
};

/** Return a copy with the new rail; the caller decides when to save it. */
export const createRoomNavPreferences = (
	prefs: Preferences,
	config: RoomNavItem[],
): Preferences => {
	const sidebar = config.map((item): SidebarEntry => {
		if (item.type !== "folder") return writeEntry(item);
		return { ...item, type: "Folder", items: item.items.map(writeEntry) };
	});
	return {
		...prefs,
		frontend: { ...prefs.frontend, room_sidebar: sidebar as api["Sidebar"] },
	};
};

export const VIEW_UNCATEGORIZED_KEY = "__view_uncategorized__";

/** the last channel the user viewed in a room, persisted in localStorage */
export const getLastViewedChannel = (roomId: string): string | null =>
	localStorage.getItem(`last_channel_${roomId}`);

export const setLastViewedChannel = (
	roomId: string,
	channelId: string,
): void => {
	localStorage.setItem(`last_channel_${roomId}`, channelId);
};

export const viewCategoryKey = (viewId: string, index: number) =>
	`view-category:${viewId}:${index}`;

export const viewCategoryIndex = (key: string | null) => {
	if (!key?.startsWith("view-category:")) return null;
	const index = Number(key.slice(key.lastIndexOf(":") + 1));
	return Number.isInteger(index) ? index : null;
};

export const findRoomNavView = (
	config: RoomNavItem[],
	viewId: string,
): RoomNavView | null => {
	for (const item of config) {
		const entries = item.type === "folder" ? item.items : [item];
		for (const entry of entries) {
			if (entry.type === "view" && entry.id === viewId) return entry;
		}
	}
	return null;
};

export const updateRoomNavView = (
	config: RoomNavItem[] | undefined,
	viewId: string,
	update: (view: RoomNavView) => RoomNavView | null,
): RoomNavItem[] | null => {
	if (!config) return null;
	const view = findRoomNavView(config, viewId);
	if (!view) return null;

	const updated = update(view);
	const next: RoomNavItem[] = [];
	for (const item of config) {
		if (item === view) {
			if (updated) next.push(updated);
		} else if (item.type === "folder" && item.items.includes(view)) {
			const items = item.items
				.map((child) => (child === view ? updated : child))
				.filter((child) => child !== null);
			if (items.length) next.push({ ...item, items });
		} else {
			next.push(item);
		}
	}
	return next;
};

export const getViewChannels = (view: RoomNavView) => {
	const result = [...(view.uncategorized_channels ?? [])];

	for (const category of view.categories ?? []) {
		if ("channels" in category) result.push(...category.channels);
		else result.push(category);
	}

	return result;
};

export const updateViewChannel = (
	view: RoomNavView,
	channelId: string,
	update: (channel: ViewChannel) => ViewChannel | null,
): RoomNavView => {
	const apply = (channel: ViewChannel) =>
		channel.id === channelId ? update(channel) : channel;

	const categories: ViewCategory[] = [];
	for (const category of view.categories ?? []) {
		if (!("channels" in category)) {
			const next = category.id === channelId ? update(category) : category;
			if (next) categories.push(next);
			continue;
		}

		categories.push({
			...category,
			channels: category.channels
				.map(apply)
				.filter((channel): channel is ViewChannel => channel !== null),
		});
	}

	return {
		...view,
		uncategorized_channels: (view.uncategorized_channels ?? [])
			.map(apply)
			.filter((channel): channel is ViewChannel => channel !== null),
		categories,
	};
};
