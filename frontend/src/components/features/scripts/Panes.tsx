import { debounce } from "@solid-primitives/scheduled";
import {
	createEffect,
	createMemo,
	createResource,
	createSignal,
	For,
	type JSX,
	Match,
	onCleanup,
	Show,
	Switch,
} from "solid-js";
import type { Eval, EvalInputSummary, EvalLogEntry, EvalOutcome, RepoFile, ServerInfo } from "sdk";
import { useApi } from "@/api";
import { Duration } from "@/atoms/Duration";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { usePanes } from "@/components/panes/context";
import { UserDisplayName } from "@/components/shared/User";
import { HTTP_STATUS_TEXT } from "@/lib/http";
import { getGetUrl } from "@/media/util";
import { getDate } from "@/utils/general";
import {
	icCheck,
	icCopy,
	icExternal1,
	icQuestion,
	icReload,
	icRestore1,
} from "@/utils/icons";
import { BookmarkBar } from "./BookmarkBar";
import { type ScriptPane, type ScriptPaneType, useScript } from "./context";
import { DeployPanel } from "./DeployPanel";
import { FileTree } from "./FileTree";
import { LazyCodeEditor } from "./LazyEditor";

type DisplayLogEntry = Omit<EvalLogEntry, "level"> & {
	level: EvalLogEntry["level"] | "REQUEST" | "RESPONSE";
};

let serverInfoPromise: Promise<ServerInfo | null> | undefined;

type LogLevel = EvalLogEntry["level"];

const logLevels: { id: LogLevel; label: string }[] = [
	{ id: "Trace", label: "Trace" },
	{ id: "Debug", label: "Debug" },
	{ id: "Info", label: "Info" },
	{ id: "Warning", label: "Warning" },
	{ id: "Error", label: "Error" },
];

const defaultLogLevels = new Set<LogLevel>([
	"Debug",
	"Info",
	"Warning",
	"Error",
]);

type EvalDisplayState = "Creating" | "Active" | EvalOutcome;

const evalDisplayState = (eval_: Eval): EvalDisplayState => {
	if (eval_.result) return eval_.result.outcome;
	return eval_.started_at ? "Active" : "Creating";
};

const httpStatusClass = (status: number) => {
	if (status >= 500) return "error";
	if (status >= 400) return "warning";
	if (status >= 300) return "redirect";
	if (status >= 200) return "success";
	return "unknown";
};

const useHttpUrl = (shortname: () => string | undefined) => {
	const api = useApi();

	const [serverInfo] = createResource(() => {
		if (!serverInfoPromise) {
			serverInfoPromise = api.client.http
				.GET("/api/v1/server/@self")
				.then(({ data }) => (data ?? null) as ServerInfo | null)
				.catch((error) => {
					serverInfoPromise = undefined;
					throw error;
				});
		}

		return serverInfoPromise;
	});

	return createMemo(() => {
		const info = serverInfo();
		const suffix = info?.features.redex?.suffix?.replace(/^\.+/, "");
		const name = shortname();
		if (!info || !suffix || !name) return;

		const { protocol } = new URL(info.api_url);
		return `${protocol}//${name}.${suffix}`;
	});
};

const ManualEvalTrigger = (props: { label: string; user_id: string }) => {
	const api = useApi();
	const user = api.users.use(() => props.user_id);

	return (
		<>
			Trigger: <b>{props.label}</b> (
			<Show when={user()} fallback={props.user_id}>
				<span class="mention mention-user" data-user-id={props.user_id}>
					@
					<UserDisplayName user_id={props.user_id} onClick />
				</span>
			</Show>
			)
		</>
	);
};

export const ScriptFiles = (_props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
}) => {
	return (
		<div class="script-files-pane">
			<BookmarkBar />
			<FileTree />
		</div>
	);
};

export const ScriptCode = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const s = useScript();
	const getUrl = getGetUrl();

	const script = () => api.scripts.cache.get(props.pane.data.script_id);

	const bookmarkId = () => {
		const active = s.activeBookmarkId();
		if (active) return active;
		const data = props.pane.data;
		if (data.type === "script_code" && data.bookmark_id) {
			return data.bookmark_id;
		}
		return script()?.default_bookmark_id;
	};

	const bookmark = () => {
		const id = bookmarkId();
		return id ? api.repos.bookmarks.get(id) : undefined;
	};

	const files = createMemo<RepoFile[]>(() => {
		const id = bookmarkId();
		return id ? (api.repos.files.get(id) ?? []) : [];
	});

	const file = createMemo<RepoFile | undefined>(() => {
		const list = files();
		if (list.length === 0) return undefined;
		const data = props.pane.data;
		const paneFileId =
			data.type === "script_code" &&
			(!data.bookmark_id || data.bookmark_id === bookmarkId())
				? data.file_id
				: undefined;
		const targetId =
			paneFileId ?? s.activeFileId() ?? bookmark()?.entrypoint_id;
		if (targetId) {
			const exact = list.find((f) => f.id === targetId);
			if (exact) return exact;
		}
		return list.find((f) => f.content.type !== "Directory") ?? list[0];
	});

	const isReadOnly = () => bookmark()?.state !== "Active";
	const [flushing, setFlushing] = createSignal(false);

	const handleFlush = async () => {
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId || isReadOnly()) return;
		setFlushing(true);
		try {
			await api.repos.flushBookmark(scr.repo_id, bmId, {});
		} catch (err) {
			console.error("Failed to flush bookmark:", err);
		} finally {
			setFlushing(false);
		}
	};

	createEffect(() => {
		const currentFile = file();
		const ro = isReadOnly();
		props.setHeaderExtra(
			<div class="code-pane-header-extra">
				<Show when={currentFile}>
					{(f) => <span class="code-file-name">{f().name}</span>}
				</Show>
				<Show
					when={!ro}
					fallback={<span class="bookmark-state-badge">Read-only</span>}
				>
					<button
						type="button"
						class="pane-header-save button small"
						onClick={handleFlush}
						disabled={flushing()}
						title="Flush changes (Ctrl+S)"
					>
						{flushing() ? "Flushing..." : "Flush"}
					</button>
				</Show>
			</div>,
		);
	});

	onCleanup(() => {
		props.setHeaderExtra(null);
	});

	const documentId = () => {
		const f = file();
		return f?.content.type === "Document" ? f.content.document_id : undefined;
	};

	const mediaFile = () => {
		const f = file();
		return f?.content.type === "Media" ? f : undefined;
	};

	return (
		<div class="script-code-container">
			<div class="editor-wrapper">
				<Switch
					fallback={
						<div class="script-code-empty dim">
							Select a file from the file tree to edit.
						</div>
					}
				>
					<Match when={documentId()}>
						{(docId) => (
							<Show when={docId()} keyed>
								{(id) => (
									<LazyCodeEditor
										documentId={id}
										readOnly={isReadOnly()}
										fileName={file()?.name}
										onFlush={handleFlush}
									/>
								)}
							</Show>
						)}
					</Match>
					<Match when={mediaFile()}>
						{(mf) => {
							const media = () => {
								const content = mf().content;
								return content.type === "Media" ? content.media : undefined;
							};
							return (
								<div class="script-media-card">
									<h4>{mf().name}</h4>
									<Show when={media()}>
										{(m) => (
											<>
												<div class="dim">
													Binary / Media asset · {m().content_type} ·{" "}
													{m().size} bytes
												</div>
												<div class="dim">Media ID: {m().id}</div>
												<a
													class="button small"
													href={getUrl(m())}
													target="_blank"
													rel="noreferrer"
												>
													Download / View
												</a>
											</>
										)}
									</Show>
								</div>
							);
						}}
					</Match>
				</Switch>
			</div>
		</div>
	);
};

export const ScriptInputs = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
}) => {
	const panes = usePanes<ScriptPaneType>();
	const api = useApi();
	const scriptId = () => props.pane.data.script_id;

	const script = api.scripts.use(() => scriptId());

	const httpUrl = useHttpUrl(() => script()?.shortname);

	createEffect(() => {
		api.scriptRuns.ensureListed(scriptId());
	});

	// show newest evals first
	const runs = createMemo(() =>
		[...api.scriptRuns.cache.values()]
			.filter((r) => r.redex_id === scriptId())
			.toSorted(
				(a, b) =>
					getDate(b.created_at).valueOf() - getDate(a.created_at).valueOf(),
			)
			.slice(0, 32),
	);
	const runIds = createMemo(() => runs().map((run) => run.id));
	const manualInputLabel = (inputId: string) =>
		script()?.handlers.find((handler) => handler.id === inputId)?.label ??
		inputId;
	const [activeRunId, setActiveRunId] = createSignal<string | null>(null);
	const tabbableRunId = () => {
		const ids = runIds();
		const active = activeRunId();
		return active && ids.includes(active) ? active : ids[0];
	};

	const trigger = async (inputId: string) => {
		await api.scriptRuns.trigger(scriptId(), {
			async: true,
			trigger_id: inputId,
		});
	};

	const openLogs = (runId: string) => {
		const existingLogPane = panes.find(
			(p) => p.type === "leaf" && p.data.type === "run_logs",
		);
		if (existingLogPane) {
			panes.update(existingLogPane.id, {
				type: "leaf",
				data: {
					type: "run_logs",
					script_id: scriptId(),
					run_id: runId,
				},
			} as Parameters<typeof panes.update>[1]);
		} else {
			panes.split(
				props.pane.id,
				{
					type: "leaf",
					data: {
						type: "run_logs",
						script_id: props.pane.data.script_id,
						run_id: runId,
					},
				},
				"vertical",
			);
		}
	};

	const handleRunKeyDown = (
		e: KeyboardEvent & { currentTarget: HTMLTableRowElement },
		runId: string,
	) => {
		if (e.key === "Enter" || e.key === " ") {
			e.preventDefault();
			openLogs(runId);
			return;
		}

		if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;

		const rows = Array.from(
			e.currentTarget
				.closest("table")
				?.querySelectorAll<HTMLTableRowElement>("tbody tr") ?? [],
		);
		const current = rows.indexOf(e.currentTarget);
		const next = rows[current + (e.key === "ArrowDown" ? 1 : -1)];
		if (!next) return;

		e.preventDefault();
		next.focus();
	};

	return (
		<div class="script-inputs">
			<DeployPanel script={script()} />
			<section>
				<h3>Inputs</h3>
				<div class="input-list">
					<For each={script()?.handlers}>
						{(input) => (
							<div class="script-input" data-input-type={input.type}>
								<Show when={input.type === "Manual"}>
									<button
										class="inner"
										type="button"
										onClick={[trigger, input.id]}
									>
										<div>{input.label}</div>
										<div class="dim">
											{input.type} {input.id}
										</div>
									</button>
								</Show>
								<Show when={input.type === "Http"}>
									<Show
										when={httpUrl()}
										fallback={
											<div class="inner">
												<div>{input.label}</div>
												<div class="dim">{input.id}</div>
											</div>
										}
									>
										{(url) => (
											<a
												class="inner"
												href={url()}
												target="_blank"
												rel="noreferrer"
											>
												<div class="label">
													<span>{input.label}</span>
													<Icon
														class="external-icon"
														src={icExternal1}
														color="currentColor"
													/>
												</div>
												<div class="dim">{url()}</div>
											</a>
										)}
									</Show>
								</Show>
								<Show when={input.type === "Event"}>
									<div class="inner">
										<div>{input.label}</div>
										<div class="dim">{input.id}</div>
									</div>
								</Show>
							</div>
						)}
					</For>
				</div>
			</section>
			<section>
				<h3>Recent Evals</h3>
				<table class="eval-list">
					<tbody>
						<For each={runIds()}>
							{(runId) => {
								const run = () => api.scriptRuns.cache.get(runId);
								const httpRequest = () => {
									const current = run();
									if (current?.input.type === "Http")
										return current.input.request;
								};

								function matchesInput<T extends EvalInputSummary["type"]>(
									ty: T,
								): (EvalInputSummary & { type: T }) | false {
									const current = run();
									if (current?.input.type === ty) {
										return current.input as EvalInputSummary & { type: T };
									} else {
										return false;
									}
								}

								return (
									<tr
										class="eval-item"
										tabIndex={tabbableRunId() === runId ? 0 : -1}
										onFocus={() => setActiveRunId(runId)}
										onClick={() => openLogs(runId)}
										onKeyDown={(e) => handleRunKeyDown(e, runId)}
									>
										<td class="status-cell">
											<span class="status-dot" data-status={run() ? evalDisplayState(run()!) : undefined} />
										</td>
										<td class="input-cell">
											<Switch>
												<Match when={matchesInput("Extraction")}>
													Extraction
												</Match>
												<Match when={matchesInput("Http")}>
													{(input) => (
														<>
															<span class="http-method">
																{input().request.request_method}
															</span>{" "}
															<span class="http-url">
																{input().request.request_url}
															</span>
														</>
													)}
												</Match>
												<Match when={matchesInput("Manual")}>
													{(input) => (
														<ManualEvalTrigger
															label={manualInputLabel(input().id)}
															user_id={input().user_id}
														/>
													)}
												</Match>
												<Match when={matchesInput("Event")}>
													{(input) => `event ${input().event.type}`}
												</Match>
											</Switch>
										</td>
										<td class="response-cell">
											<Show when={httpRequest()}>
												{(request) => (
													<Show when={request().response_status > 0}>
														<span
															class="http-status"
															data-code={httpStatusClass(
																request().response_status,
															)}
														>
															<span class="http-status-code">
																{request().response_status}
															</span>
															<Show
																when={
																	HTTP_STATUS_TEXT[request().response_status]
																}
																keyed
															>
																{(status) => (
																	<span class="http-status-reason">
																		{" "}
																		{status}
																	</span>
																)}
															</Show>
														</span>
													</Show>
												)}
											</Show>
										</td>
										<td class="time-cell">
											<Show when={run()}>
												{(current) => (
													<Time date={getDate(current().created_at)} />
												)}
											</Show>
										</td>
									</tr>
								);
							}}
						</For>
					</tbody>
				</table>
			</section>
		</div>
	);
};

export const ScriptPreview = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const scriptId = () => props.pane.data.script_id;

	const script = api.scripts.use(() => scriptId());
	const baseUrl = useHttpUrl(() => script()?.shortname);
	const httpUrl = createMemo(() => {
		const hasHttpHandler = script()?.handlers.some(
			(handler) => handler.type === "Http",
		);
		return hasHttpHandler ? baseUrl() : undefined;
	});
	const [previewUrl, setPreviewUrl] = createSignal<string>();
	const [draftUrl, setDraftUrl] = createSignal("");
	const [isLoading, setIsLoading] = createSignal(false);
	const [reloadKey, setReloadKey] = createSignal(1);
	const [copied, setCopied] = createSignal(false);
	const clearCopied = debounce(() => setCopied(false), 2000);
	let reloadIcon!: HTMLSpanElement;
	let loadingTimeout: ReturnType<typeof setTimeout> | undefined;
	let lastUrl: string | undefined;

	const stopLoading = () => {
		clearTimeout(loadingTimeout);
		setIsLoading(false);
	};

	const startLoading = () => {
		clearTimeout(loadingTimeout);
		setIsLoading(true);
		loadingTimeout = setTimeout(stopLoading, 5000);
	};

	createEffect(() => {
		const url = httpUrl();
		if (url === lastUrl) return;
		lastUrl = url;
		if (url) startLoading();
		else stopLoading();
		setPreviewUrl(url);
		setDraftUrl(url ?? "");
	});

	const commitUrl = () => {
		const url = draftUrl().trim();
		if (url === (previewUrl() ?? "")) return;
		if (url) startLoading();
		else stopLoading();
		setPreviewUrl(url || undefined);
	};

	const reloadTooltip = createTooltip({ tip: () => "Reload preview" });
	const copyTooltip = createTooltip({
		tip: () =>
			copied() ? (
				<div class="copyable2-tip copied">
					<Icon src={icCheck} /> URL copied!
				</div>
			) : (
				"Copy URL"
			),
	});
	const openTooltip = createTooltip({ tip: () => "Open in new tab" });

	const copyUrl = () => {
		const url = previewUrl();
		if (!url) return;
		navigator.clipboard.writeText(url);
		setCopied(true);
		clearCopied();
	};

	const reload = () => {
		startLoading();
		reloadIcon.getAnimations().forEach((animation) => animation.cancel());
		reloadIcon.animate(
			[{ transform: "rotate(0deg)" }, { transform: "rotate(-360deg)" }],
			{ duration: 400, easing: "cubic-bezier(.23,.47,.39,1.1)" },
		);
		setReloadKey((key) => key + 1);
	};

	const openInNewTab = () => {
		const url = previewUrl();
		if (!url) return;
		window.open(url, "_blank", "noopener,noreferrer");
	};

	createEffect(() => {
		props.setHeaderExtra(
			<div class="preview-controls">
				<div class="preview-url-wrapper" aria-busy={isLoading()}>
					<input
						class="preview-url-input"
						type="url"
						value={draftUrl()}
						placeholder="Enter URL"
						aria-label="Preview URL"
						onInput={(e) => setDraftUrl(e.currentTarget.value)}
						onFocus={(e) => e.currentTarget.select()}
						onBlur={commitUrl}
						onKeyDown={(e) => {
							if (e.key === "Enter") {
								e.preventDefault();
								commitUrl();
								e.currentTarget.blur();
							} else if (e.key === "Escape") {
								setDraftUrl(previewUrl() ?? "");
								e.currentTarget.blur();
							}
						}}
					/>
					<Show when={isLoading() && previewUrl()}>
						<div class="preview-url-spinner" aria-hidden="true" />
					</Show>
				</div>
				<menu class="preview-actions">
					<button
						type="button"
						class="preview-icon-button"
						ref={reloadTooltip.content}
						onClick={reload}
						disabled={!previewUrl()}
						aria-label="Reload preview"
					>
						<span class="preview-action-icon" ref={(el) => (reloadIcon = el)}>
							<Icon src={icReload} />
						</span>
					</button>
					<button
						type="button"
						class="preview-icon-button"
						classList={{ success: copied() }}
						ref={copyTooltip.content}
						onClick={copyUrl}
						disabled={!previewUrl()}
						aria-label="Copy URL"
					>
						<Icon src={copied() ? icCheck : icCopy} />
					</button>
					<button
						type="button"
						class="preview-icon-button"
						ref={openTooltip.content}
						onClick={openInNewTab}
						disabled={!previewUrl()}
						aria-label="Open in new tab"
					>
						<Icon src={icExternal1} />
					</button>
				</menu>
			</div>,
		);
	});

	onCleanup(() => {
		clearTimeout(loadingTimeout);
		props.setHeaderExtra(null);
	});

	return (
		<div class="script-preview">
			<Show
				when={previewUrl()}
				fallback={
					<div class="preview-error">error: redex has no http handler</div>
				}
			>
				{(url) => (
					<Show when={reloadKey()} keyed>
						<iframe
							src={url()}
							title="Script preview"
							sandbox="allow-scripts allow-forms allow-same-origin allow-popups"
							onLoad={stopLoading}
							onError={stopLoading}
							ref={(el) => {
								el.addEventListener("load", stopLoading);
								el.addEventListener("error", stopLoading);
							}}
						/>
					</Show>
				)}
			</Show>
		</div>
	);
};

// TODO: use table instead of flex
export const RunLogs = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
}) => {
	const api = useApi();

	const scriptId = () => props.pane.data.script_id;
	const runId = () =>
		props.pane.data.type === "run_logs" ? props.pane.data.run_id : "";

	const [logResource] = createResource(
		() => (runId() ? ([scriptId(), runId()] as const) : undefined),
		([sid, rid]) => api.scriptLogs.ensureListed(sid, rid),
	);

	const runInfo = api.scriptRuns.use(() =>
		runId() ? `${scriptId()}:${runId()}` : undefined,
	);

	// Refresh logs via REST when eval lifecycle updates or while an eval is running
	createEffect(() => {
		const sid = scriptId();
		const rid = runId();
		const info = runInfo();
		if (!sid || !rid || !info) return;
		// Track lifecycle transitions so log list refreshes on start and finish
		void info.started_at;
		void info.result;

		api.scriptLogs.list(sid, rid).catch(() => {});

		if (!info.result) {
			const timer = setInterval(() => {
				api.scriptLogs.list(sid, rid).catch(() => {});
			}, 2000);
			onCleanup(() => clearInterval(timer));
		}
	});

	const [enabledLevels, setEnabledLevels] = createSignal(
		new Set(defaultLogLevels),
	);
	const [expandedEntry, setExpandedEntry] = createSignal<number | null>(null);

	const toggleLevel = (level: LogLevel) => {
		setEnabledLevels((previous) => {
			const next = new Set(previous);
			if (next.has(level)) next.delete(level);
			else next.add(level);
			return next;
		});
	};

	const filtersChanged = () => {
		const levels = enabledLevels();
		return (
			levels.size !== defaultLogLevels.size ||
			logLevels.some(({ id }) => levels.has(id) !== defaultLogLevels.has(id))
		);
	};

	const resetFilters = () => setEnabledLevels(new Set(defaultLogLevels));
	const resetFiltersTooltip = createTooltip({ tip: () => "Reset log filters" });

	const fakeHttpLogs = createMemo(() => {
		const run = runInfo();
		if (!run || run.input.type !== "Http") return;

		const r = run.input.request;
		const requestHeaders = Object.fromEntries(
			Object.entries(r.request_headers).map(([key, value]) => [
				key.toLowerCase(),
				value,
			]),
		);
		const responseHeaders = Object.fromEntries(
			Object.entries(r.response_headers).map(([key, value]) => [
				key.toLowerCase(),
				value,
			]),
		);

		let url: URL | undefined;
		try {
			url = new URL(r.request_url);
		} catch {
			url = undefined;
		}

		const authority =
			url?.host || requestHeaders.host || requestHeaders[":authority"];
		const scheme =
			url?.protocol.replace(":", "") || requestHeaders["x-forwarded-proto"];
		const path = url ? `${url.pathname}${url.search}` : r.request_url;

		const requestAttrs: Record<string, string> = {
			":method": r.request_method,
			...(scheme ? { ":scheme": scheme } : {}),
			...(authority ? { ":authority": authority } : {}),
			":path": path,
			...requestHeaders,
		};
		const requestEntry: DisplayLogEntry = {
			id: -1,
			created_at: run.created_at,
			level: "REQUEST",
			source: { type: "Runtime" },
			content: `${r.request_method} ${path}`,
			attributes: requestAttrs,
		};

		if (r.response_status <= 0) {
			return { request: requestEntry, response: undefined };
		}

		const responseAttrs: Record<string, string> = {
			":status": String(r.response_status),
			...responseHeaders,
		};
		const statusText = HTTP_STATUS_TEXT[r.response_status];
		const responseEntry: DisplayLogEntry = {
			id: -2,
			created_at: run.result?.ended_at ?? run.created_at,
			level: "RESPONSE",
			source: { type: "Runtime" },
			content: `${r.response_status}${statusText ? ` ${statusText}` : ""}`,
			attributes: responseAttrs,
		};

		return { request: requestEntry, response: responseEntry };
	});

	const filteredLogs = () => {
		const levels = enabledLevels();
		const filtered = api.scriptLogs
			.getLogsForRun(runId())
			.filter((entry) => levels.has(entry.level));
		const fake = fakeHttpLogs();
		if (!fake) return filtered;
		return [
			fake.request,
			...filtered,
			...(fake.response ? [fake.response] : []),
		];
	};

	const hasAttrs = (entry: { attributes?: Record<string, unknown> }) =>
		entry.attributes && Object.keys(entry.attributes).length > 0;

	const toggleExpand = (entryId: number) => {
		setExpandedEntry((prev) => (prev === entryId ? null : entryId));
	};

	const handleStop = async () => {
		if (!runId()) return;
		await api.scriptRuns.stop(scriptId(), runId());
		api.scriptRuns.fetch(`${scriptId()}:${runId()}`).catch(() => {});
		api.scriptLogs.list(scriptId(), runId()).catch(() => {});
	};

	const formatAttrsSummary = (attrs?: Record<string, unknown>) => {
		if (!attrs) return "";
		return Object.entries(attrs)
			.map(([key, val]) => {
				let valStr = String(val);
				if (valStr.length > 20) {
					valStr = valStr.substring(0, 17) + "...";
				}
				return `${key}=${valStr}`;
			})
			.join(" ");
	};

	const [isTimeRelative, setIsTimeRelative] = createSignal(false);
	const ts = createMemo(() => {
		const ts = runInfo()?.created_at;
		return ts ? getDate(ts) : new Date();
	});

	return (
		<div class="eval-logs">
			<Show when={logResource.loading}>
				<div>Loading logs...</div>
			</Show>
			<Show when={logResource.error}>
				<div>Error: {logResource.error}</div>
			</Show>
			<Show when={!logResource.loading && !logResource.error}>
				<Show when={runInfo()}>
					{(run) => (
						<div class="top">
							<span class="status" data-status={evalDisplayState(run())}>
								{evalDisplayState(run())}
							</span>
							<Show when={!run().result}>
								<button type="button" onClick={handleStop}>
									Stop
								</button>
							</Show>
						</div>
					)}
				</Show>
				<menu style="display:flex">
					<div class="log-filters">
						<For each={logLevels}>
							{(level) => (
								<button
									type="button"
									class="menu-button"
									data-level={level.id}
									onClick={() => toggleLevel(level.id)}
									aria-pressed={enabledLevels().has(level.id)}
								>
									<div class="inner">{level.label}</div>
								</button>
							)}
						</For>
						<Show when={filtersChanged()}>
							<button
								type="button"
								class="menu-button restore-button"
								ref={resetFiltersTooltip.content}
								onClick={resetFilters}
								aria-label="Reset log filters"
							>
								<Icon src={icRestore1} />
							</button>
						</Show>
					</div>
					<button
						type="button"
						class="menu-button time-button"
						onClick={() => setIsTimeRelative((a) => !a)}
					>
						{/* TODO: add a clock or timer icon */}
						<Icon src={icQuestion} />
						{isTimeRelative() ? "relative" : "absolute"}
					</button>
				</menu>
				<ul role="log">
					<For each={filteredLogs()}>
						{(entry) => {
							const entryTs = getDate(entry.created_at);

							return (
								<li
									classList={{ expanded: expandedEntry() === entry.id }}
									onclick={[toggleExpand, entry.id]}
									style="cursor: pointer"
								>
									<div class="main">
										<span class="time">
											{isTimeRelative() ? (
												<Time date={entryTs} />
											) : (
												<Duration ms={entryTs.valueOf() - ts().valueOf()} />
											)}
										</span>
										<span class="level" data-level={entry.level}>
											{entry.level}
										</span>
										<span class="content">{entry.content}</span>
										<Show when={hasAttrs(entry)}>
											<span class="attrs-summary">
												{formatAttrsSummary(entry.attributes)}
											</span>
										</Show>
									</div>
									<Show when={expandedEntry() === entry.id && hasAttrs(entry)}>
										<ul class="attrs expanded">
											<For each={Object.entries(entry.attributes ?? {})}>
												{([key, val]) => (
													<li>
														<span class="key">{key}</span>
														<span class="syn">=</span>
														<span class="val">{String(val)}</span>
													</li>
												)}
											</For>
										</ul>
									</Show>
								</li>
							);
						}}
					</For>
				</ul>
			</Show>
		</div>
	);
};
