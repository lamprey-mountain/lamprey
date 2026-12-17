import {
	autoUpdate,
	flip,
	offset,
	shift,
	type VirtualElement,
} from "@floating-ui/dom";
import {
	type ChangeFile,
	createUpload,
	type FileContentCreate,
	type Media,
	type RepoFile,
} from "sdk";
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
import icFolder from "@/assets/folder-1.png";
import { Icon } from "@/atoms/Icon";
import { createTooltip } from "@/atoms/Tooltip";
import { useModals2 } from "@/contexts/modal";
import { Item, Menu, Separator } from "@/menus/Parts";
import {
	icAdd,
	icChevron,
	icFileGeneric,
	icFileText,
	icMore,
} from "@/utils/icons";
import { useScript } from "./context";

const TEXT_EXTENSIONS = new Set([
	".js",
	".mjs",
	".cjs",
	".ts",
	".tsx",
	".jsx",
	".json",
	".txt",
	".md",
	".css",
	".html",
	".svg",
	".xml",
	".yaml",
	".yml",
	".toml",
]);

export function isTextFile(file: File): boolean {
	if (file.type.startsWith("text/")) return true;
	if (
		file.type === "application/javascript" ||
		file.type === "application/json" ||
		file.type === "application/xml"
	) {
		return true;
	}
	const dot = file.name.lastIndexOf(".");
	if (dot >= 0) {
		return TEXT_EXTENSIONS.has(file.name.slice(dot).toLowerCase());
	}
	return false;
}

export function uploadFileToContent(
	client: ReturnType<typeof useApi>["client"],
	file: File,
): Promise<FileContentCreate> {
	if (isTextFile(file)) {
		return file.text().then((content) => ({ type: "Text", content }));
	}
	return new Promise((resolve, reject) => {
		createUpload({
			client,
			file,
			onProgress() {},
			onPause() {},
			onResume() {},
			onFail(error: Error) {
				reject(error);
			},
			onComplete(media: Media) {
				resolve({ type: "Media", media_id: media.id });
			},
		});
	});
}

type DisplayFile = Pick<RepoFile, "id" | "name" | "parent_id"> & {
	content: RepoFile["content"] | ChangeFile["content"];
};

type TreeNode = {
	file: DisplayFile;
	children: TreeNode[];
};

export const FileTree = () => {
	const api = useApi();
	const s = useScript();
	const modals = useModals2();

	const script = () => s.activeScript();
	const bookmark = () => s.activeBookmark();
	const bookmarkId = () => s.activeBookmarkId();
	const isHistory = () => s.isViewingHistory();
	const isReadOnly = () =>
		isHistory() || !s.canEdit() || bookmark()?.state !== "Active";

	const liveFiles = createMemo<RepoFile[]>(() => {
		const bmId = bookmarkId();
		if (!bmId) return [];
		return api.repos.files.get(bmId) ?? [];
	});

	const files = createMemo<DisplayFile[]>(() => {
		if (isHistory()) {
			return s.historyChange()?.files ?? [];
		}
		return liveFiles();
	});

	const entrypointId = () =>
		isHistory() ? s.historyChange()?.entrypoint_id : bookmark()?.entrypoint_id;

	const tree = createMemo<TreeNode[]>(() => {
		const list = files();
		const byParent = new Map<string | null, DisplayFile[]>();
		const idSet = new Set(list.map((f) => f.id));

		for (const file of list) {
			const pid =
				file.parent_id && idSet.has(file.parent_id) ? file.parent_id : null;
			const bucket = byParent.get(pid) ?? [];
			bucket.push(file);
			byParent.set(pid, bucket);
		}

		const sortFiles = (arr: DisplayFile[]) =>
			arr.sort((a, b) => {
				const aDir = a.content.type === "Directory" ? 0 : 1;
				const bDir = b.content.type === "Directory" ? 0 : 1;
				if (aDir !== bDir) return aDir - bDir;
				return a.name.localeCompare(b.name);
			});

		const build = (parentId: string | null): TreeNode[] => {
			const children = sortFiles([...(byParent.get(parentId) ?? [])]);
			return children.map((file) => ({
				file,
				children: build(file.id),
			}));
		};

		return build(null);
	});

	const [collapsed, setCollapsed] = createSignal<Set<string>>(new Set());
	const [creating, setCreating] = createSignal<{
		kind: "file" | "folder";
		parentId: string | null;
	} | null>(null);
	const [newName, setNewName] = createSignal("");
	const [renamingId, setRenamingId] = createSignal<string | null>(null);
	const [renameValue, setRenameValue] = createSignal("");
	const [error, setError] = createSignal<string | null>(null);
	const [uploading, setUploading] = createSignal(false);

	type FileTreeMenu =
		| {
				kind: "row";
				file: RepoFile;
				anchor: HTMLElement | VirtualElement;
				anchorEl?: HTMLElement;
		  }
		| {
				kind: "create";
				anchor: HTMLElement | VirtualElement;
				anchorEl?: HTMLElement;
		  };

	const virtualPoint = (x: number, y: number): VirtualElement => ({
		getBoundingClientRect: () =>
			DOMRect.fromRect({ x, y, width: 0, height: 0 }),
	});

	const [activeMenu, setActiveMenu] = createSignal<FileTreeMenu | null>(null);
	const [menuEl, setMenuEl] = createSignal<HTMLElement>();

	const floating = useFloating(() => activeMenu()?.anchor, menuEl, {
		whileElementsMounted: autoUpdate,
		placement: "bottom-start",
		middleware: [offset(2), flip({ padding: 8 }), shift({ padding: 8 })],
	});

	onMount(() => {
		const onDocMouseDown = (e: MouseEvent) => {
			const current = activeMenu();
			if (!current) return;
			const target = e.target as Node;
			if (menuEl()?.contains(target) || current.anchorEl?.contains(target))
				return;
			setActiveMenu(null);
		};
		const onKeyDown = (e: KeyboardEvent) => {
			if (e.key === "Escape" && activeMenu()) {
				setActiveMenu(null);
			}
		};
		window.addEventListener("mousedown", onDocMouseDown);
		window.addEventListener("keydown", onKeyDown);
		onCleanup(() => {
			window.removeEventListener("mousedown", onDocMouseDown);
			window.removeEventListener("keydown", onKeyDown);
		});
	});

	let uploadInputRef!: HTMLInputElement;

	const toggleCollapse = (id: string) => {
		setCollapsed((prev) => {
			const next = new Set(prev);
			if (next.has(id)) next.delete(id);
			else next.add(id);
			return next;
		});
	};

	const startCreate = (kind: "file" | "folder", parentId: string | null) => {
		setActiveMenu(null);
		setError(null);
		setNewName("");
		if (parentId !== null && collapsed().has(parentId)) {
			setCollapsed((prev) => {
				const next = new Set(prev);
				next.delete(parentId);
				return next;
			});
		}
		setCreating({ kind, parentId });
	};

	let disposed = false;
	onCleanup(() => {
		disposed = true;
	});
	const stillLive = (scriptId: string, bmId: string) =>
		!disposed &&
		!isHistory() &&
		s.activeScriptId() === scriptId &&
		bookmarkId() === bmId;

	const commitCreate = async () => {
		const state = creating();
		const scr = script();
		const bmId = bookmarkId();
		if (!state || !scr || !bmId) return;

		const name = newName().trim();
		if (!name) {
			setCreating(null);
			return;
		}

		setError(null);
		try {
			const created = await api.repos.createFile(scr.repo_id, bmId, {
				name,
				parent_id: state.parentId,
				content:
					state.kind === "folder" ? { type: "Directory" } : { type: "Empty" },
			});
			if (creating() !== state) return;
			setCreating(null);
			setNewName("");
			if (!stillLive(scr.id, bmId)) return;
			if (created.content.type !== "Directory") {
				s.openFile(created.id, bmId);
			}
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to create file");
		}
	};

	const startRename = (file: RepoFile) => {
		setActiveMenu(null);
		setError(null);
		setRenamingId(file.id);
		setRenameValue(file.name);
	};

	const commitRename = async (file: RepoFile) => {
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;

		const name = renameValue().trim();
		setRenamingId(null);
		if (!name || name === file.name) return;

		setError(null);
		try {
			await api.repos.updateFile(scr.repo_id, bmId, file.id, { name });
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to rename file");
		}
	};

	const handleMove = async (file: RepoFile) => {
		setActiveMenu(null);
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;

		const options = files()
			.filter((f) => f.id !== file.id)
			.map((f) => `${f.name} (${f.id.slice(0, 8)})`)
			.join("\n");
		const target = await modals.prompt(
			`Enter target parent name (leave empty for root):\n${options}`,
		);
		if (target === null) return;

		const trimmed = target.trim();
		let parentId: string | null = null;
		if (trimmed) {
			const found = files().find(
				(f) => f.id !== file.id && (f.name === trimmed || f.id === trimmed),
			);
			if (!found) {
				setError(`Parent "${trimmed}" not found`);
				return;
			}
			parentId = found.id;
		}

		setError(null);
		try {
			await api.repos.updateFile(scr.repo_id, bmId, file.id, {
				parent_id: parentId,
			});
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to move file");
		}
	};

	const handleDelete = async (file: RepoFile) => {
		setActiveMenu(null);
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;
		if (!(await modals.confirm(`Delete "${file.name}"?`))) return;

		setError(null);
		try {
			await api.repos.deleteFile(scr.repo_id, bmId, file.id);
			if (s.activeFileId() === file.id) {
				s.setActiveFileId(undefined);
			}
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to delete file");
		}
	};

	const handleSetEntrypoint = async (file: RepoFile) => {
		setActiveMenu(null);
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;

		setError(null);
		try {
			await api.repos.updateBookmark(scr.repo_id, bmId, {
				entrypoint_id: file.id,
			});
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to set entrypoint");
		}
	};

	const handleUploadFiles = async () => {
		const scr = script();
		const bmId = bookmarkId();
		const selected = uploadInputRef.files;
		if (!scr || !bmId || !selected || selected.length === 0) return;

		setUploading(true);
		setError(null);
		try {
			for (const file of Array.from(selected)) {
				const content = await uploadFileToContent(api.client, file);
				const created = await api.repos.createFile(scr.repo_id, bmId, {
					name: file.name,
					parent_id: null,
					content,
				});
				if (stillLive(scr.id, bmId) && created.content.type !== "Directory") {
					s.openFile(created.id, bmId);
				}
			}
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to upload files");
		} finally {
			setUploading(false);
			uploadInputRef.value = "";
		}
	};

	const fileIcon = (file: DisplayFile) => {
		if (file.content.type === "Directory") return icFolder;
		if (file.content.type === "Media") return icFileGeneric;
		return icFileText;
	};

	const renderCreateRow = (depth: number) => {
		let finished = false;
		const submit = async () => {
			if (finished) return;
			finished = true;
			try {
				await commitCreate();
			} finally {
				finished = false;
			}
		};
		return (
			<div
				class="file-tree-row"
				style={{ "padding-left": `${6 + depth * 12}px` }}
			>
				<span class="tree-caret spacer" />
				<div class="file-tree-label renaming">
					<Icon
						class="file-kind-icon"
						src={creating()?.kind === "folder" ? icFolder : icFileText}
						alt=""
						color="currentColor"
					/>
					<input
						type="text"
						class="file-rename-input"
						value={newName()}
						ref={(el) => {
							requestAnimationFrame(() => {
								if (!el.isConnected) return;
								el.focus();
							});
						}}
						onInput={(e) => setNewName(e.currentTarget.value)}
						onBlur={() => void submit()}
						onKeyDown={(e) => {
							if (e.key === "Enter") {
								e.preventDefault();
								void submit();
							}
							if (e.key === "Escape") {
								e.preventDefault();
								finished = true;
								setCreating(null);
							}
						}}
					/>
				</div>
			</div>
		);
	};

	const renderNodes = (nodes: TreeNode[], depth: number) => (
		<For each={nodes}>
			{(node) => {
				const file = () => node.file;
				const isDir = () => file().content.type === "Directory";
				const hasChildren = () => node.children.length > 0;
				const isCollapsed = () => collapsed().has(file().id);
				const isEntrypoint = () => entrypointId() === file().id;
				const isActive = () => s.activeFileId() === file().id;
				const isMenuOpen = () => {
					const m = activeMenu();
					return m?.kind === "row" && m.file.id === file().id;
				};

				return (
					<div class="file-tree-branch">
						<div
							class="file-tree-row"
							classList={{
								active: isActive(),
								directory: isDir(),
								entrypoint: isEntrypoint(),
								"menu-open": isMenuOpen(),
							}}
							style={{ "padding-left": `${6 + depth * 12}px` }}
							onContextMenu={(e) => {
								if (isReadOnly() || renamingId() === file().id) return;
								const live = liveFiles().find((f) => f.id === file().id);
								if (!live) return;
								e.preventDefault();
								e.stopPropagation();
								setActiveMenu({
									kind: "row",
									file: live,
									anchor: virtualPoint(e.clientX, e.clientY),
								});
							}}
						>
							<Show
								when={isDir() || hasChildren()}
								fallback={<span class="tree-caret spacer" />}
							>
								<button
									type="button"
									class="tree-caret"
									classList={{ collapsed: isCollapsed() }}
									onClick={(e) => {
										e.stopPropagation();
										toggleCollapse(file().id);
									}}
									aria-label={isCollapsed() ? "Expand" : "Collapse"}
								>
									<Icon src={icChevron} alt="" color="currentColor" />
								</button>
							</Show>

							<Show
								when={renamingId() === file().id}
								fallback={
									<button
										type="button"
										class="file-tree-label"
										onClick={() => {
											if (isDir()) {
												toggleCollapse(file().id);
											} else {
												s.openFile(
													file().id,
													isHistory() ? undefined : bookmarkId(),
												);
											}
										}}
									>
										<Icon
											class="file-kind-icon"
											src={fileIcon(file())}
											alt=""
											color="currentColor"
										/>
										<span class="file-name">{file().name}</span>
										<Show when={isEntrypoint()}>
											<span class="entrypoint-badge" title="Entrypoint">
												entry
											</span>
										</Show>
									</button>
								}
							>
								{(() => {
									let finished = false;
									return (
										<div class="file-tree-label renaming">
											<Icon
												class="file-kind-icon"
												src={fileIcon(file())}
												alt=""
												color="currentColor"
											/>
											<input
												type="text"
												class="file-rename-input"
												value={renameValue()}
												ref={(el) => {
													const name = file().name;
													const dir = isDir();
													requestAnimationFrame(() => {
														if (!el.isConnected) return;
														el.focus();
														const lastDot = dir ? -1 : name.lastIndexOf(".");
														const end = lastDot > 0 ? lastDot : name.length;
														el.setSelectionRange(0, end);
													});
												}}
												onInput={(e) => setRenameValue(e.currentTarget.value)}
												onBlur={() => {
													if (finished) return;
													finished = true;
													const live = liveFiles().find(
														(f) => f.id === file().id,
													);
													if (live) void commitRename(live);
												}}
												onKeyDown={(e) => {
													if (e.key === "Enter") {
														e.preventDefault();
														if (finished) return;
														finished = true;
														const live = liveFiles().find(
															(f) => f.id === file().id,
														);
														if (live) void commitRename(live);
													}
													if (e.key === "Escape") {
														e.preventDefault();
														finished = true;
														setRenamingId(null);
													}
												}}
											/>
										</div>
									);
								})()}
							</Show>

							<Show when={!isReadOnly() && renamingId() !== file().id}>
								<button
									type="button"
									class="file-row-menu-btn"
									title="File actions"
									aria-label={`Actions for ${file().name}`}
									aria-haspopup="menu"
									aria-expanded={isMenuOpen()}
									onClick={(e) => {
										e.stopPropagation();
										const current = activeMenu();
										if (
											current?.kind === "row" &&
											current.file.id === file().id &&
											current.anchorEl === e.currentTarget
										) {
											setActiveMenu(null);
										} else {
											const live = liveFiles().find((f) => f.id === file().id);
											if (!live) return;
											setActiveMenu({
												kind: "row",
												file: live,
												anchor: e.currentTarget,
												anchorEl: e.currentTarget,
											});
										}
									}}
								>
									<Icon src={icMore} alt="" color="currentColor" />
								</button>
							</Show>
						</div>

						<Show
							when={
								!isCollapsed() &&
								(hasChildren() || creating()?.parentId === file().id)
							}
						>
							<div class="file-tree-children">
								<Show when={creating()?.parentId === file().id}>
									{renderCreateRow(depth + 1)}
								</Show>
								{renderNodes(node.children, depth + 1)}
							</div>
						</Show>
					</div>
				);
			}}
		</For>
	);

	const triggerUpload = () => {
		setActiveMenu(null);
		uploadInputRef?.click();
	};

	const newBtnTip = createTooltip({
		tip: () => {
			if (isHistory()) {
				return "Cannot create or upload files while viewing history";
			}
			if (!s.canEdit()) {
				return "Missing Edit redexes permission";
			}
			if (bookmark()?.state !== "Active") {
				return "Bookmark is read-only";
			}
			return "New file, folder, or upload";
		},
	});

	return (
		<div class="script-file-tree">
			<div class="file-tree-toolbar">
				<span class="file-toolbar-btn-wrap" ref={newBtnTip.content}>
					<button
						type="button"
						class="button file-toolbar-btn"
						aria-haspopup="menu"
						aria-expanded={
							!isReadOnly() &&
							activeMenu()?.kind === "create" &&
							Boolean(activeMenu()?.anchorEl)
						}
						disabled={uploading() || isReadOnly()}
						onClick={(e) => {
							if (isReadOnly()) return;
							const current = activeMenu();
							if (
								current?.kind === "create" &&
								current.anchorEl === e.currentTarget
							) {
								setActiveMenu(null);
							} else {
								setActiveMenu({
									kind: "create",
									anchor: e.currentTarget,
									anchorEl: e.currentTarget,
								});
							}
						}}
					>
						<Icon src={icAdd} alt="" color="currentColor" />
						<span>{uploading() ? "Uploading…" : "New"}</span>
						<Icon
							class="file-toolbar-chevron"
							src={icChevron}
							alt=""
							color="currentColor"
						/>
					</button>
				</span>
				<input
					type="file"
					multiple
					style="display:none"
					ref={uploadInputRef}
					onInput={handleUploadFiles}
				/>
			</div>

			<Show when={error()}>
				{(msg) => <div class="file-tree-error">{msg()}</div>}
			</Show>

			<div
				class="file-tree-list"
				onContextMenu={(e) => {
					if (isReadOnly()) return;
					if (
						(e.target as HTMLElement | null)?.closest(
							".file-tree-row, input, button",
						)
					) {
						return;
					}
					e.preventDefault();
					e.stopPropagation();
					setActiveMenu({
						kind: "create",
						anchor: virtualPoint(e.clientX, e.clientY),
					});
				}}
			>
				<Show
					when={tree().length > 0 || creating()?.parentId === null}
					fallback={
						<div class="file-tree-empty dim">
							{isHistory() && s.historyLoading()
								? "Loading revision…"
								: isHistory()
									? "No files in this revision"
									: "No files yet"}
						</div>
					}
				>
					<Show when={creating()?.parentId === null}>{renderCreateRow(0)}</Show>
					{renderNodes(tree(), 0)}
				</Show>
			</div>

			<Portal mount={document.getElementById("overlay") ?? document.body}>
				<Show when={activeMenu()}>
					{(menu) => {
						const rowFile = () => {
							const m = menu();
							return m.kind === "row" ? m.file : null;
						};
						return (
							<div class="contextmenu">
								<div
									ref={setMenuEl}
									class="inner"
									style={{
										position: floating.strategy,
										top: "0px",
										left: "0px",
										translate: `${floating.x ?? 0}px ${floating.y ?? 0}px`,
									}}
								>
									<Show
										when={rowFile()}
										fallback={
											<Menu>
												<Item onClick={() => startCreate("file", null)}>
													create file
												</Item>
												<Item onClick={() => startCreate("folder", null)}>
													create folder
												</Item>
												<Item onClick={triggerUpload} disabled={uploading()}>
													upload file
												</Item>
											</Menu>
										}
									>
										{(f) => {
											const isDir = () => f().content.type === "Directory";
											const isEntrypoint = () =>
												bookmark()?.entrypoint_id === f().id;
											return (
												<Menu>
													<Show when={!isDir() && !isEntrypoint()}>
														<Item onClick={() => handleSetEntrypoint(f())}>
															set as entrypoint
														</Item>
													</Show>
													<Item onClick={() => startCreate("file", f().id)}>
														new child file
													</Item>
													<Show when={isDir()}>
														<Item onClick={() => startCreate("folder", f().id)}>
															new child folder
														</Item>
													</Show>
													<Separator />
													<Item onClick={() => startRename(f())}>rename</Item>
													<Item onClick={() => handleMove(f())}>move…</Item>
													<Separator />
													<Item
														color="danger"
														onClick={() => handleDelete(f())}
													>
														delete
													</Item>
												</Menu>
											);
										}}
									</Show>
								</div>
							</div>
						);
					}}
				</Show>
			</Portal>
		</div>
	);
};
