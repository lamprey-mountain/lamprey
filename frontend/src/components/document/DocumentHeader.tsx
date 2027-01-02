import { TextSelection } from "prosemirror-state";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	Match,
	Show,
	Switch,
} from "solid-js";
import { useChannels, useRepos } from "@/api";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import {
	BookmarkSwitcher,
	MenubarItem,
} from "@/components/shared/BookmarkSwitcher";
import { ChannelIcon } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser";
import { useMenu } from "@/contexts/menu";
import { useChannel, useModals } from "@/contexts/mod";
import { useNavigate } from "@/contexts/router";
import { usePermissions } from "@/hooks/usePermissions";
import { flags } from "@/lib/flags";
import type { ChannelT } from "@/types";
import type { TocHeading } from "@/types/chat";
import { channelDisplayName } from "@/utils/channel";
import {
	icComments,
	icEdit,
	icFormatBold,
	icFormatCode,
	icFormatItalic,
	icFormatStrikethrough,
	icFormatUrl,
	icMembers,
	icMore,
	icTableOfContents,
	icThread,
	icX1 as icX,
} from "@/utils/icons";
import {
	buildTextAndSegments,
	toDocPos,
} from "../features/editor/markdown-highlight-plugin";
import { useDocument } from "./context";
import { exportAsHtml, exportAsMarkdown, generateFilename } from "./export";

export type DocumentHeaderProps = {
	channel: ChannelT;
	onClose?: () => void;
};

export const DocumentHeader = (props: DocumentHeaderProps) => {
	const ctx = useCtx();
	const doc = useDocument();
	const [, modalCtl] = useModals();
	const { menu, setMenu } = useMenu();
	const nav = useNavigate();
	const [ch, setCh] = useChannel()!;

	const channels = useChannels();
	const repos = useRepos();
	const currentBookmark = createMemo(() =>
		repos.bookmarks.get(doc.bookmarkId()),
	);
	const currentUser = useCurrentUser();
	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id,
		() => props.channel.room_id ?? undefined,
		() => props.channel.id,
	);
	const [editingName, setEditingName] = createSignal<string>();
	const [isSavingName, setIsSavingName] = createSignal(false);
	let nameInputRef!: HTMLInputElement;

	const canEditName = () => hasPermission("ChannelManage");

	const startEditingName = () => {
		if (!canEditName() || editingName() !== undefined) return;
		setEditingName(channelDisplayName(props.channel));
		setTimeout(() => nameInputRef.focus());
	};

	const saveName = async () => {
		const newName = editingName()?.trim();
		if (newName && newName !== channelDisplayName(props.channel)) {
			setIsSavingName(true);
			try {
				await channels.update(props.channel.id, { name: newName });
			} finally {
				queueMicrotask(() => {
					setIsSavingName(false);
					setEditingName(undefined);
				});
			}
		} else {
			setEditingName(undefined);
		}
	};

	const handleNameKeyDown = (e: KeyboardEvent) => {
		if (e.key === "Enter") {
			e.preventDefault();
			e.stopPropagation();
			saveName();
		} else if (e.key === "Escape") {
			setEditingName(undefined);
		}
	};

	const nameField = () => (
		<div
			class="name"
			classList={{
				editable: canEditName(),
				editing: editingName() !== undefined,
			}}
			tabindex="0"
			onClick={startEditingName}
			onKeyDown={(e) => {
				if (e.key === "Enter") {
					e.preventDefault();
					startEditingName();
				}
			}}
		>
			<Switch>
				<Match when={isSavingName()}>
					<h3 class="name-text local">{editingName()}</h3>
				</Match>
				<Match when={editingName() !== undefined}>
					<input
						ref={nameInputRef}
						placeholder="awesome-document"
						class="name-input"
						type="text"
						value={editingName()}
						onInput={(e) => setEditingName(e.currentTarget.value)}
						onBlur={saveName}
						onKeyDown={handleNameKeyDown}
					/>
				</Match>
				<Match when={true}>
					<h3 class="name-text">{channelDisplayName(props.channel)}</h3>
				</Match>
			</Switch>
		</div>
	);

	const toggleMembers = () => {
		const c = ctx.preferences();
		ctx.setPreferences({
			...c,
			frontend: {
				...c.frontend,
				showMembers: !(c.frontend.showMembers ?? true),
			},
		});
	};

	const toggleHistory = () => {
		setCh("history_view", !ch.history_view);
	};

	const applyFormat = (wrap: string) => {
		const view = doc.editor();
		if (!view) return;

		const { from, to } = view.state.selection;
		if (from === to) return;

		const len = wrap.length;
		const tr = view.state.tr;

		const textBefore = tr.doc.textBetween(from - len, from);
		const textAfter = tr.doc.textBetween(to, to + len);
		const isWrapped = textBefore === wrap && textAfter === wrap;

		if (isWrapped) {
			tr.delete(to, to + len);
			tr.delete(from - len, from);
		} else {
			tr.insertText(wrap, to);
			tr.insertText(wrap, from);
			tr.setSelection(TextSelection.create(tr.doc, from + len, to + len));
		}

		view.dispatch(tr);
		view.focus();
	};

	const openLinkModal = () => {
		const view = doc.editor();
		if (view) {
			modalCtl.open({ type: "link", editor: view });
		}
	};

	const handleExportMarkdown = () => {
		const view = doc.editor();
		if (!view) return;
		const filename = generateFilename(channelDisplayName(props.channel), "md");
		exportAsMarkdown(view, filename);
	};

	const handleExportHtml = () => {
		const view = doc.editor();
		if (!view) return;
		const filename = generateFilename(
			channelDisplayName(props.channel),
			"html",
		);
		exportAsHtml(view, filename, channelDisplayName(props.channel));
	};

	const suggestedRenames = [
		"fix/typos",
		"feature/content-update",
		"docs/clarification",
		"refactor/intro",
	];

	const showMembers = () =>
		flags.has("room_member_list") &&
		ctx.preferences().frontend.showMembers !== false;

	// TODO: make threadTooltip and tocTooltip also say "Show"/"Hide" instead of "Toggle"
	// TODO: port membersTooltip to ChatHeader
	const tocTooltip = createTooltip({ tip: () => "Toggle table of contents" });
	const commentsTooltip = createTooltip({ tip: () => "View comments" });
	const chatThreadId = () => currentBookmark()?.thread_id ?? props.channel.id;
	const isChatOpen = () => ch.thread_chat_sidebar_thread_id === chatThreadId();

	// keep the bookmark chat in sync when switching bookmarks
	let lastChatThreadId = chatThreadId();
	createEffect(() => {
		const nextThreadId = chatThreadId();
		if (nextThreadId === lastChatThreadId) return;
		const previousThreadId = lastChatThreadId;
		lastChatThreadId = nextThreadId;
		if (ch.thread_chat_sidebar_thread_id === previousThreadId) {
			setCh("thread_chat_sidebar_thread_id", nextThreadId);
		}
	});

	const threadTooltip = createTooltip({
		tip: () => (isChatOpen() ? "Hide chat" : "Show chat"),
	});
	const membersTooltip = createTooltip({
		tip: () => (showMembers() ? "Hide members" : "Show members"),
	});

	const scrollToHeading = (heading: TocHeading) => {
		const view = doc.editor();
		if (!view) return;

		const { segments } = buildTextAndSegments(view.state);
		const pos = toDocPos(heading.span.start, segments);
		const { node } = view.domAtPos(pos);
		const el =
			node instanceof Element ? node : (node.parentElement as Element | null);

		// FIXME: header nodes are part of the one big <p></p> and not separate elements
		el?.scrollIntoView({ behavior: "smooth", block: "start" });
		ctx.setDocumentTocView(null);
	};

	const openChannelMenu = (e: MouseEvent) => {
		e.preventDefault();
		e.stopPropagation();

		const current = menu();
		if (current?.type === "channel" && current.channel_id === props.channel.id) {
			setMenu(null);
			return;
		}

		const target = e.currentTarget;
		if (!(target instanceof HTMLElement)) return;

		const rect = target.getBoundingClientRect();
		queueMicrotask(() => {
			setMenu({
				x: rect.left,
				y: rect.bottom,
				type: "channel",
				channel_id: props.channel.id,
			});
		});
	};

	if (props.onClose) {
		return (
			<header class="document-header chat-header">
				<div class="channel-icon">
					<ChannelIcon channel={props.channel} />
				</div>
				{nameField()}
				<BookmarkSwitcher
					repoId={doc.repoId()}
					bookmarkId={doc.bookmarkId()}
					defaultBookmarkId={doc.defaultBookmarkId()}
					onSelectBookmark={doc.setBookmarkId}
					suggestedRenames={suggestedRenames}
					canEdit={hasPermission("DocumentEdit")}
					canManage={hasPermission("ThreadManage")}
				/>
				<div class="spacer" />
				<menu class="menu">
					<button
						type="button"
						class="button icon-button"
						data-tooltip="Edit"
						onClick={() => {
							props.onClose?.();
							nav(`/thread/${props.channel.id}`);
						}}
					>
						<Icon src={icEdit} color={null} />
					</button>
					<button
						type="button"
						class="button icon-button"
						data-tooltip="More"
						onClick={openChannelMenu}
					>
						<Icon src={icMore} color={null} />
					</button>
					<button
						type="button"
						class="button icon-button"
						data-tooltip="Close"
						onClick={() => props.onClose?.()}
					>
						<Icon src={icX} color={null} />
					</button>
				</menu>
			</header>
		);
	}

	return (
		<header class="document-header chat-header">
			<div class="channel-icon">
				<ChannelIcon channel={props.channel} />
			</div>
			{nameField()}
			<BookmarkSwitcher
				repoId={doc.repoId()}
				bookmarkId={doc.bookmarkId()}
				defaultBookmarkId={doc.defaultBookmarkId()}
				onSelectBookmark={doc.setBookmarkId}
				suggestedRenames={suggestedRenames}
				canEdit={hasPermission("DocumentEdit")}
				canManage={hasPermission("ThreadManage")}
			/>
			<div class="menu-group">
				<button
					type="button"
					class="button"
					onClick={() => {
						applyFormat("**");
					}}
				>
					<Icon src={icFormatBold} />
				</button>
				<button
					type="button"
					class="button"
					onClick={() => {
						applyFormat("*");
					}}
				>
					<Icon src={icFormatItalic} />
				</button>
				<button
					type="button"
					class="button"
					onClick={() => {
						applyFormat("~~");
					}}
				>
					<Icon src={icFormatStrikethrough} />
				</button>
				<button
					type="button"
					class="button"
					onClick={() => {
						applyFormat("`");
					}}
				>
					<Icon src={icFormatCode} />
				</button>
				<button
					type="button"
					class="button"
					onClick={() => {
						openLinkModal();
					}}
				>
					<Icon src={icFormatUrl} />
				</button>
				<MenubarItem button="insert">
					{(close) => (
						<ul>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>media</div>
										<div class="dim">insert images, videos, and audio</div>
									</div>
								</button>
							</li>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>table</div>
										<div class="dim">insert tables with rows and columns</div>
									</div>
								</button>
							</li>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>code</div>
										<div class="dim">
											insert code blocks with syntax highlighting
										</div>
									</div>
								</button>
							</li>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>symbols</div>
										<div class="dim">insert special characters and symbols</div>
									</div>
								</button>
							</li>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>time</div>
										<div class="dim">insert current date and time</div>
									</div>
								</button>
							</li>
						</ul>
					)}
				</MenubarItem>
			</div>
			<div class="menu-group">
				<button
					type="button"
					class="button"
					onClick={(e) => {
						e.stopPropagation();
						toggleHistory();
					}}
				>
					history
				</button>
				<MenubarItem button="export">
					{(close) => (
						<ul>
							<li>
								<button type="button" class="button" onClick={close}>
									<div class="info">
										<div>{false ? "open in new tab" : "publish document"}</div>
									</div>
								</button>
							</li>
							<li class="separator"></li>
							<li>
								<button
									type="button"
									class="button"
									onClick={() => {
										handleExportHtml();
										close();
									}}
								>
									<div class="info">
										<div>download as html</div>
										<div class="dim">single file .html file</div>
									</div>
								</button>
							</li>
							<li>
								<button
									type="button"
									class="button"
									onClick={() => {
										handleExportMarkdown();
										close();
									}}
								>
									<div class="info">
										<div>download as markdown</div>
									</div>
								</button>
							</li>
						</ul>
					)}
				</MenubarItem>
			</div>

			<div style="flex:1"></div>
			<menu class="menu right">
				<button
					type="button"
					onClick={(e) => {
						if (!ctx.documentTocView()) {
							const ref = e.currentTarget;
							setTimeout(() => {
								ctx.setDocumentTocView({
									headings: doc.headings,
									onSelect: scrollToHeading,
									ref,
								});
							});
						} else {
							ctx.setDocumentTocView(null);
						}
					}}
					classList={{ active: ctx.documentTocView() !== null }}
					ref={tocTooltip.content}
				>
					<Icon src={icTableOfContents} />
				</button>
				<button
					type="button"
					onClick={(e) => {
						if (!ctx.documentCommentsView()) {
							const ref = e.currentTarget;
							setTimeout(() => {
								ctx.setDocumentCommentsView({
									channel_id: props.channel.id,
									ref,
								});
							});
						} else {
							ctx.setDocumentCommentsView(null);
						}
					}}
					ref={commentsTooltip.content}
				>
					<Icon src={icComments} />
				</button>
				<button
					type="button"
					onClick={() => {
						setCh(
							"thread_chat_sidebar_thread_id",
							isChatOpen() ? undefined : chatThreadId(),
						);
					}}
					ref={threadTooltip.content}
				>
					<Icon src={icThread} />
				</button>
				<button
					type="button"
					aria-keyshortcuts="Control+U"
					onClick={toggleMembers}
					ref={membersTooltip.content}
				>
					<Icon src={icMembers} />
				</button>
			</menu>
		</header>
	);
};
