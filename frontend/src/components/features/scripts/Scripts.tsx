import { autoUpdate, flip, offset, shift } from "@floating-ui/dom";
import fuzzysort from "fuzzysort";
import type { Channel, FileCreate, Redex } from "sdk";
import { useFloating } from "solid-floating-ui";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { useApi } from "@/api";
import { Search } from "@/atoms/Search";
import { createPanes } from "@/components/panes/context";
import { useChannel } from "@/contexts/channel";
import { useNavigate } from "@/contexts/router";
import { ChatHeader } from "../chat/ChatHeader";
import {
	createScriptContext,
	ScriptContext,
	type ScriptPane,
	type ScriptPaneType,
} from "./context";
import { uploadFileToContent } from "./FileTree";
import {
	RunLogs,
	ScriptCode,
	ScriptFiles,
	ScriptInputs,
	ScriptPreview,
} from "./Panes";

// TODO: show current redex like a thread in channel nav

export const Scripts = (props: { channel: Channel }) => {
	const api = useApi();
	const nav = useNavigate();
	const s = createScriptContext(
		props.channel.id,
		props.channel.room_id ?? undefined,
	);

	createEffect(() => {
		api.redexes.list(props.channel.id);
	});

	const [search, setSearch] = createSignal("");

	const scriptDisplayName = (script: Redex) =>
		script.latest_deploy?.metadata.name || script.shortname;

	const filteredScripts = createMemo(() => {
		// read from the cache for reactivity
		const items = Array.from(api.redexes.cache.values()).filter(
			(item) => item.channel_id === props.channel.id,
		);

		const query = search();
		if (!query) return items;
		const results = fuzzysort.go(query, items, {
			key: (item) => scriptDisplayName(item),
			threshold: -10000,
		});
		return results.map((r) => r.obj);
	});

	const openScript = (script: Redex) => {
		nav(`/channel/${props.channel.id}/script/${script.id}`);
	};

	const panes = createPanes<ScriptPaneType>({
		types: {
			script_files: (props) => (
				<ScriptFiles pane={props.pane as Extract<ScriptPane, { type: "leaf" }>} />
			),
			script_code: (props) => (
				<ScriptCode
					pane={props.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={props.setHeaderExtra}
				/>
			),
			script_inputs: (props) => (
				<ScriptInputs
					pane={props.pane as Extract<ScriptPane, { type: "leaf" }>}
				/>
			),
			script_preview: (props) => (
				<ScriptPreview
					pane={props.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={props.setHeaderExtra}
				/>
			),
			run_logs: (props) => (
				<RunLogs pane={props.pane as Extract<ScriptPane, { type: "leaf" }>} />
			),
		},
	});

	const collectCodePanes = (
		node: ScriptPane | undefined,
		out: Extract<ScriptPane, { type: "leaf" }>[] = [],
	) => {
		if (!node) return out;
		if (node.type === "leaf") {
			if (node.data.type === "script_code") out.push(node);
			return out;
		}
		for (const child of node.children) collectCodePanes(child, out);
		return out;
	};

	s.setOpenFileHandler((fileId, bookmarkId) => {
		const scriptId = s.activeScriptId();
		if (!scriptId) return;
		const existingCodePane = panes.find(
			(p) => p.type === "leaf" && p.data.type === "script_code",
		);
		if (existingCodePane) {
			panes.update(existingCodePane.id, {
				type: "leaf",
				data: {
					type: "script_code",
					script_id: scriptId,
					bookmark_id: bookmarkId,
					file_id: fileId,
				},
			} as Parameters<typeof panes.update>[1]);
		}
	});

	// Rebind/clear script_code pane(s) whenever the active bookmark changes
	let lastBoundBookmarkId: string | undefined;
	createEffect(() => {
		const nextBmId = s.activeBookmarkId();
		if (nextBmId === lastBoundBookmarkId) return;
		lastBoundBookmarkId = nextBmId;
		if (!nextBmId) return;

		for (const pane of collectCodePanes(panes.root())) {
			if (pane.data.type !== "script_code") continue;
			if (pane.data.bookmark_id !== nextBmId) {
				panes.update(pane.id, {
					type: "leaf",
					data: {
						type: "script_code",
						script_id: pane.data.script_id,
						bookmark_id: nextBmId,
						file_id: undefined,
					},
				} as Parameters<typeof panes.update>[1]);
			}
		}
	});

	// Auto-open script when script_id is set in channel state
	const [ch, updateCh] = useChannel();
	createEffect(() => {
		const scriptId = ch.script_id;
		if (!scriptId) return;

		const script = api.redexes.cache.get(scriptId);
		if (!script) return;

		s.setActiveScriptId(script.id);
		s.setActiveBookmarkId(script.default_bookmark_id);
		s.setActiveFileId(undefined);

		panes.closeAll();
		panes.create({
			id: 0,
			type: "split_horizontal",
		});
		panes.create({
			id: 1,
			parentId: 0,
			type: "leaf",
			data: {
				type: "script_files",
				script_id: script.id,
			},
		});
		panes.create({
			id: 2,
			parentId: 0,
			type: "leaf",
			data: {
				type: "script_code",
				script_id: script.id,
			},
		});
		panes.create({
			id: 3,
			parentId: 0,
			type: "leaf",
			data: {
				type: "script_inputs",
				script_id: script.id,
			},
		});
		panes.resize(1, 240);
		panes.resize(3, 340);
		updateCh("script_id", undefined);
	});

	const [createOpen, setCreateOpen] = createSignal(false);
	const [uploading, setUploading] = createSignal(false);
	const [referenceEl, setReferenceEl] = createSignal<HTMLElement>();
	const [floatingEl, setFloatingEl] = createSignal<HTMLElement>();
	const position = useFloating(referenceEl, floatingEl, {
		whileElementsMounted: autoUpdate,
		middleware: [offset(5), flip(), shift()],
		placement: "bottom-end",
	});

	let scriptUploadRef!: HTMLInputElement;

	const onCreateNewJs = async () => {
		setCreateOpen(false);
		const redex = await api.redexes.create(props.channel.id, {
			format: "Javascript",
			files: [],
		});
		updateCh("script_id", redex.id);
	};

	const onCreateUpload = async () => {
		setCreateOpen(false);
		scriptUploadRef.click();
	};

	const onUpload = async () => {
		const selected = scriptUploadRef.files;
		if (!selected || selected.length === 0) return;

		setUploading(true);
		try {
			const fileList = Array.from(selected);
			const files: FileCreate[] = [];
			for (const file of fileList) {
				const content = await uploadFileToContent(api.client, file);
				files.push({
					name: file.name,
					parent_id: null,
					content,
				});
			}

			const hasWasm = fileList.some((f) => f.name.endsWith(".wasm"));
			const redex = await api.redexes.create(props.channel.id, {
				format: hasWasm ? "Webassembly" : "Javascript",
				files,
			});
			updateCh("script_id", redex.id);
		} catch (err) {
			console.error("Failed to create redex from uploaded files:", err);
		} finally {
			setUploading(false);
			scriptUploadRef.value = "";
		}
	};

	createEffect(() => {
		if (panes.root() === undefined) {
			s.setActiveScriptId(undefined);
			nav(`/channel/${props.channel.id}`);
		}
	});

	return (
		<ScriptContext.Provider value={s}>
			<ChatHeader channel={props.channel} />
			<div class="scripts" style="grid-area:main">
				<panes.Render
					placeholder={
						<div class="script-list">
							<header class="scripts-header">
								<Search
									placeholder="Search scripts..."
									value={search}
									onInput={setSearch}
								/>
								<div class="script-create-container">
									<button
										type="button"
										class="button primary"
										ref={setReferenceEl}
										onClick={() => setCreateOpen(!createOpen())}
										classList={{ open: createOpen() }}
										disabled={uploading()}
									>
										{uploading() ? "uploading..." : "create"}
									</button>
									<input
										type="file"
										multiple
										style="display:none"
										ref={scriptUploadRef}
										onInput={onUpload}
										accept=".js,.mjs,.ts,.json,.wasm,text/javascript,application/wasm"
									/>
									<Portal>
										<Show when={createOpen()}>
											<div
												ref={setFloatingEl}
												class="script-create-menu"
												style={{
													position: position.strategy,
													top: `${position.y ?? 0}px`,
													left: `${position.x ?? 0}px`,
													"z-index": 1000,
												}}
											>
												<menu class="inner">
													<button
														type="button"
														class="button"
														onClick={onCreateNewJs}
													>
														New JS Script
													</button>
													<button
														type="button"
														class="button"
														onClick={onCreateUpload}
													>
														Upload Files
													</button>
												</menu>
											</div>
										</Show>
									</Portal>
								</div>
							</header>
							<ul>
								<For each={filteredScripts()}>
									{(script) => (
										<li>
											<button type="button" onClick={() => openScript(script)}>
												<div class="script-list-item-header">
													<span class="name">
														{scriptDisplayName(script)}
													</span>
													<span
														class="deploy-status-badge"
														data-status={
															script.latest_deploy?.status.type ?? "None"
														}
													>
														{script.latest_deploy?.status.type ?? "Draft"}
													</span>
												</div>
												<Show when={script.latest_deploy?.metadata.description}>
													{(d) => <span class="description">{d()}</span>}
												</Show>
											</button>
										</li>
									)}
								</For>
							</ul>
						</div>
					}
				/>
			</div>
		</ScriptContext.Provider>
	);
};
