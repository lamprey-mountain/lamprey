import type { ChangeGroup, Deploy, HistoryPagination, User } from "sdk";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSX,
	on,
	onCleanup,
	Show,
} from "solid-js";
import { useApi } from "@/api";
import { Time } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { Avatar } from "@/avatar/UserAvatar";
import { useMenu } from "@/contexts/menu";
import { getDate } from "@/utils/general";
import { type ScriptPane, useScript } from "./context";

function mergeUsers(existing: User[], incoming: User[]): User[] {
	const seen = new Map<string, User>();
	for (const u of existing) seen.set(u.id, u);
	for (const u of incoming) seen.set(u.id, u);
	return Array.from(seen.values());
}

function notableSources(group: ChangeGroup): string[] {
	return group.sources
		.filter((src) => src !== "Auto" && src !== "Manual")
		.map((src) => src.toLowerCase());
}

function DiffStat(props: { added: number; removed: number }) {
	const total = () => props.added + props.removed;
	const isMinor = () => total() > 0 && total() <= 30;
	const tipText = () => {
		const parts: string[] = [];
		if (props.added > 0) parts.push(`+${props.added}`);
		if (props.removed > 0) parts.push(`-${props.removed}`);
		return parts.join(" ");
	};
	const tip = createTooltip({ tip: tipText });

	return (
		<Show when={total() > 0}>
			<span
				class="history-item-stats"
				classList={{ minor: isMinor() }}
				ref={tip.content}
			>
				<Show when={props.added > 0}>
					<span class="stat-added">
						{isMinor() ? "+".repeat(props.added) : `+${props.added}`}
					</span>
				</Show>
				<Show when={props.removed > 0}>
					<span class="stat-removed">
						{isMinor() ? "-".repeat(props.removed) : `-${props.removed}`}
					</span>
				</Show>
			</span>
		</Show>
	);
}

function HistoryAuthors(props: { authorIds: string[]; users?: User[] }) {
	const api = useApi();

	const resolved = createMemo(() =>
		props.authorIds.map((id) => {
			const user =
				props.users?.find((u) => u.id === id) ?? api.users.cache.get(id);
			return { id, user, name: user?.name ?? id.slice(0, 8) };
		}),
	);

	const tip = createTooltip({
		tip: () => (
			<div class="history-authors-tooltip">
				<For each={resolved()}>
					{(entry) => (
						<div class="history-authors-tooltip-row">
							<Avatar animate={false} user={entry.user} pad={0} />
							<span>{entry.name}</span>
						</div>
					)}
				</For>
			</div>
		),
	});

	return (
		<Show when={resolved().length > 0}>
			<span class="history-authors" ref={tip.content}>
				<For each={resolved().slice(0, 4)}>
					{(entry) => (
						<span class="history-author-avatar">
							<Avatar animate={false} user={entry.user} pad={0} />
						</span>
					)}
				</For>
				<Show when={resolved().length > 4}>
					<span class="history-authors-more">+{resolved().length - 4}</span>
				</Show>
			</span>
		</Show>
	);
}

export const HistoryPane = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const s = useScript();
	const { setMenu } = useMenu();

	const openChangeMenu = (e: MouseEvent, changeId: string, data: unknown) => {
		e.preventDefault();
		e.stopPropagation();
		setMenu({
			type: "script_change",
			x: e.clientX,
			y: e.clientY,
			change_id: changeId,
			data,
		});
	};

	const script = () => api.redexes.cache.get(props.pane.data.script_id);
	const repoId = () => script()?.repo_id;
	const bookmarkId = () =>
		s.activeBookmarkId() ?? script()?.default_bookmark_id;

	const [history, setHistory] = createSignal<HistoryPagination | null>(null);
	const [loadingList, setLoadingList] = createSignal(false);
	const [loadingMore, setLoadingMore] = createSignal(false);
	const [listError, setListError] = createSignal<string | null>(null);

	const selectedChangeId = () => s.selectedHistoryChangeId();

	props.setHeaderExtra(null);
	onCleanup(() => {
		props.setHeaderExtra(null);
	});

	const deploysByChangeId = createMemo(() => {
		const scr = script();
		const map = new Map<string, Deploy>();
		if (!scr) return map;
		for (const d of api.redexes.getDeploysForRedex(scr.id)) {
			if (!map.has(d.change_id)) map.set(d.change_id, d);
		}
		if (scr.latest_deploy && !map.has(scr.latest_deploy.change_id)) {
			map.set(scr.latest_deploy.change_id, scr.latest_deploy);
		}
		return map;
	});

	const liveDeploy = createMemo(() => {
		const scr = script();
		if (!scr) return undefined;
		return (
			api.redexes.getLatestValidDeploy(scr.id) ??
			(scr.latest_deploy?.status.type === "Valid"
				? scr.latest_deploy
				: undefined)
		);
	});

	const deployBadgeForChange = (changeId: string) => {
		if (liveDeploy()?.change_id === changeId) {
			return { label: "Live", status: "Valid" };
		}
		const d = deploysByChangeId().get(changeId);
		if (!d) return null;
		if (d.status.type === "Invalid")
			return { label: "Failed", status: "Invalid" };
		if (d.status.type === "Processing")
			return { label: "Validating", status: "Processing" };
		return { label: "Deployed", status: "None" };
	};

	let historyRequestSeq = 0;
	onCleanup(() => {
		historyRequestSeq++;
	});

	const loadHistory = async (cursor?: string) => {
		const rId = repoId();
		const bmId = bookmarkId();
		if (!rId || !bmId) return;
		if (cursor && (loadingMore() || loadingList())) return;
		const seq = ++historyRequestSeq;
		if (cursor) setLoadingMore(true);
		else setLoadingList(true);
		setListError(null);
		try {
			const data = await api.repos.history(rId, {
				bookmark_id: bmId,
				limit: 50,
				by_author: false,
				by_changes: 100,
				by_tag: true,
				by_time: 60 * 5,
				cursor,
			});
			if (seq !== historyRequestSeq) return;
			if (cursor) {
				setHistory((prev) =>
					prev
						? {
								changes: [...prev.changes, ...data.changes],
								users: mergeUsers(prev.users, data.users),
								room_members: [...prev.room_members, ...data.room_members],
								thread_members: [
									...prev.thread_members,
									...data.thread_members,
								],
								cursor: data.cursor,
							}
						: data,
				);
			} else {
				setHistory(data);
			}
		} catch (e) {
			if (seq !== historyRequestSeq) return;
			console.error("Failed to load redex history:", e);
			setListError("Failed to load history");
		} finally {
			if (seq === historyRequestSeq) {
				setLoadingList(false);
				setLoadingMore(false);
			}
		}
	};

	createEffect(
		on(
			() => ({ rId: repoId(), bmId: bookmarkId() }),
			({ rId, bmId }) => {
				historyRequestSeq++;
				setHistory(null);
				setListError(null);
				setLoadingList(false);
				setLoadingMore(false);
				if (!rId || !bmId) return;
				void loadHistory();
			},
		),
	);

	const isSelectedInList = createMemo(() => {
		const cId = selectedChangeId();
		if (!cId) return true;
		return Boolean(
			history()?.changes.some(
				(g) => g.end_change_id === cId || g.start_change_id === cId,
			),
		);
	});

	return (
		<div class="script-history-pane">
			<div class="history-revisions">
				<ul class="history-list">
					<li
						class="history-item history-current-item"
						classList={{ selected: !s.isViewingHistory() }}
						role="button"
						tabindex="0"
						onClick={() => s.setSelectedHistoryChangeId(undefined)}
						onKeyDown={(e) => {
							if (e.key === "Enter" || e.key === " ") {
								e.preventDefault();
								s.setSelectedHistoryChangeId(undefined);
							}
						}}
					>
						<div class="history-item-top">
							<span class="history-item-time">Current</span>
						</div>
						<div class="history-item-sub">
							<span class="history-item-summary dim">Working copy</span>
						</div>
					</li>

					<Show
						when={
							selectedChangeId() && !isSelectedInList()
								? s.historyChange()
								: undefined
						}
					>
						{(d) => {
							const badge = () => deployBadgeForChange(d().id);
							return (
								<li
									class="history-item selected"
									onContextMenu={(e) => openChangeMenu(e, d().id, d())}
								>
									<div class="history-item-top">
										<span class="history-item-time">
											<Time date={getDate(d().created_at)} />
										</span>
										<Show when={badge()}>
											{(b) => (
												<span
													class="deploy-status-badge"
													data-status={b().status}
												>
													{b().label}
												</span>
											)}
										</Show>
									</div>
									<div class="history-item-sub">
										<HistoryAuthors
											authorIds={d().authors}
											users={history()?.users}
										/>
										<span
											class="history-item-summary"
											classList={{ "is-custom": Boolean(d().summary) }}
										>
											{d().summary || d().auto_summary || "Deploy snapshot"}
										</span>
									</div>
								</li>
							);
						}}
					</Show>

					<Show when={loadingList()}>
						<li class="history-state dim">Loading history…</li>
					</Show>
					<Show when={listError()}>
						{(msg) => <li class="history-state error">{msg()}</li>}
					</Show>

					<Show when={!loadingList() && !listError()}>
						<For each={history()?.changes}>
							{(group) => {
								const isSelected = () =>
									selectedChangeId() === group.end_change_id ||
									selectedChangeId() === group.start_change_id;
								const label = () => group.summary || group.auto_summary;
								const sources = () => notableSources(group);
								const deployBadge = () =>
									deployBadgeForChange(group.end_change_id) ??
									deployBadgeForChange(group.start_change_id);
								const toggle = () => {
									if (isSelected()) {
										s.setSelectedHistoryChangeId(undefined);
									} else {
										s.setSelectedHistoryChangeId(group.end_change_id);
									}
								};
								return (
									<li
										class="history-item"
										classList={{ selected: isSelected() }}
										role="button"
										tabindex="0"
										onClick={toggle}
										onContextMenu={(e) =>
											openChangeMenu(e, group.end_change_id, group)
										}
										onKeyDown={(e) => {
											if (e.key === "Enter" || e.key === " ") {
												e.preventDefault();
												toggle();
											}
										}}
									>
										<div class="history-item-top">
											<span class="history-item-time">
												<Time date={getDate(group.end_time)} />
											</span>
											<Show when={deployBadge()}>
												{(b) => (
													<span
														class="deploy-status-badge"
														data-status={b().status}
													>
														{b().label}
													</span>
												)}
											</Show>
											<div class="history-item-right">
												<DiffStat
													added={group.stat_added}
													removed={group.stat_removed}
												/>
											</div>
										</div>
										<div class="history-item-sub">
											<HistoryAuthors
												authorIds={group.authors}
												users={history()?.users}
											/>
											<Show when={label()}>
												{(text) => (
													<span
														class="history-item-summary"
														classList={{
															"is-custom": Boolean(group.summary),
														}}
														title={text()}
													>
														{text()}
													</span>
												)}
											</Show>
											<For each={sources()}>
												{(src) => <span class="history-source-tag">{src}</span>}
											</For>
										</div>
									</li>
								);
							}}
						</For>
						<Show when={history()?.cursor}>
							{(cursor) => (
								<li class="history-load-more-row">
									<button
										type="button"
										class="button small history-load-more"
										disabled={loadingMore()}
										onClick={() => loadHistory(cursor())}
									>
										{loadingMore() ? "Loading…" : "Load more"}
									</button>
								</li>
							)}
						</Show>
						<Show when={(history()?.changes.length ?? 0) === 0}>
							<li class="history-state dim">No history yet</li>
						</Show>
					</Show>
				</ul>
			</div>
		</div>
	);
};
