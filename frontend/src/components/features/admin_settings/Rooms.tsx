import { throttle } from "@solid-primitives/scheduled";
import { getTimestampFromUUID, type Room } from "sdk";
import { createEffect, createSignal, Show } from "solid-js";
import { useRooms } from "@/api";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time.tsx";
import { RoomIcon } from "@/avatar/RoomIcon";
import { useMenu } from "@/contexts/mod.tsx";
import { useNavigate } from "@/contexts/router";
import { icDelete, icWarning } from "@/utils/icons";
import { type ResourceColumn, ResourceList } from "./ResourceList";

const columns: ResourceColumn<Room>[] = [
	{ label: "name", value: (room) => room.name },
	{
		label: "created",
		value: (room) => getTimestampFromUUID(room.id).getTime(),
		desc: true,
	},
	{
		label: "online",
		value: (room) => room.online_count,
		count: true,
		desc: true,
	},
	{
		label: "members",
		value: (room) => room.member_count,
		count: true,
		desc: true,
	},
	{
		label: "channels",
		value: (room) => room.channel_count,
		count: true,
		desc: true,
	},
];

export function Rooms() {
	const { setMenu } = useMenu();
	const nav = useNavigate();
	const rooms2 = useRooms();

	const [query, setQuery] = createSignal("");
	const [searchResults, setSearchResults] = createSignal<Room[] | null>(null);
	const [searching, setSearching] = createSignal(false);

	const search = throttle(async (q: string) => {
		if (q.length === 0) {
			setSearchResults(null);
			return;
		}

		setSearching(true);
		try {
			const results = await rooms2.search(q);
			setSearchResults(results.rooms ?? []);
		} catch {
			setSearchResults([]);
		} finally {
			setSearching(false);
		}
	}, 500);

	createEffect(() => {
		search(query());
	});

	const list = rooms2.useListAll();

	const loadPage = () => {
		rooms2.loadListAll().catch(() => {});
	};

	const pagedRooms = () =>
		list.ids
			.map((id) => rooms2.cache.get(id))
			.filter((room) => room !== undefined);

	const items = () =>
		query().length > 0 ? (searchResults() ?? []) : pagedRooms();

	const hasMore = () => query().length === 0 && list.has_more;

	const openMenu = (room: Room, x: number, y: number) => {
		setMenu({ type: "room", room_id: room.id, x, y, admin: true });
	};

	const openRoom = (room: Room) => nav(`/room/${room.id}`);

	return (
		<ResourceList
			title="Rooms"
			class="admin-rooms"
			query={query}
			onSearch={setQuery}
			placeholder="Search rooms..."
			columns={columns}
			initialSort="created"
			itemName={(room) => room.name}
			openMenu={openMenu}
			items={items}
			itemKey={(room) => room.id}
			hasMore={hasMore}
			onLoadMore={loadPage}
			loading={() => searching() || list.isLoading}
			empty={query().length > 0 ? "no rooms match this search" : "no rooms"}
			renderItem={(room) => (
				<>
					<div class="resource-identity">
						<button
							type="button"
							class="resource-name"
							title={room.name}
							onClick={() => openRoom(room)}
						>
							<RoomIcon room={room} />
							<span>{room.name}</span>
						</button>
						<div class="admin-badges">
							<Show when={room.deleted_at}>
								<span class="admin-badge danger" title="deleted">
									<Icon src={icDelete} alt="deleted" color="currentColor" />
								</span>
							</Show>
							<Show when={room.public}>
								<span class="admin-badge">public</span>
							</Show>
							<Show when={room.quarantined}>
								<span class="admin-badge danger" title="quarantined">
									<Icon
										src={icWarning}
										alt="quarantined"
										color="currentColor"
									/>
								</span>
							</Show>
						</div>
					</div>
					<div class="resource-meta">
						<Time date={getTimestampFromUUID(room.id)} />
					</div>
					<span class="count">
						{room.online_count}
						<span> online</span>
					</span>
					<span class="count">
						{room.member_count}
						<span> members</span>
					</span>
					<span class="count">
						{room.channel_count}
						<span> channels</span>
					</span>
				</>
			)}
		/>
	);
}
