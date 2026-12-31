import { type ReferenceElement, shift } from "@floating-ui/dom";
import { type Role, type RoomMember, SERVER_REGISTERED_ROLE_ID } from "sdk";
import { useFloating } from "solid-floating-ui";
import {
	createEffect,
	createResource,
	createSignal,
	For,
	onCleanup,
	Show,
	type VoidProps,
} from "solid-js";
import { useApi } from "@/api";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { usePermissions } from "@/hooks/usePermissions.ts";
import type { RoomT } from "@/types";
import { RoomRoster } from "./RoomRoster";

export function Bots(props: VoidProps<{ room: RoomT }>) {
	const api2 = useApi();
	const editRolesClear = (event: MouseEvent) => {
		if (
			event.target instanceof Element &&
			event.target.closest("menu.edit-roles")
		)
			return;
		setEditRoles();
	};
	document.addEventListener("click", editRolesClear);
	onCleanup(() => document.removeEventListener("click", editRolesClear));

	const [integrations] = createResource(async () => {
		const { data } = await api2.client.http.GET(
			"/api/v1/room/{room_id}/integration",
			{ params: { path: { room_id: props.room.id } } },
		);
		return data;
	});

	const [query, setQuery] = createSignal("");
	const items = () => {
		const q = query().trim().toLowerCase();
		return (integrations()?.items ?? [])
			.map(
				({ member }) =>
					api2.roomMembers.cache.get(`${props.room.id}:${member.user_id}`) ??
					member,
			)
			.filter(
				(m) =>
					!q ||
					[
						m.override_name,
						api2.users.cache.get(m.user_id)?.name,
						m.user_id,
					].some((value) => value?.toLowerCase().includes(q)),
			);
	};
	const [editRoles, setEditRoles] = createSignal<{
		member: RoomMember;
		x: number;
		y: number;
	}>();

	return (
		<>
			<RoomRoster
				room={props.room}
				bots
				query={query}
				onSearch={setQuery}
				items={items}
				loading={() => integrations.loading}
				editRoles={(member, x, y) => setEditRoles({ member, x, y })}
			/>
			<Show when={editRoles()}>
				{(ed) => (
					<EditRoles
						x={ed().x}
						y={ed().y}
						user_id={ed().member.user_id}
						room={props.room}
					/>
				)}
			</Show>
		</>
	);
}

// TODO: make this an actual context menu?
const EditRoles = (props: {
	x: number;
	y: number;
	user_id: string;
	room: RoomT;
}) => {
	const api2 = useApi();
	const roles = api2.roles.use(() => props.room.id);
	const member = api2.room_members.use(
		() => `${props.room.id}!:${props.user_id}`,
	);
	const [menuParentRef, setMenuParentRef] = createSignal<ReferenceElement>();
	const [menuRef, setMenuRef] = createSignal<HTMLElement>();

	createEffect(() => {
		setMenuParentRef({
			getBoundingClientRect: () => ({
				x: props.x,
				y: props.y,
				left: props.x,
				top: props.y,
				right: props.x,
				bottom: props.y,
				width: 0,
				height: 0,
			}),
		});

		props.x;
		props.y;
	});

	const menuFloating = useFloating(
		() => menuParentRef(),
		() => menuRef(),
		{
			middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
			placement: "right-start",
		},
	);

	const handleChecked =
		(r: Role) => (e: InputEvent & { target: HTMLInputElement }) => {
			const role_id = r.id;
			const user_id = member()?.user_id;
			if (!user_id) return;
			if (e.target?.checked) {
				api2.client.http.PUT(
					"/api/v1/room/{room_id}/role/{role_id}/member/{user_id}",
					{
						params: {
							path: {
								room_id: props.room.id,
								role_id,
								user_id,
							},
						},
					},
				);
			} else {
				api2.client.http.DELETE(
					"/api/v1/room/{room_id}/role/{role_id}/member/{user_id}",
					{
						params: {
							path: {
								room_id: props.room.id,
								role_id,
								user_id,
							},
						},
					},
				);
			}
		};

	const getRoles = () => {
		const r = roles();
		if (!r || !Array.isArray(r)) return [] as Role[];
		return r.filter((r) => r.id !== r.room_id && r.id !== SERVER_REGISTERED_ROLE_ID);
	};

	const u = useCurrentUser();
	const self_id = () => u()?.id;

	const { permissions } = usePermissions(
		self_id,
		() => props.room.id,
		() => undefined,
	);

	return (
		<menu
			class="edit-roles"
			style={{
				translate: `${menuFloating.x}px ${menuFloating.y}px`,
			}}
			ref={setMenuRef}
		>
			<For each={getRoles()}>
				{(r) => (
					<label classList={{ disabled: r.position >= permissions().rank }}>
						<input
							type="checkbox"
							checked={member()?.roles.includes(r.id)}
							onInput={handleChecked(r)}
							disabled={r.position >= permissions().rank}
						/>
						<div>
							<div classList={{ has: member()?.roles.includes(r.id) }}>
								{r.name}
							</div>
							<div class="dim">{r.description}</div>
						</div>
					</label>
				)}
			</For>
		</menu>
	);
};
