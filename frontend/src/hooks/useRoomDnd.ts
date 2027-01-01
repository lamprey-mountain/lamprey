import { debounce } from "@solid-primitives/scheduled";
import type { Room } from "sdk";
import { createMemo, createSignal } from "solid-js";
import type {
	RoomNavEntry,
	RoomNavItem,
	RoomNavMappedEntry,
	RoomNavMappedItem,
} from "@/types/room-nav";

type DndItem = { type: RoomNavItem["type"]; id: string };

type DndTarget = {
	id: string;
	position: "before" | "after" | "inside" | "create-folder";
};

type ItemLocation = {
	item: RoomNavItem;
	container: RoomNavItem[];
	index: number;
	parent: (RoomNavItem & { type: "folder" }) | null;
};

export interface RoomDndProps {
	getConfig: () => RoomNavItem[];
	setConfig: (newConfig: RoomNavItem[]) => void;
	getDefaultConfig: () => RoomNavItem[];
	rooms: () => Room[];
}

const itemId = (item: RoomNavItem) =>
	item.type === "room" ? item.room_id : item.id;

const findItem = (items: RoomNavItem[], id: string): ItemLocation | null => {
	for (let i = 0; i < items.length; i++) {
		const item = items[i];
		if (itemId(item) === id) {
			return { item, container: items, index: i, parent: null };
		}

		if (item.type === "folder") {
			for (let j = 0; j < item.items.length; j++) {
				const child = item.items[j];
				if (itemId(child) === id) {
					return { item: child, container: item.items, index: j, parent: item };
				}
			}
		}
	}

	return null;
};

const removeEmptyFolders = (config: RoomNavItem[]) =>
	config.filter((item) => item.type !== "folder" || item.items.length > 0);

const simulateDrop = (
	source: RoomNavItem[],
	fromId: string,
	target: DndTarget | null,
) => {
	if (!target) return source;

	const config = structuredClone(source);
	const from = findItem(config, fromId);
	if (!from || fromId === target.id) return source;

	if (target.id !== "end" && !findItem(config, target.id)) return source;

	from.container.splice(from.index, 1);

	if (target.id === "end") {
		config.push(from.item);
		return removeEmptyFolders(config);
	}

	const to = findItem(config, target.id);
	// The target was inside the item we just removed.
	if (!to) return source;

	if (target.position === "create-folder") {
		if (
			from.item.type === "folder" ||
			to.item.type === "folder" ||
			to.parent !== null
		) {
			return source;
		}

		const folder: RoomNavItem = {
			type: "folder",
			id: crypto.randomUUID(),
			name: "New Folder",
			items: [to.item, from.item],
		};

		to.container.splice(to.index, 1, folder);
		return removeEmptyFolders(config);
	}

	if (target.position === "inside") {
		if (from.item.type === "folder" || to.item.type !== "folder") {
			return source;
		}

		to.item.items.push(from.item);
		return removeEmptyFolders(config);
	}

	const insertAfter = target.position === "after" ? 1 : 0;

	if (to.parent) {
		if (from.item.type !== "folder") {
			to.container.splice(to.index + insertAfter, 0, from.item);
		} else {
			// Folders cannot nest. Anchor to the parent instead.
			const parent = findItem(config, to.parent.id);
			if (!parent) return source;
			parent.container.splice(parent.index + insertAfter, 0, from.item);
		}
	} else {
		to.container.splice(to.index + insertAfter, 0, from.item);
	}

	return removeEmptyFolders(config);
};

export const useRoomDnd = (props: RoomDndProps) => {
	const [dragging, setDragging] = createSignal<DndItem | null>(null);
	const [target, setTarget] = createSignal<DndTarget | null>(null);

	const configured = createMemo(() => {
		const config = props.getConfig();
		return config.length > 0 ? config : props.getDefaultConfig();
	});

	// The rendered list contains rooms that aren't in the saved config yet
	// (e.g. newly joined rooms). Include them so drops use the same list as the UI.
	const effectiveConfig = createMemo(() => {
		const config = configured();
		const placed = new Set<string>();

		for (const item of config) {
			if (item.type === "room") {
				placed.add(item.room_id);
			} else if (item.type === "folder") {
				for (const child of item.items) {
					if (child.type === "room") placed.add(child.room_id);
				}
			}
		}

		const unplaced: RoomNavItem[] = props
			.rooms()
			.filter((room) => !placed.has(room.id))
			.map((room) => ({ type: "room", room_id: room.id }));

		return unplaced.length > 0 ? [...unplaced, ...config] : config;
	});

	const previewedConfig = createMemo(() => {
		const fromId = dragging()?.id;
		if (!fromId) return effectiveConfig();
		return simulateDrop(effectiveConfig(), fromId, target());
	});

	const itemCache = new Map<string, RoomNavMappedItem>();

	const previewedItems = createMemo(() => {
		const roomMap = new Map(props.rooms().map((room) => [room.id, room]));
		const result: RoomNavMappedItem[] = [];

		const mapRoom = (roomId: string): RoomNavMappedEntry | null => {
			const room = roomMap.get(roomId);
			if (!room) return null;

			const key = `room:${room.id}`;
			const cached = itemCache.get(key);
			if (cached?.type === "room" && cached.room === room) return cached;

			const mapped: RoomNavMappedEntry = { type: "room", room };
			itemCache.set(key, mapped);
			return mapped;
		};

		const mapEntry = (item: RoomNavEntry): RoomNavMappedEntry | null => {
			if (item.type === "room") return mapRoom(item.room_id);
			const key = `view:${item.id}`;
			const cached = itemCache.get(key);
			if (
				cached?.type === "view" &&
				cached.name === item.name &&
				cached.categories === item.categories &&
				cached.uncategorized_channels === item.uncategorized_channels
			) {
				return cached;
			}

			itemCache.set(key, item);
			return item;
		};

		for (const item of previewedConfig()) {
			if (item.type !== "folder") {
				const mapped = mapEntry(item);
				if (mapped) result.push(mapped);
				continue;
			}

			const items = item.items
				.map(mapEntry)
				.filter((entry) => entry !== null);

			if (items.length === 0) continue;

			const key = `folder:${item.id}`;
			const cached = itemCache.get(key);
			const sameItems =
				cached?.type === "folder" &&
				cached.items.length === items.length &&
				cached.items.every((entry, index) => entry === items[index]);

			if (
				cached?.type === "folder" &&
				cached.name === item.name &&
				cached.color === item.color &&
				sameItems
			) {
				result.push(cached);
				continue;
			}

			const mapped: RoomNavMappedItem = {
				type: "folder",
				id: item.id,
				name: item.name,
				color: item.color,
				items,
			};
			itemCache.set(key, mapped);
			result.push(mapped);
		}

		return result;
	});

	const intoCreateFolder = debounce(() => {
		setTarget((current) => {
			if (!current || current.id === "end") return current;
			return { id: current.id, position: "create-folder" };
		});
	}, 500);

	const handleDragStart = (e: DragEvent) => {
		const el = e.currentTarget as HTMLElement;
		const id = el.dataset.id;
		const type = el.dataset.type;

		if (id && (type === "room" || type === "folder" || type === "view")) {
			setDragging({ id, type });
		}

		e.stopPropagation();
	};

	const handleDragOver = (e: DragEvent) => {
		e.preventDefault();
		e.stopPropagation();

		const el = e.currentTarget as HTMLElement;
		const id = el.dataset.id;
		const type = el.dataset.type;
		const dragged = dragging();
		const folderId = el
			.closest("[data-folder-id]")
			?.getAttribute("data-folder-id");

		if (!id || !dragged || id === dragged.id) {
			intoCreateFolder.clear();
			return;
		}

		if (id === "end") {
			intoCreateFolder.clear();
			setTarget({ id, position: "before" });
			return;
		}

		const rect = el.getBoundingClientRect();
		const relY = e.clientY - rect.top;

		if (dragged.type !== "folder" && type === "folder") {
			const inside = relY > rect.height * 0.25 && relY < rect.height * 0.75;
			if (inside) {
				intoCreateFolder.clear();
				setTarget({ id, position: "inside" });
				return;
			}
		}

		setTarget({
			id,
			position: relY < rect.height / 2 ? "before" : "after",
		});

		if (
			dragged.type !== "folder" &&
			(type === "room" || type === "view") &&
			!folderId
		) {
			intoCreateFolder();
		} else {
			intoCreateFolder.clear();
		}
	};

	const handleDragLeave = (e: DragEvent) => {
		e.preventDefault();
		e.stopPropagation();

		const el = e.currentTarget as HTMLElement;
		if (!el.contains(e.relatedTarget as Node | null)) {
			intoCreateFolder.clear();
		}
	};

	const keyboardStart = (item: DndItem) => {
		if (dragging()) return false;
		setDragging({ id: item.id, type: item.type });
		setTarget(null);
		return true;
	};

	const keyboardMove = (direction: "up" | "down" | "left" | "right") => {
		const from = dragging();
		if (!from) return;

		const config = previewedConfig();
		const loc = findItem(config, from.id);
		if (!loc) return;

		if (direction === "left") {
			const current = target();
			const parentId =
				current?.position === "inside"
					? current.id
					: findItem(effectiveConfig(), from.id)?.parent?.id;
			if (parentId) setTarget({ id: parentId, position: "after" });
			return;
		}

		if (direction === "right") {
			if (from.type === "folder") return;
			const current = target();
			const targetLoc =
				current && current.position !== "inside"
					? findItem(config, current.id)
					: undefined;
			const folder =
				targetLoc?.item.type === "folder"
					? targetLoc.item
					: [loc.container[loc.index + 1], loc.container[loc.index - 1]].find(
							(c) => c?.type === "folder",
						);
			if (folder) setTarget({ id: itemId(folder), position: "inside" });
			return;
		}

		const delta = direction === "down" ? 1 : -1;
		const neighbor = loc.container[loc.index + delta];
		const next = neighbor ?? loc.parent;
		if (next) {
			setTarget({
				id: itemId(next),
				position: delta === 1 ? "after" : "before",
			});
		}
	};

	const keyboardConfirm = () => {
		applyDrop(dragging()?.id, target());
	};

	const keyboardCancel = () => {
		intoCreateFolder.clear();
		setDragging(null);
		setTarget(null);
	};

	const handleDrop = (e: DragEvent) => {
		e.preventDefault();
		e.stopPropagation();

		applyDrop(dragging()?.id, target());
	};

	const handleDragEnd = () => {
		intoCreateFolder.clear();
		setDragging(null);
		setTarget(null);
	};

	const applyDrop = (fromId: string | undefined, dropTarget: DndTarget | null) => {
		intoCreateFolder.clear();
		setDragging(null);
		setTarget(null);

		if (!fromId || !dropTarget) return;

		props.setConfig(simulateDrop(effectiveConfig(), fromId, dropTarget));
	};

	const handle = (e: DragEvent) => {
		switch (e.type) {
			case "dragstart":
				handleDragStart(e);
				break;
			case "dragover":
				handleDragOver(e);
				break;
			case "dragleave":
				handleDragLeave(e);
				break;
			case "drop":
				handleDrop(e);
				break;
			case "dragend":
				handleDragEnd();
				break;
		}
	};

	return {
		dragging,
		target,
		handle,
		previewedItems,
		keyboardStart,
		keyboardMove,
		keyboardConfirm,
		keyboardCancel,
	};
};
