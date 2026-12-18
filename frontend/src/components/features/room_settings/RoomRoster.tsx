import type { RoomMember } from "sdk";
import { type Accessor, For, type JSX, Show } from "solid-js";
import { useApi } from "@/api";
import { Time } from "@/atoms/Time";
import {
	type ResourceColumn,
	ResourceList,
} from "@/components/features/admin_settings/ResourceList";
import {
	formatOrigin,
	hasModerationFlags,
	MemberFlags,
} from "@/components/shared/MemberFlags";
import { Avatar } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser";
import { useMenu } from "@/contexts/menu";
import { useModals } from "@/contexts/modal";
import { usePermissions } from "@/hooks/usePermissions";
import type { RoomT } from "@/types";
import { getDate } from "@/utils/general";

export function RoomRoster(props: {
	room: RoomT;
	bots?: boolean;
	items: Accessor<RoomMember[]>;
	loading: Accessor<boolean>;
	query: Accessor<string>;
	onSearch: (query: string) => void;
	rowProps?: (
		member: RoomMember,
		index: Accessor<number>,
	) => JSX.LiHTMLAttributes<HTMLLIElement>;
	editRoles?: (member: RoomMember, x: number, y: number) => void;
}) {
	const api = useApi();
	const { setMenu } = useMenu();
	const [, modalCtl] = useModals();
	const currentUser = useCurrentUser();
	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id,
		() => props.room.id,
		() => undefined,
	);
	const removeRole = (user_id: string, role_id: string) => () => {
		if (!hasPermission("RoleManage")) return;
		modalCtl.confirm("really remove?", (conf) => {
			if (!conf) return;
			api.client.http.DELETE(
				"/api/v1/room/{room_id}/role/{role_id}/member/{user_id}",
				{ params: { path: { room_id: props.room.id, role_id, user_id } } },
			);
		});
	};

	const name = (m: RoomMember) =>
		m.override_name ?? api.users.cache.get(m.user_id)?.name ?? m.user_id;
	const roleName = (id: string) =>
		api.roles.cache.get(id)?.name ?? "unknown role";
	const columns: ResourceColumn<RoomMember>[] = [
		{ label: "Name", value: name },
		{ label: "Roles", value: (m) => m.roles.map(roleName).join(", ") },
		{
			label: "Joined at",
			value: (m) => getDate(m.joined_at).getTime(),
			desc: true,
		},
	];
	return (
		<ResourceList
			title={props.bots ? "Bots" : "Members"}
			class={props.bots ? "room-roster room-settings-bots" : "room-roster"}
			query={props.query}
			onSearch={props.onSearch}
			autofocus={!props.bots}
			placeholder={props.bots ? "Search bots..." : "Search users..."}
			items={props.items}
			columns={columns}
			itemName={name}
			itemKey={(m) => m.user_id}
			loading={props.loading}
			empty={props.bots ? "no bots found" : "no members found"}
			rowProps={props.rowProps}
			openMenu={(m, x, y) =>
				setMenu({
					type: "user",
					room_id: props.room.id,
					user_id: m.user_id,
					x,
					y,
					admin: !!props.bots,
				})
			}
			renderItem={(i) => {
				const user = api.users.use(() => i.user_id);
				return (
					<>
						<div class="resource-identity">
							<div class="resource-name">
								<Avatar user={user()} />
								<span title={name(i)}>
									{i.override_name ?? user()?.name ?? i.user_id}
								</span>
							</div>
							<Show when={hasModerationFlags(i)}>
								<MemberFlags member={i} />
							</Show>
						</div>
						<ul class="roles">
							<For each={i.roles}>
								{(role_id) => {
									return (
										<li>
											<button
												type="button"
												class="button"
												title={
													hasPermission("RoleManage")
														? "click to remove this role"
														: undefined
												}
												disabled={!hasPermission("RoleManage")}
												onClick={removeRole(i.user_id, role_id)}
												onContextMenu={(e) => {
													e.preventDefault();
													e.stopPropagation();
													setMenu({
														type: "role",
														role_id,
														room_id: props.room.id,
														x: e.clientX,
														y: e.clientY,
													});
												}}
											>
												{roleName(role_id)}
											</button>
										</li>
									);
								}}
							</For>
							<Show when={hasPermission("RoleManage")}>
								<li class="add">
									<button
										type="button"
										class="button"
										onClick={(e) => {
											e.stopPropagation();
											const rect = e.currentTarget.getBoundingClientRect();
											const x = rect.left,
												y = rect.bottom;
											if (props.editRoles) props.editRoles(i, x, y);
											else
												setMenu({
													type: "member_roles",
													room_id: props.room.id,
													user_id: i.user_id,
													x,
													y,
												});
										}}
									>
										{" "}
										<em>{props.bots ? "add" : "edit"} roles...</em>
									</button>
								</li>
							</Show>
						</ul>
						<div class="resource-meta">
							<Time date={getDate(i.joined_at)} />
							<Show when={props.bots}>
								<div class="dim">{formatOrigin(i.origin)}</div>
							</Show>
						</div>
					</>
				);
			}}
		/>
	);
}
