import type { api, Room } from "sdk";

export type RoomNavView = {
	type: "view";
	id: string;
	name: string;
	uncategorized_channels?: api["ViewChannel"][];
	categories?: api["ViewCategory"][];
};

export type RoomNavEntry = { type: "room"; room_id: string } | RoomNavView;
export type RoomNavMappedEntry = { type: "room"; room: Room } | RoomNavView;

type RoomNavFolder<T> = {
	type: "folder";
	id: string;
	name: string;
	color?: string;
	items: T[];
};

export type RoomNavItem = RoomNavEntry | RoomNavFolder<RoomNavEntry>;
export type RoomNavMappedItem =
	| RoomNavMappedEntry
	| RoomNavFolder<RoomNavMappedEntry>;

export type RoomNavConfig = RoomNavItem[];
