import { autoUpdate, flip, offset, shift } from "@floating-ui/dom";
import type { Bookmark } from "sdk";
import { useFloating } from "solid-floating-ui";
import {
	createMemo,
	createSignal,
	For,
	type JSX,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { Portal } from "solid-js/web";
import { useRepos, useUsers } from "@/api";
import { Icon } from "@/atoms/Icon";
import { Search } from "@/atoms/Search";
import { timeAgo } from "@/atoms/Time";
import { useCurrentUser } from "@/contexts/currentUser";
import { useModals } from "@/contexts/modal";
import { getDate } from "@/utils/general";
import {
	icBranch,
	icBranchDefault,
	icBranchFork,
	icBranchNew,
	icBranchPrivate,
	icCheck,
	icDelete,
	icMergeFull,
	icPin,
	icRename,
	icRestore1,
	icSync,
} from "@/utils/icons";

export type MenubarItemProps = {
	button: JSX.Element;
	children: (close: () => void) => JSX.Element;
};

export const MenubarItem = (props: MenubarItemProps) => {
	const [buttonRef, setButtonRef] = createSignal<HTMLElement>();
	const [menuRef, setMenuRef] = createSignal<HTMLElement>();
	const [open, setOpen] = createSignal(false);

	const pos = useFloating(buttonRef, menuRef, {
		whileElementsMounted: autoUpdate,
		placement: "bottom-start",
		middleware: [offset(4), flip(), shift()],
	});

	onMount(() => {
		const close = (e: MouseEvent) => {
			const target = e.target as HTMLElement;
			const m = menuRef();
			const b = buttonRef();
			if (m?.contains(target) || b?.contains(target)) return;
			setOpen(false);
		};
		const onKeyDown = (e: KeyboardEvent) => {
			if (e.key === "Escape" && open()) setOpen(false);
		};

		window.addEventListener("click", close);
		window.addEventListener("keydown", onKeyDown);
		onCleanup(() => {
			window.removeEventListener("click", close);
			window.removeEventListener("keydown", onKeyDown);
		});
	});

	return (
		<>
			<button
				type="button"
				class="button"
				ref={setButtonRef}
				onClick={() => setOpen(!open())}
				classList={{ active: open() }}
			>
				{props.button}
			</button>
			<Show when={open()}>
				<Portal>
					<menu
						class="document-menu"
						ref={setMenuRef}
						style={{
							position: pos.strategy,
							top: `${pos.y ?? 0}px`,
							left: `${pos.x ?? 0}px`,
							"z-index": 100,
						}}
					>
						{props.children(() => setOpen(false))}
					</menu>
				</Portal>
			</Show>
		</>
	);
};

export type BookmarkSwitcherProps = {
	repoId: string;
	bookmarkId: string;
	defaultBookmarkId: string;
	onSelectBookmark: (bookmarkId: string) => void;
	suggestedRenames?: string[];
	onSync?: (bookmark: Bookmark) => Promise<void> | void;
	onMerge?: (bookmark: Bookmark) => Promise<void> | void;
	onViewHistory?: () => void;
	isHistoryOpen?: boolean;
	canEdit?: boolean;
	canManage?: boolean;
};

export const BookmarkSwitcher = (props: BookmarkSwitcherProps) => {
	const [, modalCtl] = useModals();
	const repos = useRepos();
	const users = useUsers();
	const currentUser = useCurrentUser();
	const [filterText, setFilterText] = createSignal("");
	const canEdit = () => props.canEdit ?? true;
	const canManage = () => props.canManage ?? canEdit();

	const bookmarkList = repos.useBookmarks(() => props.repoId);

	const bookmarkLabel = (bookmark?: Bookmark) =>
		bookmark?.name || bookmark?.auto_name || "unnamed";

	const filteredBookmarks = createMemo(() => {
		const list = bookmarkList();
		if (!list) return [];
		const filter = filterText().toLowerCase();
		const defId = props.defaultBookmarkId;
		return list.state.ids
			.map((id) => repos.bookmarks.get(id))
			.filter((b): b is Bookmark => b !== undefined)
			.filter((b) => b.id !== defId)
			.filter(
				(b) =>
					!filter ||
					(b.name?.toLowerCase().includes(filter) ?? false) ||
					(b.auto_name?.toLowerCase().includes(filter) ?? false) ||
					(b.description?.toLowerCase().includes(filter) ?? false),
			);
	});

	const filteredBranches = createMemo(() =>
		filteredBookmarks().filter((b) => b.state !== "Pinned"),
	);

	const filteredPinned = createMemo(() =>
		filteredBookmarks().filter((b) => b.state === "Pinned"),
	);

	const currentBookmark = createMemo(() =>
		repos.bookmarks.get(props.bookmarkId),
	);
	const defaultBookmark = createMemo(() =>
		repos.bookmarks.get(props.defaultBookmarkId),
	);

	const isDefaultBookmark = () => props.bookmarkId === props.defaultBookmarkId;
	const isCurrentActive = () =>
		(currentBookmark()?.state ?? "Active") === "Active";
	const hasParentBookmark = () => Boolean(currentBookmark()?.parent_id);

	// Matches backend ServiceDocuments::authorize_bookmark_edit(..., require_manage_for_others = true)
	const canManageCurrentBookmark = () => {
		const bm = currentBookmark();
		if (!bm) {
			return isDefaultBookmark() ? canEdit() : false;
		}
		const userId = currentUser()?.id;
		if (bm.private && bm.creator_id !== userId) return false;
		if (bm.creator_id !== userId && bm.id !== props.defaultBookmarkId) {
			return canManage();
		}
		return canEdit();
	};

	const handleNewBookmark = async (isPrivate: boolean) => {
		try {
			const bookmark = await repos.createBookmark(props.repoId, {
				source: { type: "Bookmark", bookmark_id: props.bookmarkId },
				name: isPrivate ? "untitled private branch" : "untitled branch",
				private: isPrivate,
				pinned: false,
			});
			props.onSelectBookmark(bookmark.id);
		} catch (e) {
			console.error("Failed to create bookmark:", e);
		}
	};

	const handlePinRevision = () => {
		modalCtl.prompt("revision tag name", async (name) => {
			if (!name?.trim()) return;
			try {
				await repos.createBookmark(props.repoId, {
					source: { type: "Bookmark", bookmark_id: props.bookmarkId },
					name: name.trim(),
					private: false,
					pinned: true,
				});
			} catch (e) {
				console.error("Failed to pin revision:", e);
			}
		});
	};

	const handleCommit = () => {
		modalCtl.prompt("commit message (optional)", async (summary) => {
			try {
				await repos.flushBookmark(props.repoId, props.bookmarkId, {
					summary: summary?.trim() || null,
				});
			} catch (e) {
				console.error("Failed to commit edits:", e);
			}
		});
	};

	const handleSyncBookmark = async () => {
		const bookmark = currentBookmark();
		if (!bookmark?.parent_id || !canManageCurrentBookmark()) return;
		if (props.onSync) {
			await props.onSync(bookmark);
			return;
		}
		try {
			await repos.syncBookmark(props.repoId, props.bookmarkId);
		} catch (e) {
			console.error("Failed to sync bookmark:", e);
		}
	};

	const handleMergeFull = async () => {
		const bookmark = currentBookmark();
		if (!bookmark?.parent_id || !canManageCurrentBookmark() || !canEdit()) {
			return;
		}
		if (props.onMerge) {
			await props.onMerge(bookmark);
			return;
		}
		try {
			await repos.mergeBookmark(props.repoId, props.bookmarkId);
			props.onSelectBookmark(bookmark.parent_id ?? props.defaultBookmarkId);
		} catch (e) {
			console.error("Failed to merge bookmark:", e);
		}
	};

	const handleRenameBookmark = () => {
		const bookmark = currentBookmark();
		if (!bookmark || !canManageCurrentBookmark()) return;

		modalCtl.prompt("rename bookmark", (newName) => {
			if (newName && newName !== bookmark.name) {
				repos.updateBookmark(props.repoId, bookmark.id, {
					name: newName,
				});
			}
		});
	};

	const handleMakePublic = async () => {
		const bookmark = currentBookmark();
		if (!bookmark || !bookmark.private) return;
		try {
			await repos.updateBookmark(props.repoId, bookmark.id, {
				private: false,
			});
		} catch (e) {
			console.error("Failed to make bookmark public:", e);
		}
	};

	const handleDeleteBookmark = () => {
		const bookmark = currentBookmark();
		if (!bookmark || isDefaultBookmark()) return;

		modalCtl.confirm(
			`Are you sure you want to delete "${bookmarkLabel(bookmark)}"?`,
			async (confirmed) => {
				if (confirmed) {
					try {
						await repos.deleteBookmark(props.repoId, bookmark.id);
						props.onSelectBookmark(props.defaultBookmarkId);
					} catch (e) {
						console.error("Failed to delete bookmark:", e);
					}
				}
			},
		);
	};

	return (
		<div class="menu-group">
			<MenubarItem
				button={
					currentBookmark()?.name ||
					currentBookmark()?.auto_name ||
					(isDefaultBookmark() ? "main" : "unnamed")
				}
			>
				{(close) => (
					<div style="display:flex">
						<div class="document-branch-list">
							<Search
								placeholder="filter bookmarks..."
								onInput={(input) => setFilterText(input)}
								ref={(el) => queueMicrotask(() => el.focus())}
							/>
							<ul>
								<li
									class="default"
									classList={{
										selected: isDefaultBookmark(),
									}}
									onClick={() => {
										props.onSelectBookmark(props.defaultBookmarkId);
										close();
									}}
								>
									<button type="button" class="button">
										<Icon src={icBranchDefault} />
										<div class="info">
											<div>{defaultBookmark()?.name || "main"}</div>
											<div class="dim">the default branch</div>
										</div>
									</button>
								</li>
								<For each={filteredBranches()}>
									{(bookmark) => {
										const creator = users.cache.get(bookmark.creator_id);
										const stateColor =
											bookmark.state === "Active"
												? "color: $color-green"
												: "color: $color-fg-500";
										return (
											<li classList={{ private: bookmark.private }}>
												<button
													type="button"
													class="button"
													onClick={() => {
														props.onSelectBookmark(bookmark.id);
														close();
													}}
													classList={{
														selected: props.bookmarkId === bookmark.id,
													}}
												>
													<Icon
														src={bookmark.private ? icBranchPrivate : icBranch}
													/>
													<div class="info">
														<div>
															{bookmarkLabel(bookmark)}
															{bookmark.private && (
																<span class="dim"> (private)</span>
															)}
														</div>
														<div class="dim" style={stateColor}>
															{bookmark.state.toLowerCase()}
															{creator && (
																<>
																	{" "}
																	· created by{" "}
																	<b>
																		{creator.relationship.petname ||
																			creator.name}
																	</b>
																</>
															)}
															{bookmark.created_at && (
																<> · {timeAgo(getDate(bookmark.created_at))}</>
															)}
														</div>
													</div>
												</button>
											</li>
										);
									}}
								</For>
								<Show when={filteredPinned().length > 0}>
									<li class="separator"></li>
									<For each={filteredPinned()}>
										{(pinned) => {
											const creator = users.cache.get(pinned.creator_id);
											return (
												<li>
													<button
														type="button"
														class="button"
														onClick={() => {
															props.onSelectBookmark(pinned.id);
															close();
														}}
														classList={{
															selected: props.bookmarkId === pinned.id,
														}}
													>
														<Icon src={icPin} />
														<div class="info">
															<div>{bookmarkLabel(pinned)}</div>
															<div class="dim">
																pinned
																{creator && (
																	<>
																		{" "}
																		·{" "}
																		<b>
																			{creator.relationship.petname ||
																				creator.name}
																		</b>
																	</>
																)}
																{pinned.created_at && (
																	<> · {timeAgo(getDate(pinned.created_at))}</>
																)}
															</div>
														</div>
													</button>
												</li>
											);
										}}
									</For>
								</Show>
								<Show when={canEdit()}>
									<li class="separator"></li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handleNewBookmark(false);
												close();
											}}
										>
											<Icon src={icBranchNew} />
											<div class="info">
												<div>New branch</div>
												<div class="dim">Fork a new collaborative branch</div>
											</div>
										</button>
									</li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handleNewBookmark(true);
												close();
											}}
										>
											<Icon src={icBranchFork} />
											<div class="info">
												<div>New private branch</div>
												<div class="dim">
													Fork a private branch only visible to you
												</div>
											</div>
										</button>
									</li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handlePinRevision();
												close();
											}}
										>
											<Icon src={icPin} />
											<div class="info">
												<div>Pin revision</div>
												<div class="dim">
													Tag the current state of this branch
												</div>
											</div>
										</button>
									</li>
								</Show>
							</ul>
						</div>
						<div class="document-branch-actions">
							<h3 class="dim header">actions</h3>
							<ul>
								<Show when={canEdit() && isCurrentActive()}>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleCommit();
												close();
											}}
										>
											<Icon src={icCheck} />
											<div class="info">
												<div>commit</div>
												<div class="dim">save recent edits to history</div>
											</div>
										</button>
									</li>
								</Show>
								<Show when={props.onViewHistory}>
									<li>
										<button
											type="button"
											class="button"
											classList={{ active: Boolean(props.isHistoryOpen) }}
											onClick={() => {
												props.onViewHistory?.();
												close();
											}}
										>
											<Icon src={icRestore1} />
											<div class="info">
												<div>
													{props.isHistoryOpen
														? "close history"
														: "view history"}
												</div>
												<div class="dim">browse previous revisions</div>
											</div>
										</button>
									</li>
								</Show>
								<Show
									when={
										canManageCurrentBookmark() &&
										!isDefaultBookmark() &&
										isCurrentActive() &&
										hasParentBookmark()
									}
								>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleSyncBookmark();
												close();
											}}
										>
											<Icon src={icSync} />
											<div class="info">
												<div>sync</div>
												<div class="dim">pull changes from parent</div>
											</div>
										</button>
									</li>
									<Show when={canEdit()}>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleMergeFull();
													close();
												}}
											>
												<Icon src={icMergeFull} />
												<div class="info">
													<div>merge</div>
													<div class="dim">fully merge all changes</div>
												</div>
											</button>
										</li>
									</Show>
								</Show>
								<Show
									when={
										canManageCurrentBookmark() && currentBookmark()?.private
									}
								>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleMakePublic();
												close();
											}}
										>
											<Icon src={icBranch} />
											<div class="info">
												<div>make public</div>
												<div class="dim">allow others to see this branch</div>
											</div>
										</button>
									</li>
								</Show>
								<Show when={canManageCurrentBookmark() && !isDefaultBookmark()}>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleDeleteBookmark();
												close();
											}}
										>
											<Icon src={icDelete} />
											<div class="info">
												<div style="color: $color-warn">delete</div>
												<div class="dim">permanently remove this bookmark</div>
											</div>
										</button>
									</li>
								</Show>
							</ul>
							<Show when={canManageCurrentBookmark()}>
								<h3 class="dim header" style="margin-top: 8px;">
									rename bookmark
								</h3>
								<ul>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleRenameBookmark();
												close();
											}}
										>
											<Icon src={icRename} />
											<div class="info">
												<div>rename</div>
												<div class="dim">change the name of this bookmark</div>
											</div>
										</button>
									</li>
									<Show
										when={
											!isDefaultBookmark() &&
											(props.suggestedRenames?.length ?? 0) > 0
										}
									>
										<For each={props.suggestedRenames}>
											{(name) => (
												<li>
													<button
														type="button"
														class="button"
														onClick={() => {
															const bookmark = currentBookmark();
															if (bookmark) {
																repos.updateBookmark(
																	props.repoId,
																	bookmark.id,
																	{
																		name,
																	},
																);
															}
															close();
														}}
													>
														<Icon src={icRename} />
														<div class="info">
															<div>{name}</div>
															<div class="dim">use suggested name</div>
														</div>
													</button>
												</li>
											)}
										</For>
									</Show>
								</ul>
							</Show>
						</div>
					</div>
				)}
			</MenubarItem>
		</div>
	);
};
