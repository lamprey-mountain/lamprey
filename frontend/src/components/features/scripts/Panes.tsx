import { debounce } from "@solid-primitives/scheduled";
import type { RepoFile } from "sdk";
import {
	createEffect,
	createMemo,
	createSignal,
	type JSX,
	Match,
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
import { LazyCodeEditor } from "./LazyEditor";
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
