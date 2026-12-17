import { useParams } from "@solidjs/router";
import type { Channel } from "sdk";
import {
	batch,
	createEffect,
	createResource,
	createSignal,
	on,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { useApi } from "@/api";
import icAdd from "@/assets/add.png";
import icFolder from "@/assets/folder-1.png";
import { Icon } from "@/atoms/Icon";
import { createPanes } from "@/components/panes/context";
import { findParentSplit } from "@/components/panes/tree";
import { useChannel } from "@/contexts/channel";
import { useNavigate } from "@/contexts/router";
import {
	icActivityLog,
	icEye,
	icFileText,
	icFormatCode,
	icPlay,
	icRestore1,
} from "@/utils/icons";
import {
	createScriptContext,
	ScriptContext,
	type ScriptPane,
	type ScriptPaneType,
} from "./context";
import {
	DeployInputsPane,
	EvalsPane,
	HistoryPane,
	LogsPane,
	ScriptCode,
	ScriptFiles,
	ScriptPreview,
} from "./Panes";
import { RedexList } from "./RedexList";
import { type ScriptLayoutPreset, ScriptsHeader } from "./ScriptsHeader";

export const Scripts = (props: { channel: Channel }) => {
	const api = useApi();
	const nav = useNavigate();
	const params = useParams();
	const s = createScriptContext(
		props.channel.id,
		props.channel.room_id ?? undefined,
	);

	const [activePreset, setActivePreset] =
		createSignal<ScriptLayoutPreset | null>(null);
	const [fullscreen, setFullscreen] = createSignal(false);

	const [list, { refetch }] = createResource(
		() => props.channel.id,
		async (id) => {
			await api.redexes.list(id);
			return true;
		},
	);

	const panes = createPanes<ScriptPaneType>({
		meta: {
			script_files: { label: "Files", icon: icFolder },
			script_code: { label: "Code", icon: icFormatCode },
			script_inputs: { label: "Deploy & Inputs", icon: icPlay },
			script_evals: { label: "Evals", icon: icActivityLog },
			run_logs: { label: "Logs", icon: icFileText },
			script_preview: { label: "Preview", icon: icEye },
			script_history: { label: "History", icon: icRestore1 },
		},
		types: {
			script_files: (p) => (
				<ScriptFiles pane={p.pane as Extract<ScriptPane, { type: "leaf" }>} />
			),
			script_code: (p) => (
				<ScriptCode
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={p.setHeaderExtra}
				/>
			),
			script_inputs: (p) => (
				<DeployInputsPane
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
				/>
			),
			script_evals: (p) => (
				<EvalsPane
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={p.setHeaderExtra}
				/>
			),
			run_logs: (p) => (
				<LogsPane
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={p.setHeaderExtra}
				/>
			),
			script_preview: (p) => (
				<ScriptPreview
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={p.setHeaderExtra}
				/>
			),
			script_history: (p) => (
				<HistoryPane
					pane={p.pane as Extract<ScriptPane, { type: "leaf" }>}
					setHeaderExtra={p.setHeaderExtra}
				/>
			),
		},
	});

	const applyPreset = (preset: ScriptLayoutPreset, scriptId?: string) => {
		const sid = scriptId ?? s.activeScriptId();
		if (!sid) return;
		const script = api.redexes.cache.get(sid);
		const hasHttp = Boolean(script?.handlers.some((h) => h.type === "Http"));

		batch(() => {
			panes.closeAll();
			if (preset === "edit") {
				panes.create({ id: 0, type: "split_horizontal" });
				panes.create({
					id: 1,
					parentId: 0,
					type: "leaf",
					data: { type: "script_files", script_id: sid },
				});
				panes.create({
					id: 2,
					parentId: 0,
					type: "leaf",
					data: { type: "script_code", script_id: sid },
				});
				panes.create({
					id: 3,
					parentId: 0,
					type: "leaf",
					data: { type: "script_inputs", script_id: sid },
				});
				panes.resize(1, 220);
				panes.resize(3, 320);
			} else if (preset === "test") {
				panes.create({ id: 0, type: "split_horizontal" });
				if (hasHttp) {
					panes.create({ id: 1, parentId: 0, type: "split_vertical" });
					panes.create({
						id: 2,
						parentId: 1,
						type: "leaf",
						data: { type: "script_code", script_id: sid },
					});
					panes.create({ id: 3, parentId: 1, type: "split_horizontal" });
					panes.create({
						id: 7,
						parentId: 3,
						type: "leaf",
						data: { type: "script_evals", script_id: sid },
					});
					panes.create({
						id: 8,
						parentId: 3,
						type: "leaf",
						data: { type: "run_logs", script_id: sid },
					});
					panes.create({ id: 4, parentId: 0, type: "split_vertical" });
					panes.create({
						id: 5,
						parentId: 4,
						type: "leaf",
						data: { type: "script_preview", script_id: sid },
					});
					panes.create({
						id: 6,
						parentId: 4,
						type: "leaf",
						data: { type: "script_inputs", script_id: sid },
					});
					panes.resize(3, 240);
					panes.resize(4, 380);
					panes.resize(6, 260);
				} else {
					panes.create({ id: 1, parentId: 0, type: "split_vertical" });
					panes.create({
						id: 2,
						parentId: 1,
						type: "leaf",
						data: { type: "script_code", script_id: sid },
					});
					panes.create({
						id: 5,
						parentId: 1,
						type: "leaf",
						data: { type: "run_logs", script_id: sid },
					});
					panes.create({ id: 3, parentId: 0, type: "split_vertical" });
					panes.create({
						id: 4,
						parentId: 3,
						type: "leaf",
						data: { type: "script_inputs", script_id: sid },
					});
					panes.create({
						id: 6,
						parentId: 3,
						type: "leaf",
						data: { type: "script_evals", script_id: sid },
					});
					panes.resize(3, 420);
					panes.resize(4, 260);
					panes.resize(5, 240);
				}
			} else {
				// monitor
				panes.create({ id: 0, type: "split_horizontal" });
				panes.create({
					id: 1,
					parentId: 0,
					type: "leaf",
					data: { type: "script_inputs", script_id: sid },
				});
				panes.create({
					id: 2,
					parentId: 0,
					type: "leaf",
					data: { type: "script_evals", script_id: sid },
				});
				panes.create({
					id: 3,
					parentId: 0,
					type: "leaf",
					data: { type: "run_logs", script_id: sid },
				});
				panes.resize(1, 300);
				panes.resize(2, 340);
			}
			setActivePreset(preset);
		});
	};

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

	const findRightmostLeaf = (
		node: ScriptPane | undefined,
	): Extract<ScriptPane, { type: "leaf" }> | undefined => {
		if (!node) return undefined;
		if (node.type === "leaf") return node;
		if (node.children.length === 0) return undefined;
		return findRightmostLeaf(node.children[node.children.length - 1]);
	};

	const isHistoryOpen = () =>
		Boolean(
			panes.find((p) => p.type === "leaf" && p.data.type === "script_history"),
		);

	const ensureCodePane = (
		sid: string,
		fileId?: string,
		bookmarkId = s.activeBookmarkId(),
	) => {
		const existingCode = panes.find(
			(p) => p.type === "leaf" && p.data.type === "script_code",
		);
		const data = {
			type: "script_code" as const,
			script_id: sid,
			bookmark_id: bookmarkId,
			file_id: fileId,
		};
		if (existingCode) {
			if (fileId !== undefined) panes.update(existingCode.id, { data });
			return;
		}
		const anchor =
			panes.find(
				(p) =>
					p.type === "leaf" &&
					p.data.type !== "script_history" &&
					p.size === undefined,
			) ??
			panes.find(
				(p) => p.type === "leaf" && p.data.type !== "script_history",
			) ??
			findRightmostLeaf(panes.root());
		const codePane = { type: "leaf" as const, data };
		if (anchor) {
			const parent = findParentSplit(panes.root(), anchor.id);
			const direction =
				parent?.type === "split_horizontal" ? "vertical" : "horizontal";
			panes.split(anchor.id, codePane, direction, { ratio: 0.45 });
		} else {
			panes.create(codePane);
		}
	};

	const openHistoryPane = (changeId?: string) => {
		const sid = s.activeScriptId();
		if (!sid) return;
		batch(() => {
			const existing = panes.find(
				(p) => p.type === "leaf" && p.data.type === "script_history",
			);
			if (!existing) {
				const anchor =
					findRightmostLeaf(panes.root()) ??
					panes.find((p) => p.type === "leaf" && p.data.type === "script_code");
				const historyPane = {
					type: "leaf" as const,
					data: { type: "script_history" as const, script_id: sid },
				};
				if (anchor) {
					panes.split(anchor.id, historyPane, "horizontal", { ratio: 0.62 });
				} else {
					panes.create(historyPane);
				}
			}

			if (changeId !== undefined) {
				ensureCodePane(sid);
			}

			if (panes.maximizedPaneId() !== null) {
				if (
					changeId !== undefined ||
					!existing ||
					panes.maximizedPaneId() !== existing.id
				) {
					panes.restoreMaximize();
				}
			}

			if (changeId !== undefined) {
				s.setSelectedHistoryChangeId(changeId);
			}
		});
	};

	const toggleHistoryPane = () => {
		const existing = panes.find(
			(p) => p.type === "leaf" && p.data.type === "script_history",
		);
		if (existing) {
			s.setSelectedHistoryChangeId(undefined);
			panes.close(existing.id);
		} else {
			openHistoryPane();
		}
	};

	// Closing the History pane (via close button, preset switch, or toggle) always exits history mode
	createEffect(() => {
		if (!isHistoryOpen() && s.selectedHistoryChangeId()) {
			s.setSelectedHistoryChangeId(undefined);
		}
	});

	// Selecting a historical revision opens a Code pane if none is currently open
	createEffect(
		on(
			() => s.selectedHistoryChangeId(),
			(changeId) => {
				const sid = s.activeScriptId();
				if (!changeId || !sid || !isHistoryOpen()) return;
				batch(() => {
					ensureCodePane(sid);
					if (panes.maximizedPaneId() !== null) {
						panes.restoreMaximize();
					}
				});
			},
		),
	);

	s.setOpenHistoryHandler(openHistoryPane);
	s.setToggleHistoryHandler(toggleHistoryPane);

	s.setOpenFileHandler((fileId, bookmarkId) => {
		const scriptId = s.activeScriptId();
		if (!scriptId) return;
		// Snapshot file IDs must never replace a live pane's file binding.
		if (s.isViewingHistory()) ensureCodePane(scriptId);
		else ensureCodePane(scriptId, fileId, bookmarkId);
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
				});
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
		s.setSelectedRunId(undefined);

		applyPreset("edit", script.id);
		updateCh("script_id", undefined);
	});

	const [creating, setCreating] = createSignal(false);
	const [createError, setCreateError] = createSignal(false);
	const createRedex = async () => {
		if (creating()) return;
		setCreating(true);
		setCreateError(false);
		try {
			const redex = await api.redexes.create(props.channel.id, {
				format: "Javascript",
				files: [],
			});
			updateCh("script_id", redex.id);
		} catch {
			setCreateError(true);
		} finally {
			setCreating(false);
		}
	};

	onMount(() => {
		const onKeyDown = (e: KeyboardEvent) => {
			if (
				e.defaultPrevented ||
				!(e.ctrlKey || e.metaKey) ||
				e.altKey ||
				e.shiftKey ||
				e.key !== "Enter"
			) {
				return;
			}
			if (!s.activeScriptId() || !s.canDeploy() || s.isViewingHistory()) return;
			e.preventDefault();
			void s.deployActive({ reloadPreviews: true });
		};
		window.addEventListener("keydown", onKeyDown);
		onCleanup(() => window.removeEventListener("keydown", onKeyDown));
	});

	const closeToList = () => {
		setFullscreen(false);
		setActivePreset(null);
		panes.closeAll();
	};

	createEffect(() => {
		if (panes.root() === undefined && !ch.script_id && s.activeScriptId()) {
			s.setActiveScriptId(undefined);
			setActivePreset(null);
			setFullscreen(false);
			const target = params.view_id
				? `/view/${params.view_id}/channel/${props.channel.id}`
				: `/channel/${props.channel.id}`;
			nav(target);
		}
	});

	return (
		<ScriptContext.Provider value={s}>
			<ScriptsHeader
				channel={props.channel}
				activeScript={s.activeScript()}
				activePreset={activePreset()}
				fullscreen={fullscreen()}
				historyOpen={isHistoryOpen()}
				onBackToList={closeToList}
				onSelectPreset={(preset) => applyPreset(preset)}
				onToggleHistory={toggleHistoryPane}
				onToggleFullscreen={() => setFullscreen((v) => !v)}
			/>
			<div
				class="scripts"
				classList={{ fullscreen: fullscreen() }}
				style="grid-area:main"
			>
				<panes.Render
					placeholder={
						<RedexList
							channelId={props.channel.id}
							loading={list.loading}
							failed={!!list.error}
							retry={() => void refetch()}
						>
							<Show when={createError()}>
								<span role="alert">Couldn't create redex</span>
							</Show>
							<Show when={s.canManage()}>
								<button
									type="button"
									class="button primary"
									disabled={creating()}
									onClick={createRedex}
								>
									<Icon src={icAdd} alt="" color="currentColor" />
									{creating() ? "Creating…" : "New redex"}
								</button>
							</Show>
						</RedexList>
					}
				/>
			</div>
		</ScriptContext.Provider>
	);
};
