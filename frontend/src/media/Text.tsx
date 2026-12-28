import { debounce } from "@solid-primitives/scheduled";
import {
	createEffect,
	createResource,
	createSignal,
	For,
	Show,
} from "solid-js";
import { Markdown } from "@/atoms/Markdown";
import { useMessageTabbable } from "@/contexts/message-focus";
import { useOptionalChannel } from "@/contexts/mod.tsx";
import { useModals } from "@/contexts/modal";
import { flags } from "@/lib/flags";
import { formatBytes, getUrl, type MediaProps } from "./util.tsx";

// 16KiB
const MAX_PREVIEW_SIZE = 16384;

export const TextView = (props: MediaProps) => {
	const tabbable = useMessageTabbable();

	const isHtml = () =>
		props.media.filename.endsWith(".html") ||
		props.media.filename.endsWith(".htm") ||
		props.media.filename.endsWith(".svg") ||
		props.media.content_type.includes("text/html") ||
		props.media.content_type.includes("image/svg+xml");

	const isMarkdown = () =>
		!isHtml() &&
		(/\.(?:md|markdown|mdown|mkd)$/i.test(props.media.filename) ||
			/^text\/(?:x-)?markdown(?:;|$)/i.test(props.media.content_type));
	const [rendered, setRendered] = createSignal(false);
	const renderMarkdown = () => isMarkdown() && rendered();

	const isRust = () =>
		props.media.filename.endsWith(".rs") ||
		props.media.content_type.includes("rust");

	const [collapsed, setCollapsed] = createSignal(!(props.expanded ?? false));
	const [copied, setCopied] = createSignal(false);
	const [preview, setPreview] = createSignal(false);
	const [fetchFull, setFetchFull] = createSignal(false);

	const [text] = createResource(
		() => ({ media: props.media, full: fetchFull() }),
		async ({ media, full }) => {
			const headers: Record<string, string> = {};
			if (!full && media.size > MAX_PREVIEW_SIZE) {
				headers.Range = `bytes=0-${MAX_PREVIEW_SIZE - 1}`;
			}
			const req = await fetch(getUrl(media), { headers });
			if (!req.ok) throw req.statusText;
			// Some file hosts ignore Range. Never pass a whole large document
			// to the markdown parser just because the user toggled render.
			if (!full && media.size > MAX_PREVIEW_SIZE) {
				const blob = (await req.blob()).slice(0, MAX_PREVIEW_SIZE);
				return new TextDecoder().decode(await blob.arrayBuffer(), {
					stream: true,
				});
			}
			return await req.text();
		},
	);

	const unsetCopied = debounce(() => setCopied(false), 1000);

	const getFullText = async () => {
		let t = text();
		if (props.media.size > MAX_PREVIEW_SIZE && (!fetchFull() || text.loading)) {
			// Copy the complete source without replacing the preview.
			const req = await fetch(getUrl(props.media));
			if (!req.ok) {
				return null;
			}
			t = await req.text();
		}
		return t;
	};

	const copy = async () => {
		const t = await getFullText();

		if (t) {
			setCopied(true);
			navigator.clipboard.writeText(t);
			unsetCopied();
		} else {
			const [, modalCtl] = useModals();
			modalCtl.alert("file not loaded yet");
		}
	};

	const openPlayground = async () => {
		const t = await getFullText();
		if (t) {
			const url = `https://play.rust-lang.org/?version=stable&mode=debug&edition=2021&code=${encodeURIComponent(
				t,
			)}`;
			window.open(url, "_blank");
		} else {
			const [, modalCtl] = useModals();
			modalCtl.alert("file not loaded yet");
		}
	};

	let highlightEl!: HTMLPreElement;

	function highlight() {
		text();
		if (preview() || renderMarkdown()) return;
		if (!highlightEl) return;
		import("highlight.js").then(({ default: hljs }) => {
			// HACK: determine file type via extension
			// HACK: retain line numbers
			for (const el of Array.from(highlightEl.children)) {
				const cell = el as HTMLElement;
				delete cell.dataset.highlighted;
				cell.classList.add(
					`language-${props.media.filename.match(/\.([a-z0-9]+)$/)?.[1]}`,
				);
				hljs.highlightElement(cell);
			}
		});
	}

	createEffect(highlight);

	createEffect(() => {
		if (preview()) {
			setFetchFull(true);
		}
	});

	const [ch, updateCh] = useOptionalChannel();
	const openInSidebar = () => {
		if (!ch) return;
		const isOpen = ch.sidebar_media?.id === props.media.id;

		// HACK: close media sidebar first, otherwise updateCh seems to try to merge the media objects
		// i should probably pass sidebar_media_id instead and fetch media from api
		updateCh("sidebar_media", undefined);
		if (!isOpen) {
			updateCh("sidebar_media", props.media);
		}
	};

	return (
		<div class="media-text code-block-container">
			<div class="code-block-header">
				<div class="file-info">
					<a
						class="filename"
						download={props.media.filename}
						href={getUrl(props.media)}
						tabIndex={tabbable() ? 0 : -1}
					>
						{props.media.filename}
					</a>
					<span class="dim">{formatBytes(props.media.size)}</span>
				</div>
				<div class="actions">
					<Show when={isHtml() && flags.has("markdown_html_preview")}>
						<button
							type="button"
							class="button"
							onClick={() => setPreview(!preview())}
						>
							{preview() ? "code" : "preview"}
						</button>
					</Show>
					<Show when={isRust() && flags.has("markdown_rust_playground")}>
						<button type="button" class="button" onClick={openPlayground}>
							play
						</button>
					</Show>
					<Show when={isMarkdown()}>
						<button
							type="button"
							class="button"
							tabIndex={tabbable() ? 0 : -1}
							onClick={() => setRendered((r) => !r)}
						>
							{renderMarkdown() ? "source" : "render"}
						</button>
					</Show>
					<button type="button" class="copy" onClick={copy}>
						{copied() ? "copied!" : "copy"}
					</button>
					<Show when={flags.has("media_sidebar")}>
						<button type="button" class="button" onClick={openInSidebar}>
							sidebar
						</button>
					</Show>
				</div>
			</div>
			<div class="wrap" classList={{ collapsed: collapsed() }}>
				<Show
					when={preview()}
					fallback={
						<Show
							when={renderMarkdown()}
							fallback={
								<pre classList={{ numbered: !isMarkdown() }} ref={highlightEl}>
									<For each={text()?.split("\n")}>
										{(l, i) => <code data-line-number={i() + 1}>{`${l}\n`}</code>}
									</For>
								</pre>
							}
						>
							<Markdown
								class="file-markdown"
								content={text() ?? ""}
								linksUntabbable={collapsed() || !tabbable()}
							/>
						</Show>
					}
				>
					<div class="html-preview">
						<iframe srcdoc={text()} sandbox="allow-scripts" />
					</div>
				</Show>
				<Show when={!preview()}>
					<button
						type="button"
						class="expand-btn"
						onClick={() => setCollapsed((c) => !c)}
					>
						{collapsed() ? "expand" : "collapse"}
					</button>
				</Show>
				<Show when={!fetchFull() && props.media.size > MAX_PREVIEW_SIZE}>
					<div class="warn-truncated">
						Preview limited to {formatBytes(MAX_PREVIEW_SIZE)}. Download the file for the rest.
					</div>
				</Show>
			</div>
		</div>
	);
};
