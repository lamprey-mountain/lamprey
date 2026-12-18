import { throttle } from "@solid-primitives/scheduled";
import type { User, UserListFilter } from "sdk";
import { createEffect, createSignal, For, onMount, Show } from "solid-js";
import { useApi, useUsers } from "@/api";
import { Dropdown } from "@/atoms/Dropdown";
import { Time } from "@/atoms/Time.tsx";
import { Avatar } from "@/components/shared/User";
import { useMenu } from "@/contexts/mod.tsx";
import { useNavigate } from "@/contexts/router";
import { getDate } from "@/utils/general";
import { type ResourceColumn, ResourceList } from "./ResourceList";

const filterOptions: { item: UserListFilter | ""; label: string }[] = [
	{ item: "", label: "all users" },
	{ item: "registered", label: "registered" },
	{ item: "guest", label: "guests" },
	{ item: "bot", label: "bots" },
	{ item: "puppet", label: "puppets" },
];

const badges = (user: User) =>
	[
		user.suspended && "suspended",
		user.deleted_at && "deleted",
		user.bot && "bot",
		user.system && "system",
		user.puppet && "puppet",
		!user.registered_at && !user.bot && !user.system && !user.puppet && "guest",
	].filter((label): label is string => typeof label === "string");
const status = (user: User) => badges(user).join(" ");
const columns: ResourceColumn<User>[] = [
	{ label: "name", value: (user) => user.name },
	{
		label: "registered",
		value: (user) =>
			user.registered_at ? getDate(user.registered_at).getTime() : 0,
		desc: true,
	},
	{ label: "status", value: status },
];
const UserBadges = (props: { user: User }) => (
	<div class="admin-badges" title={status(props.user)}>
		<For each={badges(props.user)}>
			{(label) => (
				<span
					class="admin-badge"
					classList={{
						danger: label === "suspended" || label === "deleted",
						dim: label === "guest",
					}}
				>
					{label}
				</span>
			)}
		</For>
	</div>
);

export function Users() {
	const { setMenu } = useMenu();
	const nav = useNavigate();
	const api = useApi();
	const users2 = useUsers();

	const [query, setQuery] = createSignal("");
	const [filter, setFilter] = createSignal<UserListFilter | "">("");
	const [searchResults, setSearchResults] = createSignal<User[] | null>(null);
	const [searching, setSearching] = createSignal(false);

	const search = throttle(async (q: string) => {
		if (q.length === 0) {
			setSearchResults(null);
			return;
		}

		setSearching(true);
		try {
			const results = await api.users.search(q);
			setSearchResults(results.users ?? []);
		} catch {
			setSearchResults([]);
		} finally {
			setSearching(false);
		}
	}, 500);

	createEffect(() => {
		search(query());
	});

	const loadPage = () => {
		users2.loadListAll(filter() || undefined).catch(() => {});
	};

	const loadFirstPage = () => {
		users2.resetListAll();
		loadPage();
	};

	onMount(loadFirstPage);

	const selectFilter = (f: UserListFilter | "") => {
		if (f === filter()) return;
		setFilter(f);
		loadFirstPage();
	};

	const pagedUsers = () =>
		users2.userList.state.ids
			.map((id) => users2.cache.get(id))
			.filter((user) => user !== undefined);

	const items = () =>
		query().length > 0 ? (searchResults() ?? []) : pagedUsers();

	const hasMore = () => query().length === 0 && users2.userList.state.has_more;

	const openUser = (user: User) => nav(`/user/${user.id}`);

	return (
		<ResourceList
			title="Users"
			query={query}
			onSearch={setQuery}
			placeholder="Search users..."
			autofocus
			filters={
				<Dropdown
					selected={filter()}
					options={filterOptions}
					onSelect={(item) => selectFilter(item ?? "")}
				/>
			}
			class="admin-users"
			columns={columns}
			itemName={(user) => user.name}
			openMenu={(user, x, y) =>
				setMenu({ type: "user", user_id: user.id, x, y, admin: true })
			}
			items={items}
			itemKey={(user) => user.id}
			hasMore={hasMore}
			onLoadMore={loadPage}
			loading={() => searching() || users2.userList.state.isLoading}
			empty={query().length > 0 ? "no users match this search" : "no users"}
			renderItem={(user) => (
				<>
					<button
						type="button"
						class="resource-identity resource-name"
						title={user.name}
						onClick={() => openUser(user)}
					>
						<Avatar user={user} />
						<span>{user.name}</span>
					</button>
					<div class="resource-meta">
						<Show when={user.registered_at}>
							<Time date={getDate(user.registered_at!)} />
						</Show>
					</div>
					<UserBadges user={user} />
				</>
			)}
		/>
	);
}
