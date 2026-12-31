import { useChannels, useRooms } from "@/api";
import { useCtx } from "@/app/context";
import { useModals } from "@/contexts/modal";
import { useReadTracking } from "@/contexts/read-tracking";
import { getViewChannels, readRoomNav } from "@/lib/room-nav";
import type { RoomNavItem } from "@/types/room-nav";
import { Item, Menu, Separator } from "./Parts.tsx";

type FolderMenuProps = {
	folder_id: string;
};

export function FolderMenu(props: FolderMenuProps) {
	const ctx = useCtx();
	const rooms = useRooms();
	const channels = useChannels();
	const readTracking = useReadTracking();
	const [, modalctl] = useModals();

	const getFolder = () => {
		const config = readRoomNav(ctx.preferences());

		return config.find(
			(item: RoomNavItem) =>
				item.type === "folder" && item.id === props.folder_id,
		) as (RoomNavItem & { type: "folder" }) | undefined;
	};

	const markAsRead = async () => {
		const folder = getFolder();
		if (!folder) return;

		const roomIds = new Set<string>();
		const channelIds = new Set<string>();
		for (const item of folder.items) {
			if (item.type === "room") {
				roomIds.add(item.room_id);
			} else {
				for (const channel of getViewChannels(item)) channelIds.add(channel.id);
			}
		}

		for (const id of roomIds) rooms.markRead(id);
		for (const id of channelIds) {
			const channel = channels.cache.get(id);
			if (!channel?.last_message_id) continue;
			if (channel.room_id && roomIds.has(channel.room_id)) continue;
			await readTracking.ack(id, channel.last_message_id, true, false);
		}
	};

	const editFolder = () => {
		modalctl.open({ type: "folder_edit", folder_id: props.folder_id });
	};

	const logToConsole = () => {
		const folder = getFolder();
		console.log(JSON.parse(JSON.stringify(folder)));
	};

	return (
		<Menu>
			<Item onClick={markAsRead}>mark as read</Item>
			<Item onClick={editFolder}>edit...</Item>
			<Separator />
			<Item onClick={logToConsole}>log to console</Item>
		</Menu>
	);
}
