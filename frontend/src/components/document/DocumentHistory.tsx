import type {
	ChangeGroup,
	Channel,
	DocumentContentPut,
	HistoryPagination,
	User,
} from "sdk";
import { createEffect, createMemo, createSignal, For, on, Show } from "solid-js";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time.tsx";
import { Avatar } from "@/avatar/UserAvatar.tsx";
import { useChannel } from "@/contexts/channel.tsx";
import { getDate } from "@/utils/general";
import { icX } from "@/utils/icons";
import { useDocument } from "./context";

type DocumentHistoryProps = {
	channel: Channel;
};

const AvatarWithTooltip = (props: { user?: User; name: string }) => {
	let wrap: HTMLDivElement | undefined;
	let tipEl: HTMLDivElement | undefined;
	const [visible, setVisible] = createSignal(false);
	const [position, setPosition] = createSignal({ x: 0, y: 0 });

	const updatePosition = () => {
		if (!wrap) return;
		const rect = wrap.getBoundingClientRect();
		setPosition({ x: rect.left, y: rect.top - 40 });
	};

	const showTip = () => {
		updatePosition();
		setVisible(true);
	};

	const hideTip = () => setVisible(false);

	createEffect(() => {
		if (visible()) {
			window.addEventListener("scroll", updatePosition, true);
			window.addEventListener("resize", updatePosition);
			return () => {
				window.removeEventListener("scroll", updatePosition, true);
				window.removeEventListener("resize", updatePosition);
			};
		}
	});

	return (
		<>
			<div
				ref={wrap!}
				onMouseEnter={showTip}
				onMouseLeave={hideTip}
				style="display: inline-block"
			>
				<Avatar animate={false} user={props.user} pad={2} />
			</div>
			<Show when={visible()}>
				<div
					ref={tipEl!}
					class="tooltip"
					style={{
						position: "fixed",
						left: `${position().x}px`,
						top: `${position().y}px`,
					}}
				>
					<div class="base"></div>
					<div class="inner">{props.name}</div>
				</div>
			</Show>
		</>
	);
};

function mergeUsers(existing: User[], incoming: User[]): User[] {
	const seen = new Map<string, User>();
	for (const u of existing) seen.set(u.id, u);
	for (const u of incoming) seen.set(u.id, u);
	return Array.from(seen.values());
}

export const DocumentHistory = (_props: DocumentHistoryProps) => {
	const api = useApi();
	const [, setCh] = useChannel()!;
	const [history, setHistory] = createSignal<HistoryPagination | null>(null);
	const [loading, setLoading] = createSignal(false);
	const [loadingMore, setLoadingMore] = createSignal(false);
	const [restoring, setRestoring] = createSignal(false);
	const [error, setError] = createSignal<string | null>(null);
	const doc = useDocument();

	const isRevertShown = () => doc.selectedChange();

	const activeDocumentId = createMemo(() => {
		const bookmark = api.repos.bookmarks.get(doc.bookmarkId());
		if (bookmark) {
			if (bookmark.state !== "Active") return undefined;
			return (
				bookmark.root_document_id ??
				(bookmark.id === doc.defaultBookmarkId()
					? doc.defaultDocumentId()
					: undefined)
			);
		}
		return doc.bookmarkId() === doc.defaultBookmarkId()
			? doc.defaultDocumentId()
			: undefined;
	});

	const loadHistory = async (cursor?: string) => {
		if (cursor) {
			setLoadingMore(true);
		} else {
			setLoading(true);
		}
		setError(null);
		try {
			const data = await api.repos.history(doc.repoId(), {
				bookmark_id: doc.bookmarkId(),
				limit: 50,
				by_author: false,
				by_changes: 100,
				by_tag: true,
				by_time: 60 * 5,
				cursor,
			});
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
			console.error("Failed to load document history:", e);
			setError("Failed to load history");
		} finally {
			setLoading(false);
			setLoadingMore(false);
		}
	};

	createEffect(
		on(
			() => ({
				repoId: doc.repoId(),
				bookmarkId: doc.bookmarkId(),
			}),
			() => {
				doc.setSelectedChange(null);
				doc.setHoverChange(null);
				loadHistory();
			},
		),
	);

	const close = () => {
		setCh("history_view", false);
		doc.setHoverChange(null);
		doc.setSelectedChange(null);
	};

	const handleRestore = async () => {
		const selected = doc.selectedChange();
		const documentId = activeDocumentId();
		if (!selected || !documentId || restoring()) return;

		setRestoring(true);
		try {
			const content = await api.repos.getChangeProseContent(
				doc.repoId(),
				selected.endChangeId,
			);
			if (!content) return;

			await api.documents.putContent(documentId, {
				type: "Prose",
				// biome-ignore lint/suspicious/noExplicitAny: utoipa aliases Component<Create> to Component
				components: content.components as any,
			} as DocumentContentPut);

			close();
		} catch (e) {
			console.error("Failed to restore document revision:", e);
		} finally {
			setRestoring(false);
		}
	};

	const formatSources = (group: ChangeGroup): string | null => {
		const notable = group.sources.filter((s) => s !== "Auto");
		if (notable.length === 0) return null;
		return notable.map((s) => s.toLowerCase()).join(", ");
	};

	return (
		<div class="document-history">
			<header class="document-history-header">
				<h3>History</h3>
				<button
					type="button"
					class="button icon-button"
					data-tooltip="Close"
					onClick={close}
				>
					<Icon src={icX} />
				</button>
			</header>
			<div class="document-history-content">
				<Show when={loading()}>
					<div>Loading history...</div>
				</Show>
				<Show when={error()}>
					<div class="error">{error()}</div>
				</Show>
				<Show when={!loading() && !error() && history()}>
					<div
						class="history-list"
						onMouseLeave={() => doc.setHoverChange(null)}
					>
						<For each={history()?.changes}>
							{(group) => {
								const isSelected = () =>
									doc.selectedChange() !== null &&
									doc.selectedChange()!.startChangeId ===
										group.start_change_id &&
									doc.selectedChange()!.endChangeId === group.end_change_id;
								const label = () => group.summary || group.auto_summary;
								const sources = () => formatSources(group);
								return (
									<div
										class="history-item"
										classList={{ selected: isSelected() }}
										onClick={() => {
											if (isSelected()) {
												doc.setSelectedChange(null);
											} else {
												doc.setSelectedChange({
													startChangeId: group.start_change_id,
													endChangeId: group.end_change_id,
												});
											}
										}}
										onMouseEnter={() =>
											doc.setHoverChange({
												startChangeId: group.start_change_id,
												endChangeId: group.end_change_id,
											})
										}
									>
										<div class="history-item-header">
											<Time date={getDate(group.end_time)} />
											<div style="flex:1"></div>
											<div class="history-item-stat history-item-stat-added">
												+{group.stat_added}
											</div>
											<div class="history-item-stat history-item-stat-removed">
												-{group.stat_removed}
											</div>
										</div>
										<Show when={label() || sources()}>
											<div class="history-item-summary dim">
												{label()}
												<Show when={label() && sources()}> · </Show>
												{sources()}
											</div>
										</Show>
										<div class="history-item-authors">
											{(() => {
												const visibleAuthors = group.authors.slice(0, 5);
												const remainingCount = group.authors.length - 5;
												return (
													<>
														<For each={visibleAuthors}>
															{(authorId) => {
																const user = history()?.users.find(
																	(u) => u.id === authorId,
																);
																const userName = user?.name ?? authorId;
																return (
																	<AvatarWithTooltip
																		user={user}
																		name={userName}
																	/>
																);
															}}
														</For>
														{remainingCount > 0 && (
															<div
																class="avatar avatar-remaining"
																title={`${remainingCount} more author(s)`}
															>
																+{remainingCount}
															</div>
														)}
													</>
												);
											})()}
										</div>
									</div>
								);
							}}
						</For>
						<Show when={history()?.cursor}>
							{(cursor) => (
								<button
									type="button"
									class="button"
									disabled={loadingMore()}
									onClick={() => loadHistory(cursor())}
								>
									{loadingMore() ? "Loading..." : "Load more"}
								</button>
							)}
						</Show>
					</div>
				</Show>
				<Show when={!loading() && !error() && !history()}>
					<div>No history available</div>
				</Show>
			</div>
			<div class="document-revert" classList={{ show: !!isRevertShown() }}>
				<div class="inner">
					<div class="warning">Viewing revision</div>
					<button
						type="button"
						class="button reset"
						onClick={close}
					>
						Cancel
					</button>
					<Show when={activeDocumentId()}>
						<button
							type="button"
							class="button save"
							disabled={restoring()}
							onClick={handleRestore}
						>
							{restoring() ? "Restoring..." : "Restore"}
						</button>
					</Show>
				</div>
			</div>
		</div>
	);
};
