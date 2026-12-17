import type { Eval, EvalInputSummary, EvalLogEntry, EvalOutcome } from "sdk";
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
import { useApi } from "@/api";
import { Duration } from "@/atoms/Duration";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { usePanes } from "@/components/panes/context";
import { UserDisplayName } from "@/components/shared/User";
import { useMenu } from "@/contexts/menu";
import { HTTP_STATUS_TEXT } from "@/lib/http";
import { getDate } from "@/utils/general";
import { icPin, icReload, icRestore1 } from "@/utils/icons";
import { type ScriptPane, type ScriptPaneType, useScript } from "./context";

type DisplayLogEntry = Omit<EvalLogEntry, "level"> & {
	level: EvalLogEntry["level"] | "REQUEST" | "RESPONSE";
};

type LogLevel = EvalLogEntry["level"];

type EvalDisplayState = "Creating" | "Active" | EvalOutcome;

const evalDisplayState = (eval_: Eval): EvalDisplayState => {
	if (eval_.result) return eval_.result.outcome;
	return eval_.started_at ? "Active" : "Creating";
};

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

const httpStatusClass = (status: number) => {
	if (status >= 500) return "error";
	if (status >= 400) return "warning";
	if (status >= 300) return "redirect";
	if (status >= 200) return "success";
	return "unknown";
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

export const EvalsPane = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra?: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const s = useScript();
	const { setMenu } = useMenu();

	const scriptId = () => props.pane.data.script_id;
	const script = api.redexes.use(() => scriptId());

	createEffect(() => {
		if (!s.canInspect()) return;
		api.redexEvals.ensureListed(scriptId());
	});

	const runs = createMemo(() =>
		[...api.redexEvals.cache.values()]
			.filter((r) => r.redex_id === scriptId())
			.toSorted(
				(a, b) =>
					getDate(b.created_at).valueOf() - getDate(a.created_at).valueOf(),
			)
			.slice(0, 32),
	);
	const runIds = createMemo(() => runs().map((run) => run.id));

	const selectRun = (runId: string) => {
		s.setSelectedRunId(runId);
	};

	const openEvalMenu = (e: MouseEvent, eval_: Eval) => {
		e.preventDefault();
		e.stopPropagation();
		setMenu({
			type: "script_eval",
			x: e.clientX,
			y: e.clientY,
			eval: eval_,
			can_manage: s.canManage(),
			onStop: () => {
				const sid = scriptId();
				void api.redexEvals
					.stop(sid, eval_.id)
					.then(() => {
						api.redexEvals.fetch(`${sid}:${eval_.id}`).catch(() => {});
						api.redexLogs.list(sid, eval_.id).catch(() => {});
					})
					.catch((err) => {
						console.error("Failed to stop eval:", err);
					});
			},
		});
	};

	const manualInputLabel = (inputId: string) =>
		script()?.handlers.find((handler) => handler.id === inputId)?.label ??
		inputId;

	const [refreshing, setRefreshing] = createSignal(false);
	const refreshRuns = async () => {
		if (!s.canInspect() || refreshing()) return;
		setRefreshing(true);
		try {
			await api.redexEvals.list(scriptId());
		} finally {
			setRefreshing(false);
		}
	};

	const refreshTooltip = createTooltip({ tip: () => "Refresh evals" });

	createEffect(() => {
		props.setHeaderExtra?.(
			<div class="evals-pane-header-extra">
				<button
					type="button"
					class="pane-header-btn"
					ref={refreshTooltip.content}
					aria-label="Refresh evals"
					disabled={!s.canInspect() || refreshing()}
					onClick={refreshRuns}
				>
					<Icon src={icReload} alt="" color="currentColor" />
				</button>
			</div>,
		);
	});

	onCleanup(() => {
		props.setHeaderExtra?.(null);
	});

	const handleRunKeyDown = (
		e: KeyboardEvent & { currentTarget: HTMLTableRowElement },
		runId: string,
	) => {
		if (e.target !== e.currentTarget || e.defaultPrevented) return;
		if (e.key === "Enter" || e.key === " ") {
			e.preventDefault();
			selectRun(runId);
			return;
		}
		if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
		const next =
			e.key === "ArrowDown"
				? e.currentTarget.nextElementSibling
				: e.currentTarget.previousElementSibling;
		if (!(next instanceof HTMLTableRowElement) || !next.dataset.runId) return;
		e.preventDefault();
		next.focus();
		selectRun(next.dataset.runId);
	};

	return (
		<div class="evals-pane">
			<div class="evals-list-scroll">
				<Show
					when={s.canInspect()}
					fallback={
						<div class="evals-empty dim">
							Missing Inspect redexes permission
						</div>
					}
				>
					<Show
						when={runIds().length > 0}
						fallback={<div class="evals-empty dim">No evals yet</div>}
					>
						<table class="eval-list">
							<tbody>
								<For each={runIds()}>
									{(runId, index) => {
										const run = () => api.redexEvals.cache.get(runId);
										const isSelected = () => s.selectedRunId() === runId;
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
											}
											return false;
										}

										return (
											<tr
												class="eval-item"
												classList={{ selected: isSelected() }}
												data-run-id={runId}
												tabIndex={
													isSelected() || (!s.selectedRunId() && index() === 0)
														? 0
														: -1
												}
												aria-selected={isSelected()}
												onClick={() => selectRun(runId)}
												onContextMenu={(e) => {
													const target = e.target as HTMLElement | null;
													if (target?.closest(".mention-user")) return;
													const current = run();
													if (current) openEvalMenu(e, current);
												}}
												onKeyDown={(e) => handleRunKeyDown(e, runId)}
											>
												<td class="status-cell">
													<span
														class="status-dot"
														data-status={
															run() ? evalDisplayState(run()!) : undefined
														}
													/>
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
																			HTTP_STATUS_TEXT[
																				request().response_status
																			]
																		}
																		keyed
																	>
																		{(statusText) => (
																			<span class="http-status-reason">
																				{" "}
																				{statusText}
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
					</Show>
				</Show>
			</div>
		</div>
	);
};

export const LogsPane = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra?: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const s = useScript();
	const panes = usePanes<ScriptPaneType>();

	const scriptId = () => props.pane.data.script_id;
	const initialPinned = () =>
		props.pane.data.type === "run_logs" ? props.pane.data.run_id : undefined;

	const [pinnedRunId, setPinnedRunId] = createSignal<string | undefined>(
		initialPinned(),
	);
	const [refreshing, setRefreshing] = createSignal(false);

	let lastScriptId = scriptId();
	createEffect(() => {
		const nextScriptId = scriptId();
		if (nextScriptId !== lastScriptId) {
			lastScriptId = nextScriptId;
			setPinnedRunId(undefined);
		}
	});

	const activeRunId = createMemo(() => pinnedRunId() ?? s.selectedRunId());
	const isPinned = () => pinnedRunId() !== undefined;

	const togglePin = () => {
		const nextPin = isPinned() ? undefined : activeRunId();
		if (!isPinned() && !nextPin) return;
		setPinnedRunId(nextPin);
		if (props.pane.data.type === "run_logs") {
			panes.update(props.pane.id, {
				data: {
					...props.pane.data,
					run_id: nextPin,
				},
			});
		}
	};

	const refreshLogs = async () => {
		const rid = activeRunId();
		if (!s.canInspect() || !rid || refreshing()) return;
		setRefreshing(true);
		try {
			await api.redexLogs.list(scriptId(), rid).catch(() => {});
		} finally {
			setRefreshing(false);
		}
	};

	const pinTooltip = createTooltip({
		tip: () =>
			isPinned()
				? "Unpin eval (follow selected eval)"
				: "Pin pane to this eval",
	});
	const refreshTooltip = createTooltip({ tip: () => "Refresh logs" });

	createEffect(() => {
		props.setHeaderExtra?.(
			<div class="evals-pane-header-extra">
				<Show when={isPinned() && activeRunId()}>
					{(id) => (
						<span class="logs-pinned-id" title={`Pinned to eval ${id()}`}>
							{id().slice(0, 8)}
						</span>
					)}
				</Show>
				<button
					type="button"
					class="pane-header-btn"
					classList={{ active: isPinned() }}
					ref={pinTooltip.content}
					aria-label={isPinned() ? "Unpin eval" : "Pin eval"}
					aria-pressed={isPinned()}
					disabled={!isPinned() && !activeRunId()}
					onClick={togglePin}
				>
					<Icon src={icPin} alt="" color="currentColor" />
				</button>
				<button
					type="button"
					class="pane-header-btn"
					ref={refreshTooltip.content}
					aria-label="Refresh logs"
					disabled={!activeRunId() || refreshing()}
					onClick={refreshLogs}
				>
					<Icon src={icReload} alt="" color="currentColor" />
				</button>
			</div>,
		);
	});

	onCleanup(() => {
		props.setHeaderExtra?.(null);
	});

	return (
		<div class="logs-pane">
			<Show
				when={s.canInspect()}
				fallback={
					<div class="evals-empty dim">Missing Inspect redexes permission</div>
				}
			>
				<Show
					when={activeRunId()}
					fallback={
						<div class="evals-empty dim">Select an eval to view logs</div>
					}
				>
					{(rid) => (
						<EvalLogViewer
							scriptId={scriptId()}
							runId={rid()}
							canStop={s.canManage()}
						/>
					)}
				</Show>
			</Show>
		</div>
	);
};

export { LogsPane as EvalsLogsPane };

const EvalLogViewer = (props: {
	scriptId: string;
	runId: string;
	canStop: boolean;
}) => {
	const api = useApi();

	const [logResource] = createResource(
		() => (props.runId ? ([props.scriptId, props.runId] as const) : undefined),
		([sid, rid]) => api.redexLogs.ensureListed(sid, rid),
	);

	const runInfo = api.redexEvals.use(() =>
		props.runId ? `${props.scriptId}:${props.runId}` : undefined,
	);

	createEffect(() => {
		const sid = props.scriptId;
		const rid = props.runId;
		const info = runInfo();
		if (!sid || !rid || !info) return;
		void info.started_at;
		void info.result;

		api.redexLogs.list(sid, rid).catch(() => {});

		if (!info.result) {
			const timer = setInterval(() => {
				api.redexLogs.list(sid, rid).catch(() => {});
			}, 2000);
			onCleanup(() => clearInterval(timer));
		}
	});

	const [enabledLevels, setEnabledLevels] = createSignal(
		new Set(defaultLogLevels),
	);
	const [expandedEntry, setExpandedEntry] = createSignal<number | null>(null);
	const [isTimeRelative, setIsTimeRelative] = createSignal(false);

	createEffect(() => {
		props.runId;
		setExpandedEntry(null);
	});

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
	const timeTooltip = createTooltip({
		tip: () => "Toggle relative / elapsed timestamps",
	});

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
		const filtered = api.redexLogs
			.getLogsForEval(props.runId)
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
		if (!props.runId) return;
		await api.redexEvals.stop(props.scriptId, props.runId);
		api.redexEvals.fetch(`${props.scriptId}:${props.runId}`).catch(() => {});
		api.redexLogs.list(props.scriptId, props.runId).catch(() => {});
	};

	const formatAttrsSummary = (attrs?: Record<string, unknown>) => {
		if (!attrs) return "";
		return Object.entries(attrs)
			.map(([key, val]) => {
				let valStr = String(val);
				if (valStr.length > 20) {
					valStr = `${valStr.substring(0, 17)}...`;
				}
				return `${key}=${valStr}`;
			})
			.join(" ");
	};

	const ts = createMemo(() => {
		const created = runInfo()?.created_at;
		return created ? getDate(created) : new Date();
	});

	return (
		<div class="eval-logs">
			<Show when={logResource.loading}>
				<div class="evals-empty dim">Loading logs…</div>
			</Show>
			<Show when={logResource.error}>
				<div class="evals-empty">Error: {String(logResource.error)}</div>
			</Show>
			<Show when={!logResource.loading && !logResource.error}>
				<div class="logs-toolbar">
					<Show when={runInfo()}>
						{(run) => (
							<div class="top">
								<span class="status" data-status={evalDisplayState(run())}>
									{evalDisplayState(run())}
								</span>
								<Show when={props.canStop && !run().result}>
									<button type="button" class="button" onClick={handleStop}>
										Stop
									</button>
								</Show>
							</div>
						)}
					</Show>
					<menu class="logs-controls">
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
									<Icon src={icRestore1} alt="" color="currentColor" />
								</button>
							</Show>
						</div>
						<button
							type="button"
							class="menu-button time-button"
							ref={timeTooltip.content}
							onClick={() => setIsTimeRelative((a) => !a)}
						>
							{isTimeRelative() ? "relative" : "elapsed"}
						</button>
					</menu>
				</div>
				<ul role="log">
					<For
						each={filteredLogs()}
						fallback={<li class="eval-logs-empty dim">No log entries</li>}
					>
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
