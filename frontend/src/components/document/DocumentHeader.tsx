import { autoUpdate, flip, offset, shift } from "@floating-ui/dom";
import { TextSelection } from "prosemirror-state";
import type { Bookmark } from "sdk";
import { useFloating } from "solid-floating-ui";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSX,
	Match,
	onCleanup,
	onMount,
	Show,
	Switch,
} from "solid-js";
import { Portal } from "solid-js/web";
import { useChannels, useRepos, useUsers } from "@/api";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { Search } from "@/atoms/Search";
import { Time, timeAgo } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { ChannelIcon } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser";
import { useChannel, useModals } from "@/contexts/mod";
import { usePermissions } from "@/hooks/usePermissions";
import { flags } from "@/lib/flags";
import type { ChannelT } from "@/types";
import type { TocHeading } from "@/types/chat";
import { channelDisplayName } from "@/utils/channel";
import { getDate } from "@/utils/general";
import {
	icBranch,
	icBranchDefault,
	icBranchFork,
	icBranchNew,
	icBranchPrivate,
	icCheck,
	icComments,
	icDelete,
	icFormatBold,
	icFormatCode,
	icFormatItalic,
	icFormatStrikethrough,
	icFormatUrl,
	icMembers,
	icMergeFull,
	icPin,
	icRename,
	icSync,
	icTableOfContents,
	icThread,
} from "@/utils/icons";
import {
	buildTextAndSegments,
	toDocPos,
} from "../features/editor/markdown-highlight-plugin";
import { useDocument } from "./context";
import { exportAsHtml, exportAsMarkdown, generateFilename } from "./export";

export type DocumentHeaderProps = {
	channel: ChannelT;
};

export const DocumentHeader = (props: DocumentHeaderProps) => {
	const ctx = useCtx();
	const doc = useDocument();
	const [, modalCtl] = useModals();
	const [ch, setCh] = useChannel()!;

	const channels = useChannels();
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

	const repos = useRepos();
	const users = useUsers();
	const [filterText, setFilterText] = createSignal("");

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

	// Paginated list of bookmarks for this repo
	const bookmarkList = repos.useBookmarks(doc.repoId);

	const defaultBookmarkId = () => doc.defaultBookmarkId();

	const bookmarkLabel = (bookmark?: Bookmark) =>
		bookmark?.name || bookmark?.auto_name || "unnamed";

	// Filtered non-default bookmarks based on search text
	const filteredBookmarks = createMemo(() => {
		const list = bookmarkList();
		if (!list) return [];
		const filter = filterText().toLowerCase();
		const defId = defaultBookmarkId();
		return list.state.ids
			.map((id) => repos.bookmarks.get(id))
			.filter((b): b is Bookmark => b !== undefined)
			.filter((b) => b.id !== defId)
			.filter(
				(b) =>
					!filter ||
					(b.name?.toLowerCase().includes(filter) ?? false) ||
					(b.auto_name?.toLowerCase().includes(filter) ?? false) ||
					(b.description?.toLowerCase().includes(filter) ?? false),
			);
	});

	const filteredBranches = createMemo(() =>
		filteredBookmarks().filter((b) => b.state !== "Pinned"),
	);

	const filteredPinned = createMemo(() =>
		filteredBookmarks().filter((b) => b.state === "Pinned"),
	);

	const currentBookmark = createMemo(() => {
		return repos.bookmarks.get(doc.bookmarkId());
	});

	const defaultBookmark = createMemo(() => {
		return repos.bookmarks.get(defaultBookmarkId());
	});

	const isDefaultBookmark = () => doc.bookmarkId() === defaultBookmarkId();
	const isCurrentActive = () =>
		(currentBookmark()?.state ?? "Active") === "Active";

	const toggleHistory = () => {
		setCh("history_view", !ch.history_view);
	};

	const handleNewBookmark = async (isPrivate: boolean) => {
		try {
			const bookmark = await repos.createBookmark(doc.repoId(), {
				source: { type: "Bookmark", bookmark_id: doc.bookmarkId() },
				name: isPrivate ? "untitled private branch" : "untitled branch",
				private: isPrivate,
				pinned: false,
			});
			doc.setBookmarkId(bookmark.id);
		} catch (e) {
			console.error("Failed to create bookmark:", e);
		}
	};

	const handlePinRevision = () => {
		modalCtl.prompt("revision tag name", async (name) => {
			if (!name?.trim()) return;
			try {
				await repos.createBookmark(doc.repoId(), {
					source: { type: "Bookmark", bookmark_id: doc.bookmarkId() },
					name: name.trim(),
					private: false,
					pinned: true,
				});
			} catch (e) {
				console.error("Failed to pin revision:", e);
			}
		});
	};

	const handleCommit = () => {
		modalCtl.prompt("commit message (optional)", async (summary) => {
			try {
				await repos.flushBookmark(doc.repoId(), doc.bookmarkId(), {
					summary: summary?.trim() || null,
				});
			} catch (e) {
				console.error("Failed to commit edits:", e);
			}
		});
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

	const handleMergeFull = async () => {
		const bookmark = currentBookmark();
		try {
			await repos.mergeBookmark(doc.repoId(), doc.bookmarkId());
			doc.setBookmarkId(bookmark?.parent_id ?? defaultBookmarkId());
		} catch (e) {
			console.error("Failed to merge bookmark:", e);
		}
	};

	const handleRenameBookmark = () => {
		const bookmark = currentBookmark();
		if (!bookmark) return;

		modalCtl.prompt("rename bookmark", (newName) => {
			if (newName && newName !== bookmark.name) {
				repos.updateBookmark(doc.repoId(), bookmark.id, {
					name: newName,
				});
			}
		});
	};

	const handleMakePublic = async () => {
		const bookmark = currentBookmark();
		if (!bookmark || !bookmark.private) return;
		try {
			await repos.updateBookmark(doc.repoId(), bookmark.id, {
				private: false,
			});
		} catch (e) {
			console.error("Failed to make bookmark public:", e);
		}
	};

	const handleDeleteBookmark = () => {
		const bookmark = currentBookmark();
		if (!bookmark || isDefaultBookmark()) return;

		modalCtl.confirm(
			`Are you sure you want to delete "${bookmarkLabel(bookmark)}"?`,
			async (confirmed) => {
				if (confirmed) {
					try {
						await repos.deleteBookmark(doc.repoId(), bookmark.id);
						doc.setBookmarkId(defaultBookmarkId());
					} catch (e) {
						console.error("Failed to delete bookmark:", e);
					}
				}
			},
		);
	};

	const handleSyncBookmark = async () => {
		try {
			await repos.syncBookmark(doc.repoId(), doc.bookmarkId());
		} catch (e) {
			console.error("Failed to sync bookmark:", e);
		}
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

	return (
		<header class="document-header chat-header">
			<div class="channel-icon">
				<ChannelIcon channel={props.channel} />
			</div>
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
			<div class="menu-group">
				<MenubarItem
					button={
						currentBookmark()?.name ||
						currentBookmark()?.auto_name ||
						(isDefaultBookmark() ? "main" : "unnamed")
					}
				>
					{(close) => (
						<div style="display:flex">
							<div class="document-branch-list">
								<Search
									placeholder="filter bookmarks..."
									onInput={(input) => setFilterText(input)}
									ref={(el) => queueMicrotask(() => el.focus())}
								/>
								<ul>
									{/* Default bookmark */}
									<li
										class="default"
										classList={{
											selected: isDefaultBookmark(),
										}}
										onClick={() => {
											doc.setBookmarkId(defaultBookmarkId());
											close();
										}}
									>
										<button type="button" class="button">
											<Icon src={icBranchDefault} />
											<div class="info">
												<div>{defaultBookmark()?.name || "main"}</div>
												<div class="dim">the default branch</div>
											</div>
										</button>
									</li>
									<For each={filteredBranches()}>
										{(bookmark) => {
											const creator = users.cache.get(bookmark.creator_id);
											const stateColor =
												bookmark.state === "Active"
													? "color: $color-green"
													: "color: $color-fg-500";
											return (
												<li classList={{ private: bookmark.private }}>
													<button
														type="button"
														class="button"
														onClick={() => {
															doc.setBookmarkId(bookmark.id);
															close();
														}}
														classList={{
															selected: doc.bookmarkId() === bookmark.id,
														}}
													>
														<Icon
															src={
																bookmark.private ? icBranchPrivate : icBranch
															}
														/>
														<div class="info">
															<div>
																{bookmarkLabel(bookmark)}
																{bookmark.private && (
																	<span class="dim"> (private)</span>
																)}
															</div>
															<div class="dim" style={stateColor}>
																{bookmark.state.toLowerCase()}
																{creator && (
																	<>
																		{" "}
																		· created by{" "}
																		<b>
																			{creator.relationship.petname ||
																				creator.name}
																		</b>
																	</>
																)}
																{bookmark.created_at && (
																	<>
																		{" "}
																		· {timeAgo(getDate(bookmark.created_at))}
																	</>
																)}
															</div>
														</div>
													</button>
												</li>
											);
										}}
									</For>
									<Show when={filteredPinned().length > 0}>
										<li class="separator"></li>
										<For each={filteredPinned()}>
											{(pinned) => {
												const creator = users.cache.get(pinned.creator_id);
												return (
													<li>
														<button
															type="button"
															class="button"
															onClick={() => {
																doc.setBookmarkId(pinned.id);
																close();
															}}
															classList={{
																selected: doc.bookmarkId() === pinned.id,
															}}
														>
															<Icon src={icPin} />
															<div class="info">
																<div>{bookmarkLabel(pinned)}</div>
																<div class="dim">
																	pinned
																	{creator && (
																		<>
																			{" "}
																			·{" "}
																			<b>
																				{creator.relationship.petname ||
																					creator.name}
																			</b>
																		</>
																	)}
																	{pinned.created_at && (
																		<>
																			{" "}
																			· {timeAgo(getDate(pinned.created_at))}
																		</>
																	)}
																</div>
															</div>
														</button>
													</li>
												);
											}}
										</For>
									</Show>
									<li class="separator"></li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handleNewBookmark(false);
												close();
											}}
										>
											<Icon src={icBranchNew} />
											<div class="info">
												<div>New branch</div>
												<div class="dim">Fork a new collaborative branch</div>
											</div>
										</button>
									</li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handleNewBookmark(true);
												close();
											}}
										>
											<Icon src={icBranchFork} />
											<div class="info">
												<div>New private branch</div>
												<div class="dim">
													Fork a private branch only visible to you
												</div>
											</div>
										</button>
									</li>
									<li class="new">
										<button
											type="button"
											class="button"
											onClick={() => {
												handlePinRevision();
												close();
											}}
										>
											<Icon src={icPin} />
											<div class="info">
												<div>Pin revision</div>
												<div class="dim">
													Tag the current state of this branch
												</div>
											</div>
										</button>
									</li>
								</ul>
							</div>
							<div class="document-branch-actions">
								<h3 class="dim header">actions</h3>
								<ul>
									<Show when={isCurrentActive()}>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleCommit();
													close();
												}}
											>
												<Icon src={icCheck} />
												<div class="info">
													<div>commit</div>
													<div class="dim">save recent edits to history</div>
												</div>
											</button>
										</li>
									</Show>
									<Show when={!isDefaultBookmark() && isCurrentActive()}>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleSyncBookmark();
													close();
												}}
											>
												<Icon src={icSync} />
												<div class="info">
													<div>sync</div>
													<div class="dim">pull changes from parent</div>
												</div>
											</button>
										</li>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleMergeFull();
													close();
												}}
											>
												<Icon src={icMergeFull} />
												<div class="info">
													<div>merge</div>
													<div class="dim">fully merge all changes</div>
												</div>
											</button>
										</li>
									</Show>
									<Show when={currentBookmark()?.private}>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleMakePublic();
													close();
												}}
											>
												<Icon src={icBranch} />
												<div class="info">
													<div>make public</div>
													<div class="dim">allow others to see this branch</div>
												</div>
											</button>
										</li>
									</Show>
									<Show when={!isDefaultBookmark()}>
										<li>
											<button
												type="button"
												class="button"
												onClick={() => {
													handleDeleteBookmark();
													close();
												}}
											>
												<Icon src={icDelete} />
												<div class="info">
													<div style="color: $color-warn">delete</div>
													<div class="dim">
														permanently remove this bookmark
													</div>
												</div>
											</button>
										</li>
									</Show>
								</ul>
								<h3 class="dim header" style="margin-top: 8px;">
									rename bookmark
								</h3>
								<ul>
									<li>
										<button
											type="button"
											class="button"
											onClick={() => {
												handleRenameBookmark();
												close();
											}}
										>
											<Icon src={icRename} />
											<div class="info">
												<div>rename</div>
												<div class="dim">change the name of this bookmark</div>
											</div>
										</button>
									</li>
									<Show when={!isDefaultBookmark()}>
										<For each={suggestedRenames}>
											{(name) => (
												<li>
													<button
														type="button"
														class="button"
														onClick={() => {
															const bookmark = currentBookmark();
															if (bookmark) {
																repos.updateBookmark(
																	doc.repoId(),
																	bookmark.id,
																	{ name },
																);
															}
															close();
														}}
													>
														<Icon src={icRename} />
														<div class="info">
															<div>{name}</div>
															<div class="dim">use suggested name</div>
														</div>
													</button>
												</li>
											)}
										</For>
									</Show>
								</ul>
							</div>
						</div>
					)}
				</MenubarItem>
			</div>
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
					onClick={toggleMembers}
					ref={membersTooltip.content}
				>
					<Icon src={icMembers} />
				</button>
			</menu>
		</header>
	);
};

type MenubarItemProps = {
	button: JSX.Element;
	children: (close: () => void) => JSX.Element;
};

const MenubarItem = (props: MenubarItemProps) => {
	const [buttonRef, setButtonRef] = createSignal<HTMLElement>();
	const [menuRef, setMenuRef] = createSignal<HTMLElement>();
	const [open, setOpen] = createSignal(false);

	const pos = useFloating(buttonRef, menuRef, {
		whileElementsMounted: autoUpdate,
		placement: "bottom-start",
		middleware: [offset(4), flip(), shift()],
	});

	onMount(() => {
		const close = (e: MouseEvent) => {
			const target = e.target as HTMLElement;
			const m = menuRef();
			const b = buttonRef();
			if (m?.contains(target) || b?.contains(target)) return;
			setOpen(false);
		};

		window.addEventListener("click", close);
		onCleanup(() => window.removeEventListener("click", close));
	});

	return (
		<>
			<button
				type="button"
				class="button"
				ref={setButtonRef}
				onClick={() => setOpen(!open())}
				classList={{ active: open() }}
			>
				{props.button}
			</button>
			<Show when={open()}>
				<Portal>
					<menu
						class="document-menu"
						ref={setMenuRef}
						style={{
							position: pos.strategy,
							top: `${pos.y ?? 0}px`,
							left: `${pos.x ?? 0}px`,
							"z-index": 100,
						}}
					>
						{props.children(() => setOpen(false))}
					</menu>
				</Portal>
			</Show>
		</>
	);
};
