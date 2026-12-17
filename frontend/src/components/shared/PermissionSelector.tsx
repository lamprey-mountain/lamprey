import type { Permission, RoomType } from "sdk";
import { type Component, createMemo, createSignal, For } from "solid-js";
import { useCtx } from "@/app/context";
import icCheck1 from "@/assets/check-1.png";
import icCheck2 from "@/assets/check-2.png";
import icCheck3 from "@/assets/check-3.png";
import icCheck4 from "@/assets/check-4.png";
import icSlash1 from "@/assets/slash-1.png";
import icSlash2 from "@/assets/slash-2.png";
import icSlash3 from "@/assets/slash-3.png";
import icSlash4 from "@/assets/slash-4.png";
import icX1 from "@/assets/x-1.png";
import icX2 from "@/assets/x-2.png";
import icX3 from "@/assets/x-3.png";
import icX4 from "@/assets/x-4.png";
import { Markdown } from "@/atoms/Markdown";
import { Search } from "@/atoms/Search";
import { permissions } from "@/lib/permissions";
import { cyrb53, LCG } from "@/lib/rng";

const icon = (type: "x" | "slash" | "check", seed: string) => {
	const rand = LCG(cyrb53(seed));
	function rnd<T>(arr: T[]): T {
		return arr[Math.floor(rand() * arr.length)];
	}

	switch (type) {
		case "x":
			return rnd([icX1, icX2, icX3, icX4]);
		case "slash":
			return rnd([icSlash1, icSlash2, icSlash3, icSlash4]);
		case "check":
			return rnd([icCheck1, icCheck2, icCheck3, icCheck4]);
	}
};

type PermState = "allow" | "deny" | "inherit";
type PermissionItem = {
	id: Permission;
	group?: string;
	overwrite_group?: string;
	types?: string[];
	moderator?: boolean;
};

interface PermissionSelectorProps {
	seed: string;
	permissions: PermissionItem[];
	permStates: Record<Permission, PermState>;
	onPermChange: (perm: Permission, state: PermState) => void;
	showDescriptions?: boolean;
	roomType?: "Default" | "Server" | "Emoji";
	context?: "default" | "overwrite";
	search?: string;
	onSearch?: (search: string) => void;
	/** disable every toggle */
	canEdit?: boolean;
	/** disable toggles for individual permissions */
	canChange?: (perm: Permission) => boolean;
}

const permissionGroupOrder = (ty: RoomType) => {
	switch (ty) {
		case "Default":
			return [
				"general", // channel overwrites
				"room",
				"members",
				"messages",
				"threads", // channel overwrites
				"channels",
				"voice",
				"calendar",
				"documents",
				"redex",
				"dangerous",
			];
		case "Server":
			return ["server", "user", "room", "application", "members", "dangerous"];
		case "Emoji":
			return ["general", "room", "members", "dangerous"];
	}
};

export const PermissionSelector: Component<PermissionSelectorProps> = (
	props,
) => {
	const { t } = useCtx();
	const [internalSearch, setInternalSearch] = createSignal("");
	const search = () => props.search ?? internalSearch();
	const isOverwriteContext = createMemo(() => props.context === "overwrite");

	const filteredPermissions = createMemo(() => {
		const searchTerm = search().toLowerCase();
		if (!searchTerm) return props.permissions;
		return props.permissions.filter((p) => {
			const i18nKey = isOverwriteContext()
				? "permission_overwrites"
				: "permissions";
			const name = String(t(`${i18nKey}.${p.id}.name` as any) ?? p.id);
			const description = String(
				t(`${i18nKey}.${p.id}.description` as any) ?? "",
			);
			return (
				name.toLowerCase().includes(searchTerm) ||
				description.toLowerCase().includes(searchTerm) ||
				p.id.toLowerCase().includes(searchTerm)
			);
		});
	});

	const groupedPermissions = createMemo(() => {
		const filtered = filteredPermissions();
		const groups = new Map<string, PermissionItem[]>();

		const groupOrder = permissionGroupOrder(props.roomType ?? "Default");

		groupOrder.forEach((group) => {
			groups.set(group, []);
		});

		for (const perm of filtered) {
			const group = isOverwriteContext() ? perm.overwrite_group : perm.group;
			if (group && groups.has(group)) {
				groups.get(group)?.push(perm);
			}
		}

		const list = [];
		for (const group of groupOrder) {
			const ps = groups.get(group);
			if (ps?.length === 0) continue;
			list.push({ group, perms: ps });
		}

		return list;
	});

	return (
		<div class="permission-selector">
			<Search
				placeholder="Search permissions..."
				value={search}
				onInput={(q) => {
					if (props.onSearch) {
						props.onSearch(q);
					} else {
						setInternalSearch(q);
					}
				}}
				class="permission-search-input"
			/>
			<div class="permission-selector-list">
				<For each={groupedPermissions()}>
					{({ group, perms }) => {
						return (
							<div class="permission-group">
								<h3>
									{String(t(`permissions_group.${group}` as any) ?? group)}
								</h3>
								<ul>
									<For each={perms}>
										{(p) => {
											const canChange = createMemo(
												() =>
													props.canEdit !== false &&
													(!props.canChange || props.canChange(p.id)),
											);
											const state = createMemo(
												() => props.permStates[p.id] || "inherit",
											);

											const name = isOverwriteContext()
												? String(
														t(`permission_overwrites.${p.id}.name` as any) ??
															p.id,
													)
												: String(t(`permissions.${p.id}.name` as any) ?? p.id);
											const description = isOverwriteContext()
												? String(
														t(
															`permission_overwrites.${p.id}.description` as any,
														) ?? "",
													)
												: String(
														t(`permissions.${p.id}.description` as any) ?? "",
													);

											return (
												<li
													class="permission-item"
													classList={{ disabled: !canChange() }}
												>
													<div class="permission-info">
														<div class="permission-name">{name}</div>
														{props.showDescriptions && (
															<Markdown
																class="permission-description"
																content={description}
															/>
														)}
													</div>
													<div class="permission-controls">
														<button
															type="button"
															class="perm-state-button"
															classList={{
																"state-allow": state() === "allow",
															}}
															onClick={() =>
																canChange() && props.onPermChange(p.id, "allow")
															}
															title="Allow"
														>
															<img
																class="icon"
																src={icon("check", props.seed + p.id)}
															/>
														</button>
														<button
															type="button"
															class="perm-state-button"
															classList={{
																"state-inherit": state() === "inherit",
															}}
															onClick={() =>
																canChange() &&
																props.onPermChange(p.id, "inherit")
															}
															title="Default"
														>
															<img
																class="icon"
																src={icon("slash", props.seed + p.id)}
															/>
														</button>
														<button
															type="button"
															class="perm-state-button"
															classList={{
																"state-deny": state() === "deny",
															}}
															onClick={() =>
																canChange() && props.onPermChange(p.id, "deny")
															}
															title="Deny"
														>
															<img
																class="icon"
																src={icon("x", props.seed + p.id)}
															/>
														</button>
													</div>
												</li>
											);
										}}
									</For>
								</ul>
							</div>
						);
					}}
				</For>
			</div>
		</div>
	);
};

export { permissions };
