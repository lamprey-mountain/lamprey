import fuzzysort from "fuzzysort";
import type { Channel, Room } from "sdk";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSX,
	Show,
} from "solid-js";
import { useChannels, useDms, useRooms } from "@/api";
import { useCtx } from "@/app/context";
import icHome from "@/assets/home.png";
import icInbox from "@/assets/inbox.png";
import icMembers from "@/assets/members.png";
import icSearch from "@/assets/search.png";
import icSettings from "@/assets/settings.png";
import { Search } from "@/atoms/Search";
import { ChannelIcon } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser";
import { useMessageDrafts } from "@/contexts/drafts";
import { useModals } from "@/contexts/modal";
import { useNavigate } from "@/contexts/router";
import { parsePaletteLink } from "@/lib/palette-link";
import { getThumbFromId } from "@/media/util";
import { channelDisplayName } from "@/utils/channel";
import { Modal } from "./mod";

type FilterPrefix = "@" | "#" | "*" | "!" | "&";

type ActiveHint = {
	key: FilterPrefix | "?";
	label: string;
	description: string;
};

type PaletteItem = {
	type: "room" | "thread" | "link" | "section";
	id: string;
	name: string;
	/** matched character indexes from fuzzysort */
	matches?: readonly number[];
	/** match score from fuzzysort (0..1) */
	score?: number;
	/** shown when the item has no channel or room attached */
	icon?: string;
	/** where the channel lives */
	meta?: { room?: string; category?: string };
	action: () => void;
	channel?: Channel;
	room?: Room;
};

const FILTER_PREFIXES: readonly FilterPrefix[] = ["@", "#", "*", "!", "&"];

const FILTER_KEYS = {
	"@": "dms",
	"#": "channels",
	"*": "rooms",
	"!": "voice",
	"&": "threads",
} as const satisfies Record<FilterPrefix, string>;

const parsePrefix = (raw: string): FilterPrefix | "" => {
	const first = raw[0];
	return first === "@" ||
		first === "#" ||
		first === "*" ||
		first === "!" ||
		first === "&"
		? first
		: "";
};

const isDm = (channel: Channel) =>
	channel.type === "Dm" || channel.type === "Gdm";

const isThread = (channel: Channel) => channel.type.startsWith("Thread");

const isVoice = (channel: Channel) =>
	channel.type === "Voice" || channel.type === "Broadcast";

const isUnread = (channel: Channel) =>
	!!channel.last_read_id && channel.last_read_id !== channel.last_message_id;

const section = (name: string, items: PaletteItem[]): PaletteItem[] =>
	items.length === 0
		? []
		: [
				{
					type: "section" as const,
					id: `section-${name}`,
					name,
					action: () => {},
				},
				...items,
			];

const rank = (items: PaletteItem[], query: string): PaletteItem[] =>
	query
		? fuzzysort.go(query, items, { key: "name" }).map((result) => ({
				...result.obj,
				matches: result.indexes,
				score: result.score,
			}))
		: items;

const highlight = (name: string, indexes?: readonly number[]): JSX.Element => {
	if (!indexes || indexes.length === 0) return name;

	const parts: JSX.Element[] = [];
	let last = 0;
	let i = 0;

	while (i < indexes.length) {
		const start = indexes[i];
		if (start < last) {
			i++;
			continue;
		}
		let end = start + 1;
		while (i + 1 < indexes.length && indexes[i + 1] === end) {
			i++;
			end++;
		}
		if (start > last) parts.push(name.slice(last, start));
		parts.push(<b>{name.slice(start, end)}</b>);
		last = end;
		i++;
	}

	if (last < name.length) parts.push(name.slice(last));
	return parts;
};

export const ModalPalette = () => {
	const channels2 = useChannels();
	const rooms2 = useRooms();
	const dms2 = useDms();
	const ctx = useCtx();
	const { t } = ctx;
	const drafts = useMessageDrafts();
	const navigate = useNavigate();
	const currentUser = useCurrentUser();
	const [, modalCtl] = useModals();

	const [query, setQuery] = createSignal("");
	const [selectedIndex, setSelectedIndex] = createSignal(0);
	let itemsEl: HTMLDivElement | undefined;
	let inputEl: HTMLInputElement | undefined;

	// try to load all threads
	const _rooms = rooms2.useList();
	dms2.useList();

	const channelName = (channel: Channel) => {
		if (channel.type === "Dm") {
			const selfId = currentUser()?.id;
			return (
				channel.recipients?.find((i) => i.id !== selfId)?.name ??
				t("palette.dm") ??
				"dm"
			);
		}
		return channelDisplayName(channel);
	};

	const findChannel = (id: string) =>
		channels2.cache.get(id) ?? dms2.cache.get(id);

	const allRooms = createMemo(() => [...rooms2.cache.values()]);

	const roomChannels = createMemo(() =>
		[...channels2.cache.values()].filter(
			(channel) =>
				channel.type !== "Category" && !isThread(channel) && !isDm(channel),
		),
	);

	const voiceChannels = createMemo(() => roomChannels().filter(isVoice));

	const activeThreads = createMemo(() =>
		[...channels2.cache.values()].filter(
			(channel) =>
				isThread(channel) && !channel.archived_at && !channel.deleted_at,
		),
	);

	const dmChannels = createMemo(() => [...dms2.cache.values()]);

	const allChannels = createMemo(() => [...roomChannels(), ...dmChannels()]);

	const channelRoom = (channel: Channel): Room | undefined => {
		const room = channel.room_id
			? rooms2.cache.get(channel.room_id)
			: undefined;
		if (room) return room;
		// threads inherit the room of their parent channel
		const parent = channel.parent_id
			? channels2.cache.get(channel.parent_id)
			: undefined;
		return parent?.room_id ? rooms2.cache.get(parent.room_id) : undefined;
	};

	const channelCategory = (channel: Channel): Channel | undefined => {
		const parent = channel.parent_id
			? channels2.cache.get(channel.parent_id)
			: undefined;
		if (!parent) return undefined;
		if (parent.type === "Category") return parent;
		// threads hang off a channel, so the category is one level up
		const grandparent = parent.parent_id
			? channels2.cache.get(parent.parent_id)
			: undefined;
		return grandparent?.type === "Category" ? grandparent : undefined;
	};

	const channelMeta = (channel: Channel): PaletteItem["meta"] => {
		const room = channelRoom(channel)?.name;
		const category = channelCategory(channel);
		const categoryName = category ? channelDisplayName(category) : undefined;
		if (!room && !categoryName) return undefined;
		return { room, category: categoryName };
	};

	const channelItem = (channel: Channel): PaletteItem => ({
		type: "thread",
		id: channel.id,
		name: channelName(channel),
		meta: channelMeta(channel),
		action: () => navigate(`/channel/${channel.id}`),
		channel,
	});

	const roomItem = (room: Room): PaletteItem => ({
		type: "room",
		id: room.id,
		name: room.name,
		action: () => navigate(`/room/${room.id}`),
		room,
	});

	const staticLinks = (): PaletteItem[] => [
		{
			type: "link",
			id: "home",
			name: t("palette.links.home") ?? "",
			icon: icHome,
			action: () => navigate("/"),
		},
		{
			type: "link",
			id: "inbox",
			name: t("palette.links.inbox") ?? "",
			icon: icInbox,
			action: () => navigate("/inbox"),
		},
		{
			type: "link",
			id: "friends",
			name: t("palette.links.friends") ?? "",
			icon: icMembers,
			action: () => navigate("/friends"),
		},
		{
			type: "link",
			id: "settings",
			name: t("palette.links.settings") ?? "",
			icon: icSettings,
			action: () => navigate("/settings"),
		},
	];

	const recentChannels = createMemo(() =>
		ctx
			.recentChannels()
			.slice(1)
			.map((id) => findChannel(id))
			.filter(
				(channel): channel is Channel =>
					!!channel && channel.type !== "Category",
			)
			.map(channelItem),
	);

	const channelsWithDrafts = createMemo(() => {
		const draftChannels: Array<{
			channel: Channel;
			draftTimestamp: number;
		}> = [];

		for (const channel of allChannels()) {
			// Check localStorage drafts (Forum2)
			const draftKey = `editor_draft_${channel.id}`;
			const draft = localStorage.getItem(draftKey);
			if (draft?.trim()) {
				try {
					const parsed = JSON.parse(draft);
					const timestamp = parsed.timestamp ?? 0;
					draftChannels.push({
						channel: channel,
						draftTimestamp: timestamp,
					});
				} catch {
					draftChannels.push({
						channel: channel,
						draftTimestamp: 0,
					});
				}
			}

			// Check in-memory message drafts (Input.tsx)
			const messageDraft = drafts.get(channel.id);
			if (messageDraft?.state.doc.textContent.trim()) {
				draftChannels.push({
					channel,
					draftTimestamp: messageDraft.updated_at,
				});
			}
		}

		return draftChannels
			.sort((a, b) => b.draftTimestamp - a.draftTimestamp)
			.map(({ channel }) => channelItem(channel));
	});

	const channelsWithMentions = createMemo(() =>
		allChannels()
			.filter((channel) => channel.mention_count && channel.mention_count > 0)
			.sort((a, b) => {
				if (b.mention_count !== a.mention_count) {
					return b.mention_count! - a.mention_count!;
				}
				return b.version_id.localeCompare(a.version_id);
			})
			.map(channelItem),
	);

	const unreadChannels = createMemo(() =>
		allChannels()
			.filter(isUnread)
			.sort((a, b) => b.version_id.localeCompare(a.version_id))
			.map(channelItem),
	);

	const defaultItems = createMemo(() => {
		const seen = new Set<string>();
		const unique = (items: PaletteItem[]) =>
			items.filter((item) => {
				if (seen.has(item.id)) return false;
				seen.add(item.id);
				return true;
			});

		return [
			...section(
				t("palette.sections.recent_channels") ?? "",
				unique(recentChannels()),
			),
			...section(
				t("palette.sections.has_draft") ?? "",
				unique(channelsWithDrafts()),
			),
			...section(
				t("palette.sections.recent_mentions") ?? "",
				unique(channelsWithMentions()),
			),
			...section(t("palette.sections.unread") ?? "", unique(unreadChannels())),
		];
	});

	const everything = createMemo(() => [
		...staticLinks(),
		...allRooms().map(roomItem),
		...allChannels().map(channelItem),
	]);

	const pastedLink = createMemo((): PaletteItem | null => {
		const link = parsePaletteLink(query());
		if (!link) return null;

		const channel = link.channelId ? findChannel(link.channelId) : undefined;
		const room = link.roomId ? rooms2.cache.get(link.roomId) : undefined;
		const name = channel
			? channelName(channel)
			: room
				? room.name
				: (link.name ?? link.path);

		return {
			type: channel ? "thread" : room ? "room" : "link",
			id: `link:${link.path}`,
			name: link.messageId ? (t("palette.message_in", { name }) ?? name) : name,
			meta: channel ? channelMeta(channel) : undefined,
			channel,
			room,
			action: () => navigate(link.path),
		};
	});

	const showHelp = createMemo(() => query().trim() === "?");

	const parsedQuery = createMemo(() => {
		const raw = query().trim();
		const prefix = parsePrefix(raw);
		const text = (prefix ? raw.slice(1) : raw).toLowerCase().trim();
		return { raw, prefix, text };
	});

	const filterLabel = createMemo(() => {
		const { prefix } = parsedQuery();
		return prefix
			? t(`palette.filters.${FILTER_KEYS[prefix]}.section`)
			: undefined;
	});

	const activeHint = createMemo((): ActiveHint | undefined => {
		if (showHelp()) {
			return {
				key: "?",
				label: t("palette.filters.help.label") ?? "",
				description: t("palette.filters.help.description") ?? "",
			};
		}
		const { prefix } = parsedQuery();
		if (!prefix) return undefined;
		const key = FILTER_KEYS[prefix];
		return {
			key: prefix,
			label: t(`palette.filters.${key}.label`) ?? "",
			description: t(`palette.filters.${key}.description`) ?? "",
		};
	});

	const filteredItems = createMemo((): PaletteItem[] => {
		if (showHelp()) return [];

		const { raw, prefix, text } = parsedQuery();
		const link = pastedLink();

		const matches = () => {
			if (prefix === "@") return rank(dmChannels().map(channelItem), text);
			if (prefix === "#") {
				return rank(roomChannels().map(channelItem), text);
			}
			if (prefix === "*") return rank(allRooms().map(roomItem), text);
			if (prefix === "!") {
				return rank(voiceChannels().map(channelItem), text);
			}
			if (prefix === "&") {
				return rank(activeThreads().map(channelItem), text);
			}
			if (text) return rank(everything(), text);

			const items = defaultItems();
			return items.length > 0 ? items : everything();
		};

		const items = matches();
		const navigable = items.filter((item) => item.type !== "section");
		// nothing good left to show, offer to search instead
		const searchItem: PaletteItem[] =
			text &&
			!prefix &&
			(navigable.length < 10 || items.every((item) => (item.score ?? 0) < 0.5))
				? [
						{
							type: "link",
							id: "search",
							name: t("palette.search_for", { query: raw }) ?? raw,
							icon: icSearch,
							action: () => navigate(`/search?q=${encodeURIComponent(raw)}`),
						},
					]
				: [];

		return [...(link ? [link] : []), ...items, ...searchItem];
	});

	const visibleItems = createMemo(() => {
		const items = filteredItems().slice(0, 10);
		// don't leave a section header dangling at the end
		return items.at(-1)?.type === "section" ? items.slice(0, -1) : items;
	});

	createEffect(() => {
		query();
		setSelectedIndex(0);
	});

	createEffect(() => {
		selectedIndex();
		itemsEl?.querySelector<HTMLElement>(".item.selected")?.scrollIntoView({
			block: "nearest",
		});
	});

	const applyFilter = (prefix: FilterPrefix) => {
		setQuery(prefix);
		setSelectedIndex(0);
		queueMicrotask(() => {
			inputEl?.focus();
			inputEl?.setSelectionRange(prefix.length, prefix.length);
		});
	};

	const handleKeyDown = (e: KeyboardEvent) => {
		if (showHelp()) {
			const len = FILTER_PREFIXES.length;
			if (e.key === "ArrowDown" || (e.key === "Tab" && !e.shiftKey)) {
				e.preventDefault();
				setSelectedIndex((i) => (i + 1) % len);
			} else if (e.key === "ArrowUp" || (e.key === "Tab" && e.shiftKey)) {
				e.preventDefault();
				setSelectedIndex((i) => (i - 1 + len) % len);
			} else if (e.key === "Enter") {
				e.preventDefault();
				const prefix = FILTER_PREFIXES[selectedIndex()];
				if (prefix) applyFilter(prefix);
			}
			return;
		}

		const navigableItems = visibleItems().filter(
			(item) => item.type !== "section",
		);
		const len = navigableItems.length;
		if (len === 0) return;

		if (e.key === "ArrowDown" || (e.key === "Tab" && !e.shiftKey)) {
			e.preventDefault();
			setSelectedIndex((i) => (i + 1) % len);
		} else if (e.key === "ArrowUp" || (e.key === "Tab" && e.shiftKey)) {
			e.preventDefault();
			setSelectedIndex((i) => (i - 1 + len) % len);
		} else if (e.key === "Enter") {
			e.preventDefault();
			const item = navigableItems[selectedIndex()];
			if (item) {
				item.action();
				modalCtl.close();
			}
		}
	};

	const close = () => {
		modalCtl.close();
	};

	const getNavigableIndex = (index: number) => {
		const items = visibleItems();
		let navigableIndex = 0;
		for (let i = 0; i < index; i++) {
			if (items[i]?.type !== "section") {
				navigableIndex++;
			}
		}
		return navigableIndex;
	};

	return (
		<Modal>
			<div
				onKeyDown={handleKeyDown}
				class="palette"
				classList={{ "has-filter": !!parsedQuery().prefix || showHelp() }}
			>
				<Search
					ref={(a) => {
						inputEl = a;
						queueMicrotask(() => a.focus());
					}}
					value={query}
					onInput={setQuery}
					placeholder={t("palette.placeholder")}
				/>
				<div class="items" ref={itemsEl}>
					<Show
						when={!showHelp()}
						fallback={
							<div class="help">
								<div class="item section-header">
									{t("palette.help.sections.filters")}
								</div>
								<For each={FILTER_PREFIXES}>
									{(prefix, i) => {
										const key = FILTER_KEYS[prefix];
										return (
											<button
												type="button"
												tabIndex={-1}
												class="item help-filter"
												classList={{ selected: selectedIndex() === i() }}
												onMouseDown={(e) => e.preventDefault()}
												onClick={() => applyFilter(prefix)}
												onMouseEnter={() => setSelectedIndex(i())}
											>
												<kbd data-key={prefix}>{prefix}</kbd>
												<span class="help-filter-label">
													{t(`palette.filters.${key}.label`)}
												</span>
												<span class="help-filter-desc">
													{t(`palette.filters.${key}.description`)}
												</span>
											</button>
										);
									}}
								</For>
								<div class="help-columns">
									<div>
										<div class="item section-header">
											{t("palette.help.sections.shortcuts")}
										</div>
										<div class="help-shortcuts">
											<div>
												<span>{t("palette.help.shortcuts.navigate")}</span>
												<span class="help-keys">
													<kbd>↑</kbd>
													<kbd>↓</kbd>
													<kbd>Tab</kbd>
												</span>
											</div>
											<div>
												<span>{t("palette.help.shortcuts.open")}</span>
												<span class="help-keys">
													<kbd>Enter</kbd>
												</span>
											</div>
											<div>
												<span>{t("palette.help.shortcuts.close")}</span>
												<span class="help-keys">
													<kbd>Esc</kbd>
												</span>
											</div>
											<div>
												<span>{t("palette.help.shortcuts.toggle")}</span>
												<span class="help-keys">
													<kbd>Ctrl</kbd>
													<kbd>K</kbd>
												</span>
											</div>
										</div>
									</div>
									<div>
										<div class="item section-header">
											{t("palette.help.sections.tips")}
										</div>
										<div class="help-tips">
											<div>{t("palette.help.tips.search")}</div>
											<div>{t("palette.help.tips.paste_link")}</div>
										</div>
									</div>
								</div>
							</div>
						}
					>
						<Show when={filterLabel()}>
							{(label) => <div class="item section-header">{label()}</div>}
						</Show>
						<Show
							when={visibleItems().length > 0}
							fallback={<div class="empty dim">{t("palette.no_results")}</div>}
						>
							<For each={visibleItems()}>
								{(item, i) => (
									<Show
										when={item.type !== "section"}
										fallback={
											<div class="item section-header">{item.name}</div>
										}
									>
										<div
											class="item"
											classList={{
												selected: getNavigableIndex(i()) === selectedIndex(),
											}}
											onClick={() => {
												item.action();
												close();
											}}
											onMouseEnter={() =>
												setSelectedIndex(getNavigableIndex(i()))
											}
										>
											<Show when={item.type === "thread" && item.channel} keyed>
												<div class="item-icon">
													<ChannelIcon channel={item.channel!} />
												</div>
											</Show>
											<Show when={item.type === "room" && item.room} keyed>
												<div class="item-icon">
													<Show
														when={item.room?.icon}
														fallback={
															<div class="avatar fake">
																{item.room?.name.substring(0, 2)}
															</div>
														}
													>
														<img
															src={getThumbFromId(item.room?.icon!, 64)}
															class="avatar"
														/>
													</Show>
												</div>
											</Show>
											<Show when={item.type === "link" && item.icon} keyed>
												<div class="item-icon">
													<img src={item.icon} class="icon" />
												</div>
											</Show>
											<span>{highlight(item.name, item.matches)}</span>
											<Show when={item.meta}>
												{(meta) => (
													<span class="meta">
														<Show when={meta().room}>
															<span class="room">{meta().room}</span>
														</Show>
														<Show when={meta().room && meta().category}>
															{/* TODO: use chevron icon */}
															<span class="chevron">›</span>
														</Show>
														<Show when={meta().category}>
															<span class="category">{meta().category}</span>
														</Show>
													</span>
												)}
											</Show>
										</div>
									</Show>
								)}
							</For>
						</Show>
					</Show>
				</div>
				<div class="hint dim">
					<Show
						when={activeHint()}
						fallback={
							<>
								<span>
									<kbd>@</kbd>
									<span>{t("palette.filters.dms.hint")}</span>
								</span>
								<span>
									<kbd>#</kbd>
									<span>{t("palette.filters.channels.hint")}</span>
								</span>
								<span>
									<kbd data-key="*">*</kbd>
									<span>{t("palette.filters.rooms.hint")}</span>
								</span>
								<span>
									<kbd>!</kbd>
									<span>{t("palette.filters.voice.hint")}</span>
								</span>
								<span>
									<kbd>&amp;</kbd>
									<span>{t("palette.filters.threads.hint")}</span>
								</span>
								<span class="hint-help">
									<kbd>?</kbd>
									<span>{t("palette.filters.help.hint")}</span>
								</span>
							</>
						}
					>
						{(hint) => (
							<span class="active hint-detail">
								<kbd data-key={hint().key}>{hint().key}</kbd>
								<span class="hint-name">{hint().label}</span>
								<span class="hint-sep">&bull;</span>
								<span class="hint-desc">{hint().description}</span>
							</span>
						)}
					</Show>
				</div>
			</div>
		</Modal>
	);
};
