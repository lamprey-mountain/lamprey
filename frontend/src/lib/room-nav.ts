import type { api, Preferences } from "sdk";
import type { RoomNavItem, RoomNavView } from "@/types/room-nav";

type ViewChannel = api["ViewChannel"];
type ViewCategory = api["ViewCategory"];

// Rust's Toplevel::Item is untagged. The generated Toplevel type instead
// intersects { type: "Item" } with { type: "Room" | "View" } (never).
// Keep that mismatch here; the rail and its drag targets use lowercase tags.
type SidebarEntry =
	| api["Item"]
	| (api["Folder"] & { type: "Folder"; color?: string | null });

export const readRoomNav = (prefs: Preferences): RoomNavItem[] => {
	const sidebar: SidebarEntry[] = prefs.frontend.room_sidebar ?? [];
	const result: RoomNavItem[] = [];
	for (const item of sidebar) {
		switch (item.type) {
			case "Room":
				result.push({ ...item, type: "room" });
				break;
			case "View":
				result.push({ ...item, type: "view" });
				break;
			case "Folder": {
				// The rail only supports rooms inside folders. Surface any
				// nested views next to their folder rather than losing them.
				const rooms: { type: "room"; room_id: string }[] = [];
				result.push({
					...item,
					type: "folder",
					color: item.color ?? undefined,
					items: rooms,
				});
				for (const child of item.items) {
					if (child.type === "View") result.push({ ...child, type: "view" });
					else rooms.push({ ...child, type: "room" });
				}
				break;
			}
		}
	}
	return result;
};

export const withRoomNav = (
	prefs: Preferences,
	config: RoomNavItem[],
): Preferences => {
	const sidebar = config.map((item): SidebarEntry => {
		switch (item.type) {
			case "room":
				return { ...item, type: "Room" };
			case "view":
				return {
					...item,
					type: "View",
					uncategorized_channels: item.uncategorized_channels ?? [],
					categories: item.categories ?? [],
				};
			case "folder":
				return {
					...item,
					type: "Folder",
					items: item.items.map((room) => ({ ...room, type: "Room" as const })),
				};
		}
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

export const updateRoomNavView = (
	config: RoomNavItem[] | undefined,
	viewId: string,
	update: (view: RoomNavView) => RoomNavView | null,
): RoomNavItem[] | null => {
	if (!config) return null;

	let changed = false;
	const next: RoomNavItem[] = [];
	for (const item of config) {
		if (item.type !== "view" || item.id !== viewId) {
			next.push(item);
			continue;
		}
		changed = true;
		const updated = update(item);
		if (updated) next.push(updated);
	}

	return changed ? next : null;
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
