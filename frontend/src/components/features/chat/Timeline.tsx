import { Key } from "@solid-primitives/keyed";
import {
	createEffect,
	createMemo,
	createSignal,
	Match,
	on,
	onCleanup,
	onMount,
	Show,
	Switch,
} from "solid-js";
import {
	type MessageListAnchor,
	useFlumes,
	useMessages,
	useRoomMembers,
} from "@/api";
import { Markdown } from "@/atoms/Markdown.tsx";
import { Avatar } from "@/avatar/UserAvatar";
import { useCurrentUser } from "@/contexts/currentUser";
import { useChannel } from "@/contexts/mod";
import type { ChannelT } from "@/types";
import {
	channelDescription,
	channelDisplayName,
	isAutoDescription,
} from "@/utils/channel";
import { logger } from "@/utils/logger";
import type { ChatProps } from "./Chat";
import { MessageView } from "./Message";
import { MessageSkeletons } from "./MessageSkeleton";
import { MessageToolbarMount } from "./MessageToolbar";
import { useTimeline } from "./timeline-context";
import { highlight, type TimelineItemT2 } from "./util";
import {
	createTimelineVirtualizer,
	type JumpTarget,
	PAGINATE_THRESHOLD,
	STICKY_THRESHOLD,
	type TimelineTask,
	type TimelineVirtualizer,
} from "./virtualizer";

const log = logger.for("timeline");

function getInitialScrollTask(anchor: MessageListAnchor): TimelineTask {
	switch (anchor.type) {
		case "context":
			return { type: "SCROLL_MESSAGE", message_id: anchor.message_id };
		case "backwards":
			return { type: "SCROLL_BOTTOM" };
		case "forwards":
			return { type: "SCROLL_TOP" };
	}
}

function getInitialJumpTarget(anchor: MessageListAnchor): JumpTarget {
	switch (anchor.type) {
		case "context":
			return { type: "message", message_id: anchor.message_id };
		case "backwards":
			return { type: "bottom" };
		case "forwards":
			return { type: "top" };
	}
}

export const Timeline = (props: ChatProps) => {
	const messages = useMessages();
	const timeline = useTimeline();
	const [ch, chUpdate] = useChannel();

	const [scrollEl, setScrollEl] = createSignal(null as HTMLDivElement | null);

	// TODO: store this in `timeline` (timeline context)
	const virt = createTimelineVirtualizer({
		scrollEl,
		channel: props.channel,
	});

	const hl = virt.highlighter;
	const queue = virt.queue;

	let lastComposerHeight = 0;
	createEffect(() => {
		const height = timeline.composerHeight();
		const el = scrollEl();
		if (!el) return;

		const delta = height - lastComposerHeight;
		lastComposerHeight = height;
		if (delta <= 0) return;
		if (
			virt.scrollState.pending ||
			virt.scrollState.target ||
			timeline.messages?.has_forward
		) {
			return;
		}

		// scrollHeight already includes the new padding, so subtract it to
		// recover the distance from the bottom before the composer grew
		const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
		if (distanceFromBottom - delta <= STICKY_THRESHOLD) {
			el.scrollTop = el.scrollHeight;
		}
	});

	// any real interaction lets user ack again
	const clearAutoReadSuppression = () => {
		timeline.autoReadSuppressed = false;
		virt.clearScrollState();
	};

	const ro = new ResizeObserver((entries) => {
		let changed = false;

		for (const entry of entries) {
			if (entry.target === scrollEl()) {
				changed = true;
				continue;
			}

			const key = (entry.target as HTMLElement).dataset.key;
			if (!key) continue;

			const heightOld = virt.measurements.get(key);
			// if (!heightOld) return; // TODO: handle this

			const heightNew =
				entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height;
			if (heightOld === undefined || Math.abs(heightOld - heightNew) >= 0.5) {
				changed = true;
				virt.measurements.set(key, heightNew);
			}
		}

		if (changed && !queue.some((task) => task.type === "RESIZE")) {
			queue.pushPriority({ type: "RESIZE" });
		}
	});

	onMount(() => {
		const el = scrollEl();
		if (!el) return;
		ro.observe(el);
	});

	onCleanup(() => ro.disconnect());

	// refetch messages whenever a channel's message version is bumped
	// PERF: MessagesService.handleMessageCreate() is called when MessagesService.send() completes AND when MessageCreate is received. i should deduplicate these events.
	// PERF: ChannelsService.ack seems to retrigger this too for some reason?
	createEffect(
		on(
			() => messages._versions.get(props.channel.id),
			(vNew, vOld) => {
				if (virt.scrollState.pending) return;
				if (vNew === vOld) return;

				// update anchor to rerender
				pushAnchor(timeline.anchor);

				// attempt to autoscroll only when at the live bottom
				const el = scrollEl();
				if (
					el &&
					!virt.scrollState.target &&
					!timeline.messages?.has_forward &&
					el.scrollHeight - el.scrollTop - el.clientHeight < STICKY_THRESHOLD &&
					!queue.some((task) => task.type === "SCROLL_BOTTOM")
				) {
					queue.push({ type: "SCROLL_BOTTOM" });
				}
			},
			{ defer: true },
		),
	);

	// NOTE: maybe i could use this? but using _versions is easier
	// useSync((msg) => {
	// 	if (msg.type === "MessageCreate") {
	// 		if (msg.message.channel_id === props.channel.id) {
	// 			// maybe update timeline, rerender
	// 		}
	// 	}
	// });

	const calculateSliceLen = () => {
		const h = scrollEl()?.clientHeight || globalThis.innerHeight;
		return Math.min(500, Math.max(50, Math.ceil(h / 20) * 3));
	};
	// Keep two screens in common: the current viewport plus a margin. One
	// screen of short messages can put us straight into the opposite trigger.
	const calculatePaginateLen = () => Math.floor((calculateSliceLen() * 2) / 3);

	const anchorKey = (anchor: MessageListAnchor) =>
		`${anchor.type}:${anchor.limit}:${anchor.message_id ?? ""}`;

	const pushAnchor = (anchor: MessageListAnchor) => {
		const key = anchorKey(anchor);
		if (
			queue.some(
				(task) => task.type === "SET_ANCHOR" && anchorKey(task.anchor) === key,
			)
		) {
			return false;
		}

		queue.push({ type: "SET_ANCHOR", anchor });
		return true;
	};

	// handle pagination on scroll
	// return true if pagination was triggered
	const attemptPagination = (delta: number) => {
		const el = scrollEl();
		if (!el) return;

		const msgs = timeline.messages;
		if (!msgs) return;

		const atTop = el.scrollTop < PAGINATE_THRESHOLD;
		const atBottom =
			el.scrollHeight - el.scrollTop - el.clientHeight < PAGINATE_THRESHOLD;

		if (atTop && delta < 0) {
			if (msgs.has_backwards) {
				const len = calculatePaginateLen();
				const idx = Math.min(len, msgs.items.length - 1);
				const anchor: MessageListAnchor = {
					type: "backwards",
					limit: calculateSliceLen(),
					message_id: msgs.items[idx]?.id,
				};
				return pushAnchor(anchor);
			}
		} else if (atBottom && delta > 0) {
			if (msgs.has_forward) {
				const len = calculatePaginateLen();
				const idx = Math.max(0, msgs.items.length - len);
				const anchor: MessageListAnchor = {
					type: "forwards",
					limit: calculateSliceLen(),
					message_id: msgs.items[idx]?.id,
				};
				return pushAnchor(anchor);
			}
		}

		return false;
	};

	// Track the replying message relative to the viewport, not the overscan or
	// raw scroll offsets (which change when pagination replaces the slice).
	const replyPosition = () => {
		const source = ch.reply_jump_source;
		const el = scrollEl();
		if (!source || !el || virt.accessLoading()) return;
		const index = timeline.items.findIndex(
			(item) => item.type === "message" && item.message.id === source,
		);
		if (index === -1) return;
		const height = el.clientHeight - timeline.composerHeight();
		if (height <= 0) return;
		if (index < virt.getIndexAtScrollTop(el.scrollTop)) return "above";
		if (index > virt.getIndexAtScrollTop(el.scrollTop + height - 1)) {
			return "below";
		}
		return "visible";
	};

	let lastReplyPosition: ReturnType<typeof replyPosition>;
	const resetReplyPosition = () => {
		lastReplyPosition = replyPosition();
	};
	createEffect(on(() => ch.reply_jump_source, resetReplyPosition));
	timeline.events.on("paginate", resetReplyPosition);

	// debounce/throttle handleScroll to only recalculate once per
	// requestAnimationFrame, since theres no point in doing more calculations that the
	// browser cant render
	let redrawRequested = false;
	const handleScroll = () => {
		const el = scrollEl();
		if (!el) return;

		const delta = el.scrollTop - timeline.scrollTop;
		timeline.scrollTop = el.scrollTop;

		const position = replyPosition();
		if (
			position &&
			lastReplyPosition &&
			position !== lastReplyPosition &&
			!virt.scrollState.pending &&
			!virt.scrollState.target
		) {
			chUpdate("reply_jump_source", undefined);
		}
		lastReplyPosition = position;

		// a settling user scroll (e.g. PageUp/PageDown) may trigger pagination,
		// but never paginate while a jump is pending or settling onto its target
		if (
			(!queue.active || virt.scrollState.settling) &&
			!virt.scrollState.pending &&
			!virt.scrollState.target
		) {
			attemptPagination(delta);
		}

		if (!redrawRequested) {
			requestAnimationFrame(() => {
				virt.refreshVisibleRows();
				redrawRequested = false;
			});
			redrawRequested = true;
		}
	};

	// handle terminal events on scrollend event.
	const handleScrollEnd = () => {
		const el = scrollEl();
		if (!el) return;
		timeline.events.emit("scrollPosition", el.scrollTop);

		const scrollIndex = virt.getIndexAtScrollTop(el.scrollTop);
		timeline.events.emit("scrollIndex", scrollIndex);

		const msgs = timeline.messages;
		if (!msgs) return;

		const atTop = el.scrollTop < PAGINATE_THRESHOLD;
		const atBottom =
			el.scrollHeight - el.scrollTop - el.clientHeight < PAGINATE_THRESHOLD;

		if (atTop) {
			if (!msgs.has_backwards) {
				timeline.events.emit("scrollTop");
			}
		} else if (atBottom) {
			if (!msgs.has_forward) {
				timeline.events.emit("scrollBottom");
			}
		}
	};

	forwardCommands(virt, calculateSliceLen);

	timeline.commands.listen((e) => {
		log.debug("command", e.name, e.details ?? "(null)");
	});

	timeline.events.listen((e) => {
		log.debug("event", e.name, e.details ?? "(null)");
	});

	// fetch initial messages
	const init = () => {
		virt.beginJump();

		// when reopening a channel the saved position replaces the anchor's default
		// scroll, which would otherwise override it (and the message centering for
		// `context` anchors)
		if (timeline.messages !== null) {
			queue.push(
				{
					type: "SET_ANCHOR",
					anchor: timeline.anchor,
					jumpTarget: { type: "exact", top: timeline.scrollTop },
				},
				{ type: "SCROLL_EXACT", top: timeline.scrollTop },
			);
		} else {
			const sliceLen = calculateSliceLen();
			const anchor: MessageListAnchor =
				timeline.anchor.limit < sliceLen
					? { ...timeline.anchor, limit: sliceLen }
					: timeline.anchor;
			queue.push(
				{
					type: "SET_ANCHOR",
					anchor,
					jumpTarget: getInitialJumpTarget(anchor),
				},
				getInitialScrollTask(anchor),
			);
		}
	};

	init();

	// PERF: use { passive: true } for onscroll event?

	return (
		<div
			class="timeline"
			role="log"
			tabindex={-1}
			ref={setScrollEl}
			style={{ "padding-bottom": `${timeline.composerHeight()}px` }}
			onScrollEnd={handleScrollEnd}
			onScroll={handleScroll}
			onWheel={clearAutoReadSuppression}
			onTouchMove={clearAutoReadSuppression}
			onPointerDown={clearAutoReadSuppression}
			onKeyDown={(e) => {
				if (e.key === "Escape" && ch.reply_jump_source) return;
				clearAutoReadSuppression();
			}}
		>
			<Show
				when={!virt.accessLoading()}
				fallback={
					<div class="timeline-skeletons">
						<MessageSkeletons />
					</div>
				}
			>
				<div
					class="timeline-items"
					style={{
						height: `${virt.accessTotalSize()}px`,
					}}
				>
					<Key each={virt.accessVisibleRows()} by={(row) => row.item.key}>
						{(row) => {
							const handleRef = (ref: HTMLDivElement) => {
								ro.observe(ref);
								onCleanup(() => ro.unobserve(ref));

								createEffect(() => {
									const item = row().item;
									if (
										item.type === "message" &&
										item.message.id === hl.pending
									) {
										highlight(ref.children[0]);
										hl.reset();
									}
								});
							};

							return (
								<div
									class="timeline-item"
									data-index={row().index}
									data-key={row().item.key}
									data-size={row().size}
									style={{
										transform: `translateY(${row().offset}px)`,
									}}
									ref={handleRef}
								>
									<TimelineItem2 channel={props.channel} item={row().item} />
								</div>
							);
						}}
					</Key>
					<MessageToolbarMount />
				</div>
			</Show>
		</div>
	);
};

// listen for timeline commands and map them to tasks
function forwardCommands(
	virt: TimelineVirtualizer,
	calculateSliceLen: () => number,
) {
	const timeline = useTimeline();

	timeline.commands.on("scrollBy", (data) => {
		virt.queue.push({
			type: "SCROLL_BY",
			px: data.px,
			smooth: data.smooth,
		});
	});

	timeline.commands.on("ackMessage", (data) => {
		timeline.readMarkerId = data.message_id;

		if (!timeline.messages?.contains(data.message_id)) return;

		// update anchor to rerender
		// NOTE: maybe i should have a dedicated RERENDER task (with option to skip message fetch?)
		virt.queue.push({
			type: "SET_ANCHOR",
			anchor: timeline.anchor,
			stabilize_message_id: data.stabilize_message_id,
		});
	});

	timeline.commands.on("jumpToBottom", (data) => {
		virt.beginJump();
		const atLiveTail =
			timeline.messages !== null && !timeline.messages.has_forward;
		if (atLiveTail) {
			virt.queue.push({
				type: "SCROLL_BOTTOM",
				smooth: data.smooth,
			});
		} else {
			virt.queue.push(
				{
					type: "SET_ANCHOR",
					anchor: { type: "backwards", limit: calculateSliceLen() },
					jumpTarget: { type: "bottom" },
				},
				{
					type: "SCROLL_BOTTOM",
					smooth: false,
				},
			);
		}
	});

	timeline.commands.on("jumpToTop", (data) => {
		virt.beginJump();
		const atStart =
			timeline.messages !== null && !timeline.messages.has_backwards;
		if (atStart) {
			virt.queue.push({
				type: "SCROLL_TOP",
				smooth: data.smooth,
			});
		} else {
			virt.queue.push(
				{
					type: "SET_ANCHOR",
					anchor: { type: "forwards", limit: calculateSliceLen() },
					jumpTarget: { type: "top" },
				},
				{
					type: "SCROLL_TOP",
					smooth: false,
				},
			);
		}
	});

	timeline.commands.on("jumpToMessage", (data) => {
		const msgs = timeline.messages;
		const existingIdx = msgs
			? msgs.items.findIndex((m) => m.id === data.message_id)
			: -1;
		const hasContextAround =
			msgs !== null &&
			existingIdx !== -1 &&
			(!msgs.has_backwards || existingIdx >= 10) &&
			(!msgs.has_forward || msgs.items.length - 1 - existingIdx >= 10);

		virt.beginJump();
		if (hasContextAround) {
			virt.queue.push({
				type: "SCROLL_MESSAGE",
				message_id: data.message_id,
				smooth: data.smooth,
			});
		} else {
			virt.queue.push(
				{
					type: "SET_ANCHOR",
					anchor: {
						type: "context",
						limit: calculateSliceLen(),
						message_id: data.message_id,
					},
					jumpTarget: { type: "message", message_id: data.message_id },
				},
				{
					type: "SCROLL_MESSAGE",
					message_id: data.message_id,
					smooth: false,
				},
			);
		}
		if (data.highlight) {
			virt.queue.push({
				type: "HIGHLIGHT",
				message_id: data.message_id,
			});
		}
	});
}

export const TimelineItem2 = (props: {
	channel: ChannelT;
	item: TimelineItemT2;
}) => {
	const roomMembersService = useRoomMembers();
	const [ch] = useChannel()!;
	const flumes = useFlumes();
	const currentUser = useCurrentUser();
	const room_member = roomMembersService.useMember(
		() => props.channel.room_id ?? "",
		() => currentUser()?.id ?? "",
	);

	// TODO: create a hook for this
	// PERF: cache globally (maybe store directly in message object?)
	const is_mentioned = createMemo(() => {
		if (props.item.type !== "message") return false;
		const me = currentUser();
		if (!me) return false;
		const mentions = (props.item.message as any).mentions as
			| {
					users?: Array<{ id: string }>;
					everyone?: boolean;
					roles?: Array<{ id: string }>;
			  }
			| undefined;
		if (!mentions) return false;

		if (mentions.users?.some((u) => u.id === me.id)) {
			return true;
		}
		if (mentions.everyone) {
			return true;
		}
		const rm = room_member();
		if (rm && mentions.roles) {
			for (const role of mentions.roles) {
				if (rm.roles.some((r) => r === role.id)) {
					return true;
				}
			}
		}
		return false;
	});

	const isSelected = createMemo(() => {
		if (props.item.type !== "message") return false;
		const selected = ch.selectedMessages;
		return selected?.includes(props.item.message.id) ?? false;
	});

	const hasFlume = createMemo(() => {
		if (props.item.type !== "message") return false;
		return flumes.cache.has(props.item.key);
	});

	return (
		<li
			data-message-id={
				props.item.type === "message" ? props.item.message.id : undefined
			}
			data-focus-ring-padding-block={
				props.item.type === "message" && props.item.separate ? "8" : undefined
			}
			tabIndex={props.item.type === "message" ? -1 : undefined}
			classList={{
				mentioned: is_mentioned(),
				flume: hasFlume(),
				selected: isSelected(),
				"reply-target":
					props.item.type === "message" &&
					props.item.message.id === ch.reply_id,
				automodded:
					props.item.type === "message" && !!props.item.message.automodded,
			}}
		>
			<Switch>
				<Match when={props.item.type === "message" && props.item}>
					{(item) => (
						<MessageView message={item().message} separate={item().separate} />
					)}
				</Match>
				<Match when={props.item.type === "info"}>
					<TimelineHeader channel={props.channel} />
				</Match>
				<Match when={props.item.type === "divider" && props.item}>
					{(item) => (
						<div
							class="timeline-divider"
							classList={{ unread: item().unread, time: !!item().date }}
						>
							<Show when={item().unread}>
								<div class="new">new</div>
							</Show>
							<hr />
							<Show when={item().date}>
								{(d) => (
									<>
										<time datetime={d().toISOString()}>
											{d().toDateString()}
										</time>
										<hr />
									</>
								)}
							</Show>
							<Show when={item().unread}>
								<div class="new hidden">new</div>
							</Show>
						</div>
					)}
				</Match>
				<Match when={props.item.type === "skeletons"}>
					<div class="spacer">
						<MessageSkeletons />
					</div>
				</Match>
				<Match when={props.item.type === "spacer-mini"}>
					<div class="spacer-mini"></div>
				</Match>
			</Switch>
		</li>
	);
};

const TimelineHeader = (props: { channel: ChannelT }) => {
	const me = useCurrentUser();

	const isDm = () => props.channel.type === "Dm";

	// TODO: see ChatHeader
	const isAutoName = () =>
		props.channel.name === "thread" && !!props.channel.auto_name;

	const name = () => channelDisplayName(props.channel);

	const other = createMemo(() => {
		if (!isDm()) return null;
		const other = props.channel.recipients?.find((a) => a.id !== me()?.id);
		if (!other) return null;
		return other;
	});

	return (
		<div class="timeline-header">
			<header>
				<Switch>
					<Match when={other()}>
						{(recipient) => (
							<>
								<Avatar user={recipient()} />
								<h1>{recipient().name}</h1>
								<p>
									This is the start of your direct message history with{" "}
									<b>{recipient().name}</b>.
								</p>
							</>
						)}
					</Match>
					<Match when={isDm()}>
						<h1>unknown user</h1>
						<p>
							This is the start of your direct message history with{" "}
							<span class="unknown">unknown user</span>.
						</p>
					</Match>
					<Match when={true}>
						<h1 classList={{ "name-automatic": isAutoName() }}>{name()}</h1>
						<p>
							This is the start of {name()}.{" "}
							<Show when={channelDescription(props.channel)}>
								{(desc) => (
									<Markdown
										content={desc()}
										classList={{
											"description-automatic": isAutoDescription(props.channel),
										}}
									/>
								)}
							</Show>
						</p>
					</Match>
				</Switch>
			</header>
		</div>
	);
};
