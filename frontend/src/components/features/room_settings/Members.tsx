import { createIntersectionObserver } from "@solid-primitives/intersection-observer";
import { throttle } from "@solid-primitives/scheduled";
import {
	createEffect,
	createMemo,
	createSignal,
	Show,
	type VoidProps,
} from "solid-js";
import { useApi } from "@/api";
import { Resizable } from "@/atoms/Resizable";
import type { RoomT } from "@/types";
import { MemberPanel } from "./MemberPanel";
import { RoomRoster } from "./RoomRoster";
export function Members(props: VoidProps<{ room: RoomT }>) {
	const api = useApi();
	const list = api.roomMembers.useList(() => props.room.id);

	const cachedIds = () => {
		const ids: string[] = [];
		for (const [key] of api.roomMembers.cache.entries()) {
			if (key.startsWith(`${props.room.id}:`)) ids.push(key);
		}
		return ids;
	};

	// use the paginated list once it's ready, but show cached members until then
	const memberIds = createMemo(() => {
		const name = (key: string) => {
			const member = api.roomMembers.cache.get(key);
			const user = member && api.users.cache.get(member.user_id);
			return (member?.override_name ?? user?.name ?? key).toLowerCase();
		};

		const ids = new Set([...(list()?.state.ids ?? []), ...cachedIds()]);
		return [...ids].sort((a, b) => name(a).localeCompare(name(b)));
	});

	const [bottom, setBottom] = createSignal<Element | undefined>();

	// keep fetching while the sentinel is visible (e.g. when a page is too
	// short to push the sentinel out of the viewport)
	createEffect(() => {
		const roomList = list();
		const el = bottom();
		if (!roomList || !el || !el.isConnected) return;
		if (!roomList.state.has_more || roomList.state.isLoading) return;
		if (el.getBoundingClientRect().top > window.innerHeight) return;
		api.roomMembers.fetchNextPage(props.room.id);
	});

	createIntersectionObserver(
		() => (bottom() ? [bottom()!] : []),
		(entries) => {
			if (!entries.some((entry) => entry.isIntersecting)) return;
			const roomList = list();
			if (!roomList || !roomList.state.has_more || roomList.state.isLoading)
				return;
			api.roomMembers.fetchNextPage(props.room.id);
		},
	);

	const [query, setQuery] = createSignal("");
	const [searchResults, setSearchResults] = createSignal<string[]>([]);

	const throttledSearch = throttle(async (q: string) => {
		if (q.length > 0) {
			const results = await api.room_members.search(props.room.id, q);
			if (results) {
				setSearchResults(results.users.map((i) => `${props.room.id}:${i.id}`));
			} else {
				setSearchResults([]);
			}
		} else {
			setSearchResults([]);
		}
	}, 500);

	createEffect(() => {
		throttledSearch(query());
	});

	const visibleIds = () => (query().length > 0 ? searchResults() : memberIds());

	const [focusedIndex, setFocusedIndex] = createSignal(0);
	const members = createMemo(() =>
		visibleIds().flatMap((id) => api.roomMembers.cache.get(id) ?? []),
	);
	let listRef: HTMLDivElement | undefined;

	const activeIndex = () =>
		Math.min(focusedIndex(), Math.max(members().length - 1, 0));

	const focusRow = (index: number) => {
		const rows = listRef?.querySelectorAll<HTMLElement>("[data-member-row]");
		if (!rows || rows.length === 0) return;
		const next = (index + rows.length) % rows.length;
		setFocusedIndex(next);
		rows[next].focus();
	};

	const handleListKeyDown = (e: KeyboardEvent) => {
		if (members().length === 0) return;
		if (e.key === "ArrowDown") {
			e.preventDefault();
			focusRow(activeIndex() + 1);
		} else if (e.key === "ArrowUp") {
			e.preventDefault();
			focusRow(activeIndex() - 1);
		} else if (e.key === "Home") {
			e.preventDefault();
			focusRow(0);
		} else if (e.key === "End") {
			e.preventDefault();
			focusRow(members().length - 1);
		}
	};

	const [selectedUserId, setSelectedUserId] = createSignal<string | null>(null);

	const toggleSelected = (user_id: string) => {
		setSelectedUserId((current) => (current === user_id ? null : user_id));
	};

	return (
		<div class="room-settings-members">
			<div class="member-main" ref={listRef}>
				<RoomRoster
					room={props.room}
					items={members}
					loading={() => !!list()?.state.isLoading}
					query={query}
					onSearch={setQuery}
					rowProps={(i, index) => ({
						class: "menu-user",
						get classList() {
							return { selected: selectedUserId() === i.user_id };
						},
						"data-member-row": "",
						"data-user-id": i.user_id,
						"data-room-id": props.room.id,
						get tabIndex() {
							return index() === activeIndex() ? 0 : -1;
						},
						onFocus: () => setFocusedIndex(index()),
						onClick: (e) => {
							if (!(e.target as HTMLElement).closest("button,a,input"))
								toggleSelected(i.user_id);
						},
						onKeyDown: (e) => {
							handleListKeyDown(e);
							if (
								e.target !== e.currentTarget ||
								(e.key !== "Enter" && e.key !== " ")
							)
								return;
							e.preventDefault();
							toggleSelected(i.user_id);
						},
					})}
				/>
				<Show when={!query()}>
					<div ref={setBottom} />
				</Show>
			</div>
			<Show when={selectedUserId()}>
				{(id) => (
					<Resizable
						storageKey="member-panel-width"
						initialWidth={360}
						minWidth={300}
						maxWidth={640}
					>
						<MemberPanel
							room={props.room}
							user_id={id()}
							onClose={() => setSelectedUserId(null)}
						/>
					</Resizable>
				)}
			</Show>
		</div>
	);
}
