import type { Channel } from "sdk";
import {
	createContext,
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSX,
	Match,
	type ParentProps,
	Show,
	Switch,
	useContext,
} from "solid-js";
import { Dynamic } from "solid-js/web";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { UnicodeEmoji } from "@/atoms/UnicodeEmoji";
import { ChannelIcon } from "@/avatar/ChannelIcon";
import { useMenu, useUserPopout } from "@/contexts/mod";
import { useNavigate } from "@/contexts/router";
import { getEmojiHex } from "@/lib/emoji";
import { flags } from "@/lib/flags";
import { parseMarkdown, parserResource } from "@/lib/markdown";
import type {
	MentionData,
	SerializedBlock,
	SerializedInline,
} from "@/lib/markdown/ast";
import { getEmojiUrl } from "@/media/util";
import { PUA_REGEX } from "@/utils/diff";

// --- Context ---

const MarkdownContext = createContext<{
	channel?: Channel;
	allowDiffTags?: boolean;
	allowMarkTags?: boolean;
	linksUntabbable?: boolean;
}>();

// --- Components ---

function UserMention(props: { id: string }) {
	const ctx = useContext(MarkdownContext);
	const api = useApi();
	const { userView, setUserView } = useUserPopout();
	const user = api.users.use(() => props.id);
	const roomId = () => ctx?.channel?.room_id ?? "";
	const member = api.roomMembers.useMember(roomId, () => props.id);
	const nickname = () => {
		// Mentions can outlive a membership. Fall back to the global name.
		if (!roomId() || member.error || member.loading) return;
		return member()?.override_name;
	};

	return (
		<span
			class="mention mention-user"
			data-user-id={props.id}
			data-channel-id={ctx?.channel?.id}
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				const currentTarget = e.currentTarget as HTMLElement;
				if (userView()?.ref === currentTarget) {
					setUserView(null);
				} else {
					setUserView({
						user_id: props.id,
						room_id: ctx?.channel?.room_id ?? undefined,
						channel_id: ctx?.channel?.id,
						ref: currentTarget,
						source: "message",
					});
				}
			}}
		>
			@{nickname() ?? (user.error ? undefined : user()?.name) ?? "unknown user"}
		</span>
	);
}

function RoleMention(props: { id: string }) {
	const ctx = useContext(MarkdownContext);
	const api = useApi();
	const { setMenu } = useMenu();
	const room_id = () => ctx?.channel?.room_id ?? "";
	const role = api.roles.useRole(room_id, () => props.id);

	return (
		<span
			class="mention mention-role menu-role"
			data-role-id={props.id}
			onContextMenu={(e) => {
				e.preventDefault();
				e.stopPropagation();
				setMenu({
					x: e.clientX,
					y: e.clientY,
					type: "role",
					role_id: props.id,
					room_id: ctx?.channel?.room_id ?? role()?.room_id,
				});
			}}
		>
			@{role()?.name ?? "..."}
		</span>
	);
}

export function ChannelMention(props: { id: string }) {
	const { t } = useCtx();
	const api = useApi();
	const navigate = useNavigate();
	const resource = api.channels.use(() => props.id);
	const channel = () => (resource.error ? undefined : resource());

	return (
		<span
			class="mention mention-channel menu-channel"
			data-channel-id={props.id}
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				navigate(`/channel/${props.id}`);
			}}
		>
			<Show when={channel()} fallback={t("channel_mention.prefix")}>
				{(ch) => <ChannelIcon channel={ch()} />}
			</Show>
			{channel()?.name ?? t("channel_mention.unknown")}
		</span>
	);
}

function EveryoneMention() {
	return (
		<span
			class="mention mention-everyone"
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				// TODO: do something on click?
			}}
		>
			@everyone
		</span>
	);
}

function CustomEmoji(props: { id: string; name: string; animated?: boolean }) {
	const ctx = useCtx();
	const { setMenu } = useMenu();
	return (
		<span
			class="emoji-trigger"
			onMouseDown={(e) => e.preventDefault()}
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				ctx.setPopout({
					id: "custom-emoji-info",
					ref: e.currentTarget,
					props: {
						type: "custom",
						emoji_id: props.id,
						emoji_name: props.name,
						emoji_animated: props.animated ?? false,
					},
					placement: "right-start",
				});
			}}
			onContextMenu={(e) => {
				e.preventDefault();
				e.stopPropagation();
				setMenu({
					x: e.clientX,
					y: e.clientY,
					type: "emoji",
					key: `c:${props.id}`,
					id: props.id,
					name: props.name,
					animated: props.animated,
				});
			}}
		>
			<img
				class="emoji custom-emoji menu-emoji"
				data-emoji-id={props.id}
				src={getEmojiUrl(props.id)}
				alt={`:${props.name}:`}
				title={`:${props.name}:`}
				draggable={false}
			/>
		</span>
	);
}

function Spoiler(props: { children: SerializedInline[] }) {
	const [shown, setShown] = createSignal(false);
	return (
		<span
			class="spoiler"
			classList={{ shown: shown() }}
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				setShown(!shown());
			}}
		>
			<For each={props.children}>
				{(child) => <RenderInline inline={child} />}
			</For>
		</span>
	);
}

export function CodeBlock(props: {
	text: string;
	lang?: string | null;
	name?: string;
}) {
	let ref!: HTMLElement;

	const [copied, setCopied] = createSignal(false);
	const [preview, setPreview] = createSignal(false);

	createEffect(() => {
		if (!preview() && ref) {
			import("highlight.js").then(({ default: hljs }) => {
				if (ref) {
					delete ref.dataset.highlighted;
					hljs.highlightElement(ref);
				}
			});
		}
	});

	const copy = () => {
		navigator.clipboard.writeText(props.text);
		setCopied(true);
		setTimeout(() => setCopied(false), 2000);
	};

	const isHtml = () =>
		props.lang === "html" ||
		props.lang === "htm" ||
		props.lang === "xml" ||
		props.lang === "svg";

	const isRust = () => props.lang === "rust" || props.lang === "rs";

	const openPlayground = () => {
		const url = `https://play.rust-lang.org/?version=stable&mode=debug&edition=2021&code=${encodeURIComponent(
			props.text,
		)}`;
		window.open(url, "_blank");
	};

	return (
		<Show
			when={flags.has("markdown_code_components")}
			fallback={
				<pre>
					<code ref={ref} class={props.lang ? `language-${props.lang}` : ""}>
						{props.text}
					</code>
				</pre>
			}
		>
			<div class="code-block-container">
				<div class="code-block-header">
					<div class="metadata">
						<span class="lang">{props.lang ?? "text"}</span>
						<Show when={props.name}>
							{(name) => (
								<>
									{" "}
									&bull; <span class="name">{name()}</span>
								</>
							)}
						</Show>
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
						<button type="button" class="button" onClick={copy}>
							{copied() ? "copied" : "copy"}
						</button>
					</div>
				</div>
				<Show
					when={preview()}
					fallback={
						<pre>
							<code
								ref={ref}
								class={props.lang ? `language-${props.lang}` : ""}
							>
								{props.text}
							</code>
						</pre>
					}
				>
					<div class="html-preview">
						<iframe srcdoc={props.text} sandbox="allow-scripts" />
					</div>
				</Show>
			</div>
		</Show>
	);
}

function Text(props: { text: string }) {
	const ctx = useContext(MarkdownContext);

	// see ../utils/diff.ts
	const escape = (html: string) => {
		let escaped = html
			.replace(/&/g, "&amp;")
			.replace(/</g, "&lt;")
			.replace(/>/g, "&gt;")
			.replace(/"/g, "&quot;")
			.replace(/'/g, "&#39;");

		// HACK: if either of these are set, the caller probably didn't sanitize the text
		// TODO(?): maybe i should make this a part of the markdown parser?
		if (!ctx?.allowDiffTags && !ctx?.allowMarkTags) {
			escaped = escaped.replace(PUA_REGEX, "");
		} else {
			if (ctx?.allowDiffTags) {
				escaped = escaped
					.replace(/\uE000/g, "<ins>")
					.replace(/\uE001/g, "</ins>")
					.replace(/\uE002/g, "<del>")
					.replace(/\uE003/g, "</del>");
			}

			if (ctx?.allowMarkTags) {
				escaped = escaped
					.replace(/\uE004/g, "<mark>")
					.replace(/\uE005/g, "</mark>");
			}
		}

		return escaped;
	};

	const frag = createMemo(() => {
		const tpl = document.createElement("template");
		tpl.innerHTML = escape(props.text);
		return tpl.content;
	});

	return <>{frag()}</>;
}

function Code(props: { children: SerializedInline[] }) {
	// TODO: make typescript happy
	// TODO: support more color formats (rgb(a), oklch, etc...)
	const color = createMemo(() => {
		const allText = props.children.every((i) => i.type === "Text");
		if (!allText) return;

		const text = props.children.map((i) => (i as any).content).join("");
		if (!/^#[a-f0-9]+$/i.test(text)) return;
		return text;
	});

	return (
		<code>
			<Show when={flags.has("code_color_preview") && color()}>
				{(color) => (
					<div class="color-preview" style={{ "--color": color() }}></div>
				)}
			</Show>
			<For each={props.children}>
				{(child) => <RenderInline inline={child} />}
			</For>
		</code>
	);
}

// --- Renderers ---

function RenderBlock(props: { block: SerializedBlock }) {
	return (
		<Switch>
			<Match when={props.block.type === "Header" && props.block}>
				{(b) => (
					<Dynamic component={`h${b().level}`}>
						<For each={b().children}>
							{(child) => <RenderInline inline={child} />}
						</For>
					</Dynamic>
				)}
			</Match>
			<Match when={props.block.type === "Paragraph" && props.block}>
				{(b) => (
					<p>
						<For each={b().children}>
							{(child) => <RenderInline inline={child} />}
						</For>
					</p>
				)}
			</Match>
			<Match when={props.block.type === "Blockquote" && props.block}>
				{(b) => (
					<blockquote>
						<For each={b().children}>
							{(child) => <RenderBlock block={child} />}
						</For>
					</blockquote>
				)}
			</Match>
			<Match when={props.block.type === "Codeblock" && props.block}>
				{(b) => <CodeBlock text={b().content} lang={b().language} />}
			</Match>
			<Match when={props.block.type === "ListOrdered" && props.block}>
				{(b) => (
					<ol>
						<For each={b().items}>
							{(item) => (
								<li>
									<For each={item.children}>
										{(child) => <RenderInline inline={child} />}
									</For>
								</li>
							)}
						</For>
					</ol>
				)}
			</Match>
			<Match when={props.block.type === "ListUnordered" && props.block}>
				{(b) => (
					<ul>
						<For each={b().items}>
							{(item) => (
								<li>
									<For each={item.children}>
										{(child) => <RenderInline inline={child} />}
									</For>
								</li>
							)}
						</For>
					</ul>
				)}
			</Match>
			<Match when={props.block.type === "Table" && props.block}>
				{(b) => {
					const rows = () => b().rows.length;
					const columns = () => (b().header ?? b().rows[0]).length;
					const summary = () => `Table (${rows()} rows, ${columns()} columns)`;

					return (
						<table
							style={{
								"--rows": rows(),
								"--columns": columns(),
								"--summary": `"${summary()}"`,
							}}
						>
							<thead>
								<tr>
									<For each={b().header}>
										{(cell) => (
											<th>
												<For each={cell}>
													{(inline) => <RenderInline inline={inline} />}
												</For>
											</th>
										)}
									</For>
								</tr>
							</thead>
							<tbody>
								<For each={b().rows}>
									{(row) => (
										<tr>
											<For each={row}>
												{(cell) => (
													<td>
														<For each={cell}>
															{(inline) => <RenderInline inline={inline} />}
														</For>
													</td>
												)}
											</For>
										</tr>
									)}
								</For>
							</tbody>
						</table>
					);
				}}
			</Match>
		</Switch>
	);
}

const matchMention = <T extends MentionData["type"]>(
	m: MentionData,
	t: T,
): (MentionData & { type: T }) | null => {
	return m.type === t ? (m as MentionData & { type: T }) : null;
};

function RenderInline(props: { inline: SerializedInline }) {
	const ctx = useCtx();
	const md = useContext(MarkdownContext);
	const { setMenu } = useMenu();
	return (
		<Switch>
			<Match when={props.inline.type === "Strong" && props.inline}>
				{(i) => (
					<strong>
						<For each={i().children}>
							{(child) => <RenderInline inline={child} />}
						</For>
					</strong>
				)}
			</Match>
			<Match when={props.inline.type === "Emphasis" && props.inline}>
				{(i) => (
					<em>
						<For each={i().children}>
							{(child) => <RenderInline inline={child} />}
						</For>
					</em>
				)}
			</Match>
			<Match when={props.inline.type === "Strikethrough" && props.inline}>
				{(i) => (
					<s>
						<For each={i().children}>
							{(child) => <RenderInline inline={child} />}
						</For>
					</s>
				)}
			</Match>
			<Match when={props.inline.type === "Link" && props.inline}>
				{(i) => (
					<a
						href={i().href}
						target="_blank"
						rel="noopener noreferrer nofollow ugc"
						tabIndex={md?.linksUntabbable ? -1 : undefined}
					>
						<Show when={i().children.length} fallback={i().href}>
							<For each={i().children}>
								{(child) => <RenderInline inline={child} />}
							</For>
						</Show>
					</a>
				)}
			</Match>
			<Match when={props.inline.type === "Spoiler" && props.inline}>
				{(i) => <Spoiler children={i().children} />}
			</Match>
			<Match when={props.inline.type === "Code" && props.inline}>
				{(i) => <Code children={i().children} />}
			</Match>
			<Match when={props.inline.type === "Text" && props.inline}>
				{(i) => <Text text={i().content} />}
			</Match>
			<Match when={props.inline.type === "Mention" && props.inline}>
				{(i) => (
					<Switch>
						<Match when={matchMention(i().mention, "User")}>
							{(m) => <UserMention id={m().id} />}
						</Match>
						<Match when={matchMention(i().mention, "Role")}>
							{(m) => <RoleMention id={m().id} />}
						</Match>
						<Match when={matchMention(i().mention, "Channel")}>
							{(m) => <ChannelMention id={m().id} />}
						</Match>
						<Match when={matchMention(i().mention, "Everyone")}>
							{(_) => <EveryoneMention />}
						</Match>
					</Switch>
				)}
			</Match>
			<Match when={props.inline.type === "CustomEmoji" && props.inline}>
				{(i) => (
					<CustomEmoji id={i().id} name={i().name} animated={i().animated} />
				)}
			</Match>
			<Match when={props.inline.type === "UnicodeEmoji" && props.inline}>
				{(i) => (
					<UnicodeEmoji
						hex={getEmojiHex(i().content)}
						onClick={(e) => {
							e.stopPropagation();
							e.preventDefault();
							const target = e.currentTarget;
							if (!(target instanceof HTMLElement)) return;
							ctx.setPopout({
								id: "custom-emoji-info",
								ref: target,
								props: {
									type: "unicode",
									char: i().content,
									hex: getEmojiHex(i().content),
								},
								placement: "right-start",
							});
						}}
						onContextMenu={(e) => {
							e.preventDefault();
							e.stopPropagation();
							setMenu({
								x: e.clientX,
								y: e.clientY,
								type: "emoji",
								key: `t:${i().content}`,
								content: i().content,
							});
						}}
					/>
				)}
			</Match>
		</Switch>
	);
}

// --- Exported Component ---

export type MarkdownProps = {
	content: string;
	channel_id?: string;
	inline?: boolean;
	kindaInline?: boolean;
	class?: string;
	classList?: { [k: string]: boolean | undefined };
	allowDiffFormatting?: boolean;
	allowMarkFormatting?: boolean;
	/** keep links out of the tab order (eg. for message previews) */
	linksUntabbable?: boolean;
	tabIndex?: number;
	onKeyDown?: JSX.EventHandlerUnion<HTMLElement, KeyboardEvent>;
	ref?: HTMLElement | ((el: HTMLElement) => void);
};

export const Markdown = (props: ParentProps<MarkdownProps>) => {
	const api = useApi();
	const channel = api.channels.use(() => props.channel_id);

	const ast = createMemo(() => {
		const p = parserResource();
		if (!p || !props.content) return null;
		return parseMarkdown(p, props.content);
	});

	// TODO: use Suspense here?
	return (
		<MarkdownContext.Provider
			value={{
				get channel() {
					return channel();
				},
				allowDiffTags: props.allowDiffFormatting,
				allowMarkTags: props.allowMarkFormatting,
				linksUntabbable: props.linksUntabbable,
			}}
		>
			<Show when={ast()}>
				<Dynamic
					component={props.inline ? "span" : "div"}
					class={`markdown ${props.class ?? ""}`}
					classList={props.classList}
					tabIndex={props.tabIndex}
					onKeyDown={props.onKeyDown}
					ref={props.ref as any}
				>
					<For each={ast()?.blocks}>
						{(block) => <RenderBlock block={block} />}
					</For>
					{props.children}
				</Dynamic>
			</Show>
		</MarkdownContext.Provider>
	);
};
