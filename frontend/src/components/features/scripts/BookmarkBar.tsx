import { autoUpdate, flip, offset, shift } from "@floating-ui/dom";
import type { Bookmark, MergeConflict, MergeFileResolution } from "sdk";
import { useFloating } from "solid-floating-ui";
import {
	createMemo,
	createSignal,
	For,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { Portal } from "solid-js/web";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { useModals2 } from "@/contexts/modal";
import { Item, Menu, Separator } from "@/menus/Parts";
import {
	icBranch,
	icBranchDefault,
	icBranchPrivate,
	icChevron,
} from "@/utils/icons";
import { useScript } from "./context";
import {
	extractMergeConflicts,
	MergeConflictModal,
} from "./MergeConflictModal";

export const BookmarkBar = () => {
	const api = useApi();
	const s = useScript();
	const modals = useModals2();

	const script = () => s.activeScript();
	const activeBookmark = () => s.activeBookmark();

	const bookmarks = createMemo<Bookmark[]>(() => {
		const scr = script();
		if (!scr) return [];
		const list: Bookmark[] = [];
		for (const bm of api.repos.bookmarks.values()) {
			if (bm.repo_id === scr.repo_id) {
				list.push(bm);
			}
		}
		return list.sort((a, b) => {
			if (a.id === scr.default_bookmark_id) return -1;
			if (b.id === scr.default_bookmark_id) return 1;
			return (a.name ?? a.id).localeCompare(b.name ?? b.id);
		});
	});

	const [menuOpen, setMenuOpen] = createSignal(false);
	const [triggerEl, setTriggerEl] = createSignal<HTMLButtonElement>();
	const [menuEl, setMenuEl] = createSignal<HTMLElement>();
	const [busy, setBusy] = createSignal(false);
	const [statusMsg, setStatusMsg] = createSignal<string | null>(null);
	const [forkOpen, setForkOpen] = createSignal(false);
	const [forkName, setForkName] = createSignal("");
	const [forkPrivate, setForkPrivate] = createSignal(false);
	const [conflictState, setConflictState] = createSignal<{
		action: "sync" | "merge";
		conflicts: MergeConflict[];
		sourceBookmarkId: string;
		targetBookmarkId: string;
	} | null>(null);

	const floating = useFloating(triggerEl, menuEl, {
		whileElementsMounted: autoUpdate,
		placement: "bottom-start",
		middleware: [offset(2), flip({ padding: 8 }), shift({ padding: 8 })],
	});

	onMount(() => {
		const onDocMouseDown = (e: MouseEvent) => {
			if (!menuOpen()) return;
			const target = e.target as Node;
			if (triggerEl()?.contains(target) || menuEl()?.contains(target)) return;
			setMenuOpen(false);
		};
		const onKeyDown = (e: KeyboardEvent) => {
			if (e.key === "Escape" && menuOpen()) {
				setMenuOpen(false);
			}
		};
		window.addEventListener("mousedown", onDocMouseDown);
		window.addEventListener("keydown", onKeyDown);
		onCleanup(() => {
			window.removeEventListener("mousedown", onDocMouseDown);
			window.removeEventListener("keydown", onKeyDown);
		});
	});

	const selectBookmark = (bookmarkId: string) => {
		s.setActiveBookmarkId(bookmarkId);
		s.setActiveFileId(undefined);
		setMenuOpen(false);
	};

	const isDefault = (bm?: Bookmark) => {
		const scr = script();
		const target = bm ?? activeBookmark();
		return !!scr && !!target && target.id === scr.default_bookmark_id;
	};

	const isActive = () => activeBookmark()?.state === "Active";

	const bookmarkIcon = (bm?: Bookmark) => {
		if (!bm) return icBranch;
		if (isDefault(bm)) return icBranchDefault;
		if (bm.private) return icBranchPrivate;
		return icBranch;
	};

	const handleFork = async () => {
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm) return;
		const name = forkName().trim();
		if (!name) return;

		setBusy(true);
		setStatusMsg(null);
		try {
			const created = await api.repos.createBookmark(scr.repo_id, {
				name,
				private: forkPrivate(),
				pinned: false,
				source: { type: "Bookmark", bookmark_id: bm.id },
			});
			selectBookmark(created.id);
			setForkName("");
			setForkPrivate(false);
			setForkOpen(false);
		} catch (e) {
			setStatusMsg(e instanceof Error ? e.message : "Failed to fork bookmark");
		} finally {
			setBusy(false);
		}
	};

	const handlePin = async () => {
		setMenuOpen(false);
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm) return;
		const name = await modals.prompt("Milestone tag name:");
		if (!name?.trim()) return;

		setBusy(true);
		setStatusMsg(null);
		try {
			await api.repos.createBookmark(scr.repo_id, {
				name: name.trim(),
				pinned: true,
				source: { type: "Bookmark", bookmark_id: bm.id },
			});
			setStatusMsg(`Pinned "${name.trim()}"`);
		} catch (e) {
			setStatusMsg(e instanceof Error ? e.message : "Failed to pin bookmark");
		} finally {
			setBusy(false);
		}
	};

	const handleCommit = async () => {
		setMenuOpen(false);
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || bm.state !== "Active") return;

		setBusy(true);
		setStatusMsg(null);
		try {
			await api.repos.flushBookmark(scr.repo_id, bm.id, {});
			setStatusMsg("Committed changes");
		} catch (e) {
			setStatusMsg(e instanceof Error ? e.message : "Failed to commit");
		} finally {
			setBusy(false);
		}
	};

	const handleSync = async (resolutions?: MergeFileResolution[]) => {
		setMenuOpen(false);
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || !bm.parent_id) return;

		setBusy(true);
		setStatusMsg(null);
		try {
			await api.repos.syncBookmark(scr.repo_id, bm.id, {
				resolutions,
			});
			await api.repos.listFiles(scr.repo_id, bm.id);
			setConflictState(null);
			setStatusMsg("Synced from parent");
		} catch (e) {
			const conflicts = extractMergeConflicts(e);
			if (conflicts && conflicts.length > 0) {
				await Promise.all([
					api.repos.listFiles(scr.repo_id, bm.id),
					api.repos.listFiles(scr.repo_id, bm.parent_id),
				]);
				setConflictState({
					action: "sync",
					conflicts,
					sourceBookmarkId: bm.parent_id,
					targetBookmarkId: bm.id,
				});
			} else if (resolutions) {
				throw e;
			} else {
				setStatusMsg(e instanceof Error ? e.message : "Failed to sync");
			}
		} finally {
			setBusy(false);
		}
	};

	const handleMerge = async (resolutions?: MergeFileResolution[]) => {
		setMenuOpen(false);
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || !bm.parent_id) return;

		setBusy(true);
		setStatusMsg(null);
		try {
			const merged = await api.repos.mergeBookmark(scr.repo_id, bm.id, {
				resolutions,
			});
			setConflictState(null);
			if (merged.parent_id) {
				selectBookmark(merged.parent_id);
				await api.repos.listFiles(scr.repo_id, merged.parent_id);
			}
			setStatusMsg("Merged into parent");
		} catch (e) {
			const conflicts = extractMergeConflicts(e);
			if (conflicts && conflicts.length > 0) {
				await Promise.all([
					api.repos.listFiles(scr.repo_id, bm.id),
					api.repos.listFiles(scr.repo_id, bm.parent_id),
				]);
				setConflictState({
					action: "merge",
					conflicts,
					sourceBookmarkId: bm.id,
					targetBookmarkId: bm.parent_id,
				});
			} else if (resolutions) {
				throw e;
			} else {
				setStatusMsg(e instanceof Error ? e.message : "Failed to merge");
			}
		} finally {
			setBusy(false);
		}
	};

	const handleDelete = async () => {
		setMenuOpen(false);
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || isDefault(bm)) return;
		if (!(await modals.confirm(`Delete bookmark "${bm.name ?? bm.id}"?`)))
			return;

		setBusy(true);
		setStatusMsg(null);
		try {
			await api.repos.deleteBookmark(scr.repo_id, bm.id);
			selectBookmark(scr.default_bookmark_id);
		} catch (e) {
			setStatusMsg(e instanceof Error ? e.message : "Failed to delete");
		} finally {
			setBusy(false);
		}
	};

	return (
		<div class="script-bookmark-bar">
			<div class="bookmark-select-row">
				<button
					ref={setTriggerEl}
					type="button"
					class="bookmark-selector-btn"
					classList={{ open: menuOpen() }}
					aria-haspopup="menu"
					aria-expanded={menuOpen()}
					aria-label="Bookmark and actions"
					onClick={() => setMenuOpen((v) => !v)}
					disabled={!activeBookmark() && bookmarks().length === 0}
				>
					<Icon
						src={bookmarkIcon(activeBookmark())}
						alt=""
						color="currentColor"
					/>
					<span class="bookmark-name">
						{activeBookmark()?.name ??
							activeBookmark()?.id.slice(0, 8) ??
							"Bookmark"}
					</span>
					<Show when={activeBookmark() && activeBookmark()!.state !== "Active"}>
						<span
							class="bookmark-state-badge"
							data-state={activeBookmark()!.state}
						>
							{activeBookmark()!.state}
						</span>
					</Show>
					<Icon
						class="bookmark-chevron"
						src={icChevron}
						alt=""
						color="currentColor"
					/>
				</button>
			</div>

			<Portal mount={document.getElementById("overlay") ?? document.body}>
				<Show when={menuOpen()}>
					<div class="contextmenu">
						<div
							ref={setMenuEl}
							class="inner"
							style={{
								position: floating.strategy,
								top: "0px",
								left: "0px",
								translate: `${floating.x ?? 0}px ${floating.y ?? 0}px`,
								"min-width": `${Math.max(triggerEl()?.offsetWidth ?? 0, 180)}px`,
							}}
						>
							<Menu>
								<For each={bookmarks()}>
									{(bm) => {
										const selected = () => bm.id === s.activeBookmarkId();
										const meta = () => {
											const parts: string[] = [];
											if (isDefault(bm)) parts.push("default");
											if (bm.private) parts.push("private");
											if (bm.state !== "Active")
												parts.push(bm.state.toLowerCase());
											return parts.join(" · ");
										};
										return (
											<Item
												classList={{ selected: selected() }}
												onClick={() => selectBookmark(bm.id)}
											>
												<div>{bm.name ?? bm.id.slice(0, 8)}</div>
												<Show when={meta()}>
													<div class="subtext">{meta()}</div>
												</Show>
											</Item>
										);
									}}
								</For>
								<Show when={activeBookmark()}>
									<Separator />
									<Show when={isActive()}>
										<Item disabled={busy()} onClick={handleCommit}>
											<div>commit changes</div>
											<div class="subtext">Ctrl+S</div>
										</Item>
									</Show>
									<Item
										disabled={busy()}
										onClick={() => {
											setMenuOpen(false);
											setForkOpen((v) => !v);
										}}
									>
										fork bookmark…
									</Item>
									<Show when={isActive()}>
										<Item disabled={busy()} onClick={handlePin}>
											pin milestone…
										</Item>
									</Show>
									<Show when={isActive() && activeBookmark()?.parent_id}>
										<Separator />
										<Item disabled={busy()} onClick={() => handleSync()}>
											sync from parent
										</Item>
										<Item disabled={busy()} onClick={() => handleMerge()}>
											merge into parent
										</Item>
									</Show>
									<Show when={!isDefault()}>
										<Separator />
										<Item
											color="danger"
											disabled={busy()}
											onClick={handleDelete}
										>
											delete bookmark
										</Item>
									</Show>
								</Show>
							</Menu>
						</div>
					</div>
				</Show>
			</Portal>

			<Show when={forkOpen()}>
				<div class="bookmark-fork-form">
					<input
						type="text"
						placeholder="New bookmark name..."
						value={forkName()}
						onInput={(e) => setForkName(e.currentTarget.value)}
						onKeyDown={(e) => {
							if (e.key === "Enter") handleFork();
							if (e.key === "Escape") setForkOpen(false);
						}}
						autofocus
					/>
					<div class="fork-form-footer">
						<label class="fork-private-toggle">
							<input
								type="checkbox"
								checked={forkPrivate()}
								onChange={(e) => setForkPrivate(e.currentTarget.checked)}
							/>
							Private
						</label>
						<div class="fork-form-buttons">
							<button
								type="button"
								class="button small"
								onClick={() => setForkOpen(false)}
							>
								Cancel
							</button>
							<button
								type="button"
								class="button small primary"
								onClick={handleFork}
								disabled={busy() || !forkName().trim()}
							>
								Fork
							</button>
						</div>
					</div>
				</div>
			</Show>

			<Show when={statusMsg()}>
				{(msg) => <div class="bookmark-status">{msg()}</div>}
			</Show>

			<Show when={conflictState()}>
				{(cs) => (
					<MergeConflictModal
						actionLabel={cs().action === "sync" ? "Sync" : "Merge"}
						conflicts={cs().conflicts}
						sourceFiles={api.repos.files.get(cs().sourceBookmarkId) ?? []}
						targetFiles={api.repos.files.get(cs().targetBookmarkId) ?? []}
						onResolve={async (resolutions) => {
							if (cs().action === "sync") {
								await handleSync(resolutions);
							} else {
								await handleMerge(resolutions);
							}
						}}
						onCancel={() => setConflictState(null)}
					/>
				)}
			</Show>
		</div>
	);
};
