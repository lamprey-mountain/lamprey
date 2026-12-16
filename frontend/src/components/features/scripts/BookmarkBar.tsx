import type { Bookmark, MergeConflict, MergeFileResolution } from "sdk";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
import { useScript } from "./context";
import {
	extractMergeConflicts,
	MergeConflictModal,
} from "./MergeConflictModal";

export const BookmarkBar = () => {
	const api = useApi();
	const s = useScript();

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

	const selectBookmark = (bookmarkId: string) => {
		s.setActiveBookmarkId(bookmarkId);
		s.setActiveFileId(undefined);
	};

	const isDefault = () => {
		const scr = script();
		const bm = activeBookmark();
		return !!scr && !!bm && bm.id === scr.default_bookmark_id;
	};

	const isActive = () => activeBookmark()?.state === "Active";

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
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm) return;
		const name = window.prompt("Milestone tag name:");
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

	const handleFlush = async () => {
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || bm.state !== "Active") return;

		setBusy(true);
		setStatusMsg(null);
		try {
			await api.repos.flushBookmark(scr.repo_id, bm.id, {});
			setStatusMsg("Flushed changes");
		} catch (e) {
			setStatusMsg(e instanceof Error ? e.message : "Failed to flush");
		} finally {
			setBusy(false);
		}
	};

	const handleSync = async (resolutions?: MergeFileResolution[]) => {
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
		const scr = script();
		const bm = activeBookmark();
		if (!scr || !bm || isDefault()) return;
		if (!window.confirm(`Delete bookmark "${bm.name ?? bm.id}"?`)) return;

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
				<select
					class="bookmark-select"
					aria-label="Bookmark"
					value={s.activeBookmarkId() ?? ""}
					onChange={(e) => {
						const id = e.currentTarget.value;
						if (id) selectBookmark(id);
					}}
				>
					<For each={bookmarks()}>
						{(bm) => (
							<option value={bm.id}>
								{bm.name ?? bm.id.slice(0, 8)}
								{bm.id === script()?.default_bookmark_id ? " (default)" : ""}
								{bm.state !== "Active" ? ` [${bm.state}]` : ""}
								{bm.private ? " 🔒" : ""}
							</option>
						)}
					</For>
				</select>
				<Show when={activeBookmark()}>
					{(bm) => (
						<span class="bookmark-state-badge" data-state={bm().state}>
							{bm().state}
						</span>
					)}
				</Show>
			</div>

			<div class="bookmark-actions">
				<button
					type="button"
					class="button small"
					onClick={() => setForkOpen((v) => !v)}
					disabled={busy() || !activeBookmark()}
					title="Fork a new bookmark"
				>
					Fork
				</button>
				<Show when={isActive()}>
					<button
						type="button"
						class="button small"
						onClick={handleFlush}
						disabled={busy()}
						title="Save snapshot (Ctrl+S)"
					>
						Flush
					</button>
					<button
						type="button"
						class="button small"
						onClick={handlePin}
						disabled={busy()}
						title="Pin milestone tag"
					>
						Pin
					</button>
				</Show>
				<Show when={isActive() && activeBookmark()?.parent_id}>
					<button
						type="button"
						class="button small"
						onClick={() => handleSync()}
						disabled={busy()}
						title="Sync changes from parent bookmark"
					>
						Sync
					</button>
					<button
						type="button"
						class="button small primary"
						onClick={() => handleMerge()}
						disabled={busy()}
						title="Merge into parent bookmark"
					>
						Merge
					</button>
				</Show>
				<Show when={!isDefault() && activeBookmark()}>
					<button
						type="button"
						class="button small danger"
						onClick={handleDelete}
						disabled={busy()}
						title="Delete bookmark"
					>
						Delete
					</button>
				</Show>
			</div>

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
					/>
					<label class="fork-private-toggle">
						<input
							type="checkbox"
							checked={forkPrivate()}
							onChange={(e) => setForkPrivate(e.currentTarget.checked)}
						/>
						Private
					</label>
					<button
						type="button"
						class="button small primary"
						onClick={handleFork}
						disabled={busy() || !forkName().trim()}
					>
						Create
					</button>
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
