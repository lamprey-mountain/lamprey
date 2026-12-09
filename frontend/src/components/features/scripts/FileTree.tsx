import {
	createUpload,
	type FileContentCreate,
	type Media,
	type RepoFile,
} from "sdk";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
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

type TreeNode = {
	file: RepoFile;
	children: TreeNode[];
};

export const FileTree = () => {
	const api = useApi();
	const s = useScript();

	const script = () => s.activeScript();
	const bookmark = () => s.activeBookmark();
	const bookmarkId = () => s.activeBookmarkId();
	const isReadOnly = () => bookmark()?.state !== "Active";

	const files = createMemo<RepoFile[]>(() => {
		const bmId = bookmarkId();
		if (!bmId) return [];
		return api.repos.files.get(bmId) ?? [];
	});

	const tree = createMemo<TreeNode[]>(() => {
		const list = files();
		const byParent = new Map<string | null, RepoFile[]>();
		const idSet = new Set(list.map((f) => f.id));

		for (const file of list) {
			const pid =
				file.parent_id && idSet.has(file.parent_id) ? file.parent_id : null;
			const bucket = byParent.get(pid) ?? [];
			bucket.push(file);
			byParent.set(pid, bucket);
		}

		const sortFiles = (arr: RepoFile[]) =>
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
		setError(null);
		setNewName("");
		setCreating({ kind, parentId });
	};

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
			setCreating(null);
			setNewName("");
			if (created.content.type !== "Directory") {
				s.openFile(created.id, bmId);
			}
		} catch (e) {
			setError(e instanceof Error ? e.message : "Failed to create file");
		}
	};

	const startRename = (file: RepoFile) => {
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
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;

		const options = files()
			.filter((f) => f.id !== file.id)
			.map((f) => `${f.name} (${f.id.slice(0, 8)})`)
			.join("\n");
		const target = window.prompt(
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
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId) return;
		if (!window.confirm(`Delete "${file.name}"?`)) return;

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
				if (created.content.type !== "Directory") {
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

	const renderNodes = (nodes: TreeNode[], depth: number) => (
		<For each={nodes}>
			{(node) => {
				const file = () => node.file;
				const isDir = () => file().content.type === "Directory";
				const hasChildren = () => node.children.length > 0;
				const isCollapsed = () => collapsed().has(file().id);
				const isEntrypoint = () => bookmark()?.entrypoint_id === file().id;
				const isActive = () => s.activeFileId() === file().id;

				return (
					<div class="file-tree-branch">
						<div
							class="file-tree-row"
							classList={{
								active: isActive(),
								directory: isDir(),
								entrypoint: isEntrypoint(),
							}}
							style={{ "padding-left": `${8 + depth * 14}px` }}
						>
							<Show
								when={isDir() || hasChildren()}
								fallback={<span class="tree-caret spacer" />}
							>
								<button
									type="button"
									class="tree-caret"
									onClick={(e) => {
										e.stopPropagation();
										toggleCollapse(file().id);
									}}
									aria-label={isCollapsed() ? "Expand" : "Collapse"}
								>
									{isCollapsed() ? "▸" : "▾"}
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
												s.openFile(file().id, bookmarkId());
											}
										}}
									>
										<span class="file-kind-tag">
											{file().content.type === "Directory"
												? "📁"
												: file().content.type === "Media"
													? "📦"
													: "📄"}
										</span>
										<span class="file-name">{file().name}</span>
										<Show when={isEntrypoint()}>
											<span class="entrypoint-badge" title="Entrypoint">
												entry
											</span>
										</Show>
									</button>
								}
							>
								<input
									type="text"
									class="file-rename-input"
									value={renameValue()}
									onInput={(e) => setRenameValue(e.currentTarget.value)}
									onBlur={() => commitRename(file())}
									onKeyDown={(e) => {
										if (e.key === "Enter") commitRename(file());
										if (e.key === "Escape") setRenamingId(null);
									}}
									autofocus
								/>
							</Show>

							<Show when={!isReadOnly() && renamingId() !== file().id}>
								<div class="file-row-actions">
									<Show when={!isDir() && !isEntrypoint()}>
										<button
											type="button"
											class="file-action-btn"
											title="Set as entrypoint"
											onClick={() => handleSetEntrypoint(file())}
										>
											★
										</button>
									</Show>
									<button
										type="button"
										class="file-action-btn"
										title="New child file"
										onClick={() => startCreate("file", file().id)}
									>
										+
									</button>
									<button
										type="button"
										class="file-action-btn"
										title="Rename"
										onClick={() => startRename(file())}
									>
										✎
									</button>
									<button
										type="button"
										class="file-action-btn"
										title="Move"
										onClick={() => handleMove(file())}
									>
										⇄
									</button>
									<button
										type="button"
										class="file-action-btn danger"
										title="Delete"
										onClick={() => handleDelete(file())}
									>
										×
									</button>
								</div>
							</Show>
						</div>

						<Show when={!isCollapsed() && hasChildren()}>
							<div class="file-tree-children">
								{renderNodes(node.children, depth + 1)}
							</div>
						</Show>
					</div>
				);
			}}
		</For>
	);

	return (
		<div class="script-file-tree">
			<div class="file-tree-toolbar">
				<span class="toolbar-title">Files</span>
				<Show when={!isReadOnly()}>
					<div class="toolbar-actions">
						<button
							type="button"
							class="button small"
							onClick={() => startCreate("file", null)}
							title="New file"
						>
							+ File
						</button>
						<button
							type="button"
							class="button small"
							onClick={() => startCreate("folder", null)}
							title="New folder"
						>
							+ Folder
						</button>
						<button
							type="button"
							class="button small"
							onClick={() => uploadInputRef.click()}
							disabled={uploading()}
							title="Upload files"
						>
							{uploading() ? "..." : "Upload"}
						</button>
						<input
							type="file"
							multiple
							style="display:none"
							ref={uploadInputRef}
							onInput={handleUploadFiles}
						/>
					</div>
				</Show>
			</div>

			<Show when={creating()}>
				{(state) => (
					<div class="file-create-row">
						<input
							type="text"
							placeholder={
								state().kind === "folder" ? "Folder name..." : "File name..."
							}
							value={newName()}
							onInput={(e) => setNewName(e.currentTarget.value)}
							onKeyDown={(e) => {
								if (e.key === "Enter") commitCreate();
								if (e.key === "Escape") setCreating(null);
							}}
							autofocus
						/>
						<button
							type="button"
							class="button small primary"
							onClick={commitCreate}
						>
							Add
						</button>
						<button
							type="button"
							class="button small"
							onClick={() => setCreating(null)}
						>
							Cancel
						</button>
					</div>
				)}
			</Show>

			<Show when={error()}>
				{(msg) => <div class="file-tree-error">{msg()}</div>}
			</Show>

			<div class="file-tree-list">
				<Show
					when={tree().length > 0}
					fallback={<div class="file-tree-empty dim">No files yet</div>}
				>
					{renderNodes(tree(), 0)}
				</Show>
			</div>
		</div>
	);
};
