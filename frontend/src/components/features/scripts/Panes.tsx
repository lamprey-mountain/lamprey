import { debounce } from "@solid-primitives/scheduled";
import type { ChangeFile, DocumentContent, RepoFile } from "sdk";
import {
	createEffect,
	createMemo,
	createSignal,
	type JSX,
	Match,
	on,
	onCleanup,
	Show,
	Switch,
} from "solid-js";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { createTooltip } from "@/atoms/Tooltip";
import { getGetUrl } from "@/media/util";
import { icCheck, icCopy, icExternal1, icReload } from "@/utils/icons";
import { BookmarkBar } from "./BookmarkBar";
import { type ScriptPane, useScript } from "./context";
import { DeployInputsPane } from "./DeployInputsPane";
import { EvalsPane, LogsPane } from "./EvalsLogsPane";
import { FileTree } from "./FileTree";
import { HistoryPane } from "./HistoryPane";
import { LazyCodeEditor, LazyReadOnlyCodeViewer } from "./LazyEditor";
import { useHttpUrl } from "./useHttpUrl";

export {
	DeployInputsPane,
	DeployInputsPane as ScriptInputs,
	EvalsPane,
	HistoryPane,
	LogsPane,
	LogsPane as RunLogs,
	useHttpUrl,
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

	const script = () => api.redexes.cache.get(props.pane.data.script_id);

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

	const isHistory = () => s.isViewingHistory();

	const liveFiles = createMemo<RepoFile[]>(() => {
		const id = bookmarkId();
		return id ? (api.repos.files.get(id) ?? []) : [];
	});

	const historyFile = createMemo<ChangeFile | undefined>(() => {
		if (!isHistory()) return undefined;
		const detail = s.historyChange();
		if (!detail || detail.files.length === 0) return undefined;
		const data = props.pane.data;
		const paneFileId = data.type === "script_code" ? data.file_id : undefined;
		const targetId = s.activeFileId() ?? paneFileId ?? detail.entrypoint_id;
		if (targetId) {
			const exact = detail.files.find(
				(f) => f.id === targetId && f.content.type !== "Directory",
			);
			if (exact) return exact;
		}
		if (detail.entrypoint_id) {
			const entry = detail.files.find(
				(f) => f.id === detail.entrypoint_id && f.content.type !== "Directory",
			);
			if (entry) return entry;
		}
		return detail.files.find((f) => f.content.type !== "Directory");
	});

	const liveFile = createMemo<RepoFile | undefined>(() => {
		if (isHistory()) return undefined;
		const list = liveFiles();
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

	const file = () => (isHistory() ? historyFile() : liveFile());
	const isReadOnly = () =>
		isHistory() || !s.canEdit() || bookmark()?.state !== "Active";

	const [historyText, setHistoryText] = createSignal<string | null>(null);
	const [loadingHistoryText, setLoadingHistoryText] = createSignal(false);

	const extractText = (content: DocumentContent): string => {
		if (content.type === "Plain") return content.content;
		return JSON.stringify(content.components, null, 2);
	};

	let histContentSeq = 0;
	createEffect(
		on(
			() => ({
				hist: isHistory(),
				repoId: script()?.repo_id,
				changeId: s.selectedHistoryChangeId(),
				f: historyFile(),
			}),
			async ({ hist, repoId, changeId, f }) => {
				const seq = ++histContentSeq;
				setHistoryText(null);
				if (
					!hist ||
					!repoId ||
					!changeId ||
					!f ||
					f.content.type !== "Document"
				) {
					setLoadingHistoryText(false);
					return;
				}
				setLoadingHistoryText(true);
				try {
					const raw = await api.repos.getChangeFileContent(
						repoId,
						changeId,
						f.id,
					);
					if (seq !== histContentSeq || !raw) return;
					setHistoryText(extractText(raw));
				} finally {
					if (seq === histContentSeq) setLoadingHistoryText(false);
				}
			},
		),
	);

	const handleFlush = async () => {
		const scr = script();
		const bmId = bookmarkId();
		if (!scr || !bmId || isReadOnly()) return;
		try {
			await api.repos.flushBookmark(scr.repo_id, bmId, {});
		} catch (err) {
			console.error("Failed to commit bookmark:", err);
		}
	};

	createEffect(() => {
		props.setHeaderExtra(
			<div class="code-pane-header-extra">
				<Show when={file()}>
					{(f) => <span class="code-file-name">{f().name}</span>}
				</Show>
				<Show when={!isHistory() && isReadOnly()}>
					<span class="bookmark-state-badge">Read-only</span>
				</Show>
			</div>,
		);
	});

	onCleanup(() => {
		props.setHeaderExtra(null);
	});

	const liveDocumentId = () => {
		const f = liveFile();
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
							{isHistory()
								? s.historyLoading() || loadingHistoryText()
									? "Loading revision snapshot…"
									: "No viewable file in this revision."
								: "Select a file from the file tree to edit."}
						</div>
					}
				>
					<Match
						when={isHistory() && historyFile()?.content.type === "Document"}
					>
						<Show
							when={!s.historyLoading() && !loadingHistoryText()}
							fallback={
								<div class="script-code-empty dim">
									Loading revision snapshot…
								</div>
							}
						>
							<Show
								when={historyText() !== null}
								fallback={
									<div class="script-code-empty dim">
										Failed to load revision content.
									</div>
								}
							>
								<LazyReadOnlyCodeViewer
									content={historyText() ?? ""}
									fileName={historyFile()?.name}
								/>
							</Show>
						</Show>
					</Match>
					<Match when={liveDocumentId()}>
						{(docId) => (
							<Show when={docId()} keyed>
								{(id) => (
									<LazyCodeEditor
										documentId={id}
										readOnly={isReadOnly()}
										fileName={liveFile()?.name}
										onFlush={handleFlush}
										onDeploy={
											s.canDeploy() && !isHistory()
												? () => void s.deployActive({ reloadPreviews: true })
												: undefined
										}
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
													Binary / Media asset · {m().content_type} · {m().size}{" "}
													bytes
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

export const ScriptPreview = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
	setHeaderExtra: (el: JSX.Element) => void;
}) => {
	const api = useApi();
	const scriptId = () => props.pane.data.script_id;

	const script = api.redexes.use(() => scriptId());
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

	const copyUrl = async () => {
		const url = previewUrl();
		if (!url) return;
		try {
			await navigator.clipboard.writeText(url);
		} catch (err) {
			console.error("Failed to copy preview URL:", err);
			return;
		}
		if (url !== previewUrl()) return;
		setCopied(true);
		clearCopied();
	};

	const reload = () => {
		startLoading();
		reloadIcon?.getAnimations().forEach((animation) => animation.cancel());
		reloadIcon?.animate(
			[{ transform: "rotate(0deg)" }, { transform: "rotate(-360deg)" }],
			{ duration: 400, easing: "cubic-bezier(.23,.47,.39,1.1)" },
		);
		setReloadKey((key) => key + 1);
	};

	const s = useScript();
	createEffect(
		on(
			() => s.previewReloadSeq(),
			(seq, prev) => {
				if (prev === undefined || seq === prev) return;
				if (previewUrl()) reload();
			},
		),
	);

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
						/>
					</Show>
				)}
			</Show>
		</div>
	);
};
