import { type Accessor, createSignal, onCleanup } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { type MessageListAnchor, useMessages } from "@/api";
import type { ChannelT } from "@/types";
import { logger } from "@/utils/logger";
import { Queue } from "@/utils/queue";
import { useTimeline } from "./timeline-context";
import {
	estimateSize,
	renderTimeline2,
	type TimelineItemT2,
	type VirtualItem,
	type VirtualizerLayout,
} from "./util";

// TODO: finetune these consts
export const PAGINATE_THRESHOLD = 800; // TODO: calculate dynamically
export const OVERSCAN = 20;
export const HIGHLIGHT_TIMEOUT = 3000;
export const STICKY_THRESHOLD = 80;
/** how long a scroll target is kept alive after landing on it */
export const SCROLL_TARGET_TTL = 1500;
/** quiet time after the last scroll event that counts as "settled" */
export const SCROLL_SETTLE_IDLE_MS = 100;
/** how long to wait for a scroll to start before giving up on it */
export const SCROLL_SETTLE_START_MS = 100;
/** hard cap for waiting on a single scroll to settle */
export const SCROLL_SETTLE_TIMEOUT_MS = 1000;
/** fallback for WAIT when requestAnimationFrame is paused (hidden tab) */
export const WAIT_FALLBACK_MS = 250;

export type JumpTarget =
	| { type: "message"; message_id: string }
	| { type: "bottom" }
	| { type: "top" }
	| { type: "exact"; top: number };

// TODO(?): AWAIT_{LAYOUT,PAINT} tasks for sync?
export type TimelineTask =
	| {
			type: "SET_ANCHOR";
			anchor: MessageListAnchor;
			stabilize_message_id?: string;
			jumpTarget?: JumpTarget;
	  }
	| { type: "RESIZE" }
	| { type: "HIGHLIGHT"; message_id: string }
	| { type: "SCROLL_TOP"; smooth?: boolean }
	| { type: "SCROLL_BOTTOM"; smooth?: boolean }
	| { type: "SCROLL_MESSAGE"; message_id: string; smooth?: boolean }
	| { type: "SCROLL_EXACT"; top: number }
	| { type: "SCROLL_BY"; px: number; smooth?: boolean }
	| { type: "WAIT"; frames?: number };

export interface TimelineVirtualizerOptions {
	scrollEl: Accessor<HTMLElement | null>;
	channel: ChannelT;
}

export interface TimelineScrollState {
	/** a jump is queued: suppress scroll compensation from height changes */
	pending: boolean;
	/** a smooth scroll is in flight: pagination may still be requested */
	settling: boolean;
	/** message to re-center on after height changes */
	target: null | { message_id: string };
}

export interface TimelineVirtualizer {
	queue: Queue<TimelineTask>;
	highlighter: HighlighterState;
	accessLoading: Accessor<boolean>;
	accessTotalSize: Accessor<number>;
	accessVisibleRows: Accessor<VirtualItem[]>;
	measurements: Map<string, number>;
	scrollState: TimelineScrollState;
	/** mark a jump as queued (suppresses resize compensation) */
	beginJump: () => void;
	/** drop pending/target scroll state, e.g. when the user takes over */
	clearScrollState: () => void;
	refreshVisibleRows: () => void;
	getIndexAtScrollTop: (scrollTop: number) => number;
}

export interface HighlighterState {
	timer: null | number;
	pending: string | null;
	reset(): void;
	mark(id: string): void;
}

const log = logger.for("timeline/virtualizer");

type ScrollSettleReason =
	| "scrollend"
	| "idle"
	| "timeout"
	| "no-movement"
	| "aborted";

/**
 * resolve once a scroll (usually smooth) has stopped moving. resolves early with
 * "no-movement" if nothing starts within SCROLL_SETTLE_START_MS.
 */
function waitForScrollSettle(
	el: HTMLElement,
	signal?: AbortSignal,
): Promise<ScrollSettleReason> {
	if (signal?.aborted) return Promise.resolve("aborted");

	return new Promise((resolve) => {
		let started = false;
		let settled = false;
		let idleTimer: number | undefined;
		let startTimer: number | undefined;
		let timeoutTimer: number | undefined;

		const finish = (reason: ScrollSettleReason) => {
			if (settled) return;
			settled = true;
			el.removeEventListener("scrollend", onScrollEnd);
			el.removeEventListener("scroll", onScroll);
			signal?.removeEventListener("abort", onAbort);
			if (idleTimer !== undefined) window.clearTimeout(idleTimer);
			if (startTimer !== undefined) window.clearTimeout(startTimer);
			if (timeoutTimer !== undefined) window.clearTimeout(timeoutTimer);
			resolve(reason);
		};

		const onAbort = () => finish("aborted");

		const onScroll = () => {
			if (settled) return;
			started = true;
			if (startTimer !== undefined) window.clearTimeout(startTimer);
			startTimer = undefined;
			if (idleTimer !== undefined) window.clearTimeout(idleTimer);
			// fallback for engines without scrollend
			idleTimer = window.setTimeout(
				() => finish("idle"),
				SCROLL_SETTLE_IDLE_MS,
			);
		};

		// ignore stale scrollend events from a previous scroll
		const onScrollEnd = () => {
			if (started) finish("scrollend");
		};

		el.addEventListener("scrollend", onScrollEnd);
		el.addEventListener("scroll", onScroll, { passive: true });
		signal?.addEventListener("abort", onAbort, { once: true });
		startTimer = window.setTimeout(
			() => finish("no-movement"),
			SCROLL_SETTLE_START_MS,
		);
		timeoutTimer = window.setTimeout(
			() => finish("timeout"),
			SCROLL_SETTLE_TIMEOUT_MS,
		);
	});
}

export const createTimelineHighlighter = (): HighlighterState => {
	const [pending, setPending] = createSignal<string | null>(null);
	let timer: number | null = null;

	const reset = () => {
		if (timer) {
			clearTimeout(timer);
			timer = null;
		}
		setPending(null);
	};

	const mark = (id: string) => {
		if (timer) {
			clearTimeout(timer);
		}
		setPending(id);
		timer = window.setTimeout(() => {
			setPending(null);
			timer = null;
		}, HIGHLIGHT_TIMEOUT);
	};

	return {
		get timer() {
			return timer;
		},
		get pending() {
			return pending();
		},
		reset,
		mark,
	};
};

export const createTimelineVirtualizer = (
	options: TimelineVirtualizerOptions,
): TimelineVirtualizer => {
	const messages = useMessages();
	const timeline = useTimeline();
	const highlighter = createTimelineHighlighter();
	const scrollState: TimelineScrollState = {
		pending: false,
		settling: false,
		target: null,
	};
	let scrollTargetTimer: null | number = null;
	const clearScrollTarget = () => {
		scrollState.target = null;
		if (scrollTargetTimer !== null) {
			clearTimeout(scrollTargetTimer);
			scrollTargetTimer = null;
		}
	};
	const clearScrollState = () => {
		scrollState.pending = false;
		clearScrollTarget();
	};
	onCleanup(clearScrollTarget);

	const [loading, setLoading] = createSignal(true);
	const [totalSize, setTotalSize] = createSignal(0);
	const [visibleRows, setVisibleRows] = createStore([] as VirtualItem[]);

	let hasLoaded = false;
	const measurements = new Map<string, number>();

	const settleScroll = async (
		el: HTMLElement,
		allowPagination: boolean,
		signal?: AbortSignal,
	) => {
		if (allowPagination) scrollState.settling = true;
		try {
			return await waitForScrollSettle(el, signal);
		} finally {
			if (allowPagination) scrollState.settling = false;
		}
	};

	const getSize = (item: TimelineItemT2) => {
		let s = measurements.get(item.key);

		if (s === undefined) {
			s = estimateSize(item);
			measurements.set(item.key, s);
		}

		return s;
	};

	const calculateLayout = (): VirtualizerLayout => {
		const items = timeline.items;
		const el = options.scrollEl();
		const containerHeight = el ? el.clientHeight : 0;

		// calculate sizes and offsets
		const sizes = new Float64Array(items.length);
		const offsets = new Float64Array(items.length);
		let totalSize = 0;
		for (let i = 0; i < items.length; i++) {
			const s = getSize(items[i]);
			sizes[i] = s;
			offsets[i] = totalSize;
			totalSize += s;
		}

		let finalTotalSize = totalSize;
		if (totalSize < containerHeight) {
			const offset = containerHeight - totalSize;
			for (let i = 0; i < offsets.length; i++) {
				offsets[i] += offset;
			}
			finalTotalSize = containerHeight;
		}

		return { sizes, offsets, totalSize: finalTotalSize };
	};

	let cachedLayout: VirtualizerLayout = calculateLayout();
	let cachedRange: Array<VirtualItem> | undefined;

	// PERF: cache calculateLayout and calculateRange more aggressively
	// solidjs makes fine grained deps easy, but im not sure if i can use solid here? at least for something where timing is this critical.

	const calculateRange = (scrollTopOverride?: number): Array<VirtualItem> => {
		const el = options.scrollEl();
		if (!el) throw new Error("scrollEl() is null");

		const items = timeline.items;
		if (items.length === 0) return [];
		const { sizes, offsets } = cachedLayout;

		// calculate visible items
		const vh = el.clientHeight;
		const maxSt = Math.max(0, cachedLayout.totalSize - vh);
		const st = Math.min(Math.max(0, scrollTopOverride ?? el.scrollTop), maxSt);

		// PERF: use binary search
		let start = offsets.findIndex((o) => o > st);
		start = start === -1 ? items.length - 1 : start - 1;

		let end = offsets.findIndex((o) => o > st + vh);
		end = end === -1 ? items.length - 1 : end - 1;

		start = Math.max(0, start - OVERSCAN);
		end = Math.min(items.length - 1, end + OVERSCAN);

		const visible: Array<VirtualItem> = [];
		for (let i = start; i <= end; i++) {
			visible.push({
				index: i,
				item: items[i],
				offset: offsets[i],
				size: sizes[i],
				key: items[i].key,
			});
		}

		return visible;
	};

	const syncVisibleRows = (
		nextRange: Array<VirtualItem>,
		layoutChanged: boolean,
	) => {
		if (
			!layoutChanged &&
			cachedRange &&
			cachedRange.length === nextRange.length &&
			(nextRange.length === 0 ||
				(cachedRange[0].key === nextRange[0].key &&
					cachedRange[cachedRange.length - 1].key ===
						nextRange[nextRange.length - 1].key))
		) {
			return;
		}
		cachedRange = nextRange;
		setVisibleRows(reconcile(cachedRange, { key: "key", merge: true }));
	};

	// TEMP: compat
	const scrollEl = options.scrollEl;

	const indexAtScrollTop = (layout: VirtualizerLayout, scrollTop: number) => {
		const { offsets } = layout;
		if (offsets.length === 0) return -1;

		let idx = offsets.findIndex((o) => o > scrollTop);
		idx = idx === -1 ? offsets.length - 1 : idx - 1;
		return Math.max(0, idx);
	};

	const findMessageIndex = (items: TimelineItemT2[], message_id: string) => {
		const exact = items.findIndex(
			(x) => x.type === "message" && x.message.id === message_id,
		);
		if (exact !== -1) return { index: exact, exact: true };

		// fallback for deleted messages: land on the nearest message after (or last)
		const next = items.findIndex(
			(x) => x.type === "message" && x.message.id > message_id,
		);
		if (next !== -1) return { index: next, exact: false };

		for (let i = items.length - 1; i >= 0; i--) {
			if (items[i].type === "message") return { index: i, exact: false };
		}
		return { index: -1, exact: false };
	};

	const queue = new Queue(async (task: TimelineTask, abortSignal) => {
		log.debug("execute task", task);

		switch (task.type) {
			case "SET_ANCHOR": {
				const el = scrollEl();
				if (!el) return;

				// TODO: show skeletons while fetching initial messages
				const messageRange = await messages.fetchSlice(
					options.channel.id,
					task.anchor,
				);
				if (abortSignal.aborted) return;

				// update timeline
				const rendered = renderTimeline2(
					messageRange,
					timeline.readMarkerId ?? null,
				);

				log.debug("update timeline", rendered);

				// capture scrollTop and reference item BEFORE mutating totalSize, so
				// browser clamping on container shrink cannot corrupt the scroll delta
				const prevScrollTop = el.scrollTop;
				let refKey: string | undefined;
				let refOffsetOld: number | undefined;

				if (!task.jumpTarget && !scrollState.pending) {
					const renderedKeys = new Set(rendered.map((x) => x.key));
					if (task.stabilize_message_id) {
						const candidate = `message-${task.stabilize_message_id}`;
						if (renderedKeys.has(candidate)) refKey = candidate;
					}
					if (!refKey && timeline.items.length > 0) {
						const topIdx = indexAtScrollTop(cachedLayout, prevScrollTop);
						for (let i = Math.max(0, topIdx); i < timeline.items.length; i++) {
							const item = timeline.items[i];
							if (item.type === "message" && renderedKeys.has(item.key)) {
								refKey = item.key;
								break;
							}
						}
					}
					if (
						!refKey &&
						"message_id" in task.anchor &&
						task.anchor.message_id
					) {
						const candidate = `message-${task.anchor.message_id}`;
						if (renderedKeys.has(candidate)) refKey = candidate;
					}

					if (refKey) {
						const refIdxOld = timeline.items.findIndex((x) => x.key === refKey);
						if (refIdxOld !== -1) {
							refOffsetOld = cachedLayout.offsets[refIdxOld];
						}
					}
				}

				timeline.anchor = task.anchor;
				timeline.messages = messageRange;
				timeline.items = rendered;

				cachedLayout = calculateLayout();

				const vh = el.clientHeight;
				let nextScrollTop: number | undefined;
				let scrollToBottom = false;
				let rangeScrollTop = prevScrollTop;

				if (task.jumpTarget) {
					switch (task.jumpTarget.type) {
						case "top": {
							nextScrollTop = 0;
							rangeScrollTop = 0;
							break;
						}
						case "bottom": {
							scrollToBottom = true;
							rangeScrollTop = Math.max(0, cachedLayout.totalSize - vh);
							break;
						}
						case "exact": {
							nextScrollTop = Math.max(0, task.jumpTarget.top);
							rangeScrollTop = Math.min(
								nextScrollTop,
								Math.max(0, cachedLayout.totalSize - vh),
							);
							break;
						}
						case "message": {
							const found = findMessageIndex(
								timeline.items,
								task.jumpTarget.message_id,
							);
							if (found.index !== -1) {
								const targetTop = Math.max(
									0,
									cachedLayout.offsets[found.index] -
										vh / 2 +
										cachedLayout.sizes[found.index] / 2,
								);
								nextScrollTop = targetTop;
								rangeScrollTop = targetTop;
							}
							break;
						}
					}
				} else if (refKey !== undefined && refOffsetOld !== undefined) {
					const newIdx = timeline.items.findIndex((x) => x.key === refKey);
					if (newIdx !== -1) {
						const refOffsetNew = cachedLayout.offsets[newIdx];
						nextScrollTop = Math.max(
							0,
							prevScrollTop + (refOffsetNew - refOffsetOld),
						);
						rangeScrollTop = nextScrollTop;
						log.debug("stabilize scroll", {
							refKey,
							refOffsetOld,
							refOffsetNew,
							prevScrollTop,
							nextScrollTop,
						});
					}
				}

				// mount rows for the NEW scroll position before adjusting scrollTop
				setTotalSize(cachedLayout.totalSize);
				syncVisibleRows(calculateRange(rangeScrollTop), true);

				if (!hasLoaded) {
					hasLoaded = true;
					setLoading(false);
				}

				if (scrollToBottom) {
					el.scrollTop = el.scrollHeight;
				} else if (nextScrollTop !== undefined) {
					el.scrollTop = nextScrollTop;
				}

				// Prepending a page increases scrollTop even while reading upwards.
				// Measure subsequent movement from the browser's compensated position.
				timeline.scrollTop = el.scrollTop;
				timeline.events.emit("paginate", task.anchor);

				break;
			}
			case "RESIZE": {
				const el = scrollEl();
				if (!el) return;

				// capture scrollTop and sticky state BEFORE mutating totalSize so
				// browser clamping cannot cause double compensation
				const prevLayout = cachedLayout;
				const prevScrollTop = el.scrollTop;
				const vh = el.clientHeight;
				const wasAtBottom =
					!timeline.messages?.has_forward &&
					el.scrollHeight - prevScrollTop - vh < STICKY_THRESHOLD;
				const prevIdx = indexAtScrollTop(prevLayout, prevScrollTop);
				const refKey = timeline.items[prevIdx]?.key;
				const refOffsetOld =
					prevIdx === -1 ? undefined : prevLayout.offsets[prevIdx];

				cachedLayout = calculateLayout();

				let nextScrollTop: number | undefined;
				let stickToBottom = false;
				let rangeScrollTop = prevScrollTop;

				const computeCompensatedTop = () => {
					if (refKey === undefined || refOffsetOld === undefined) return;
					const nextIdx = timeline.items.findIndex((x) => x.key === refKey);
					if (nextIdx !== -1) {
						const delta = cachedLayout.offsets[nextIdx] - refOffsetOld;
						if (Math.abs(delta) >= 0.5) {
							nextScrollTop = Math.max(0, prevScrollTop + delta);
							rangeScrollTop = nextScrollTop;
						}
					}
				};

				if (scrollState.pending) {
					// a queued jump owns the scroll position
				} else if (scrollState.target) {
					// keep the jumped-to message centered as heights change
					const target = scrollState.target;
					const found = findMessageIndex(timeline.items, target.message_id);
					if (found.index === -1) {
						log.warn("RESIZE lost its scroll target", target);
						clearScrollTarget();
						computeCompensatedTop();
					} else {
						const targetTop = Math.max(
							0,
							cachedLayout.offsets[found.index] -
								vh / 2 +
								cachedLayout.sizes[found.index] / 2,
						);
						rangeScrollTop = targetTop;
						if (Math.abs(targetTop - prevScrollTop) > 1) {
							nextScrollTop = targetTop;
						}
					}
				} else if (wasAtBottom) {
					stickToBottom = true;
					rangeScrollTop = Math.max(0, cachedLayout.totalSize - vh);
				} else {
					computeCompensatedTop();
				}

				setTotalSize(cachedLayout.totalSize);
				syncVisibleRows(calculateRange(rangeScrollTop), true);

				if (stickToBottom) {
					el.scrollTo({ top: el.scrollHeight, behavior: "instant" });
				} else if (nextScrollTop !== undefined) {
					el.scrollTo({ top: nextScrollTop, behavior: "instant" });
				}
				timeline.scrollTop = el.scrollTop;

				break;
			}
			case "HIGHLIGHT": {
				highlighter.mark(task.message_id);
				break;
			}
			case "SCROLL_TOP": {
				const el = scrollEl();
				if (el) {
					clearScrollState();
					el.scrollTo({
						top: 0,
						behavior: task.smooth ? "smooth" : "auto",
					});
					if (task.smooth) {
						const reason = await settleScroll(el, false, abortSignal);
						if (reason === "aborted") break;
					}
					syncVisibleRows(calculateRange(), false);
				}
				break;
			}
			case "SCROLL_BOTTOM": {
				const el = scrollEl();
				if (el) {
					clearScrollState();
					el.scrollTo({
						top: el.scrollHeight,
						behavior: task.smooth ? "smooth" : "auto",
					});
					if (task.smooth) {
						const reason = await settleScroll(el, false, abortSignal);
						if (reason === "aborted") break;
					}
					syncVisibleRows(calculateRange(), false);
				}
				break;
			}
			case "SCROLL_MESSAGE": {
				clearScrollState();
				const found = findMessageIndex(timeline.items, task.message_id);
				if (found.index === -1) {
					log.warn("couldn't find message for SCROLL_MESSAGE", task);
					break;
				}

				const el = options.scrollEl();
				if (!el) break;

				const resolvedItem = timeline.items[found.index];
				const targetMessageId =
					resolvedItem.type === "message"
						? resolvedItem.message.id
						: task.message_id;

				cachedLayout = calculateLayout();
				const { offsets, sizes } = cachedLayout;
				// align message to center of view
				const vh = el.clientHeight;
				const itemOffset = offsets[found.index];
				const itemSize = sizes[found.index];
				const targetTop = Math.max(0, itemOffset - vh / 2 + itemSize / 2);

				// always track the target so later height changes re-center it instead
				// of pushing it out of view (even when already within 1px)
				scrollState.target = { message_id: targetMessageId };

				if (Math.abs(targetTop - el.scrollTop) > 1) {
					el.scrollTo({
						top: targetTop,
						behavior: task.smooth ? "smooth" : "auto",
					});

					if (task.smooth) {
						let reason = await settleScroll(el, false, abortSignal);
						if (reason === "aborted") break;
						if (reason === "no-movement") {
							el.scrollTo({ top: targetTop, behavior: "smooth" });
							reason = await settleScroll(el, false, abortSignal);
							if (reason === "aborted") break;
						}
						if (reason === "no-movement") {
							log.warn(
								"SCROLL_MESSAGE smooth scroll did not start; scrolling instantly",
								{
									message_id: task.message_id,
									scrollTop: el.scrollTop,
									targetTop,
								},
							);
							el.scrollTo({ top: targetTop, behavior: "auto" });
						}
					}
					syncVisibleRows(calculateRange(), false);
				}

				if (scrollState.target?.message_id === targetMessageId) {
					if (scrollTargetTimer !== null) clearTimeout(scrollTargetTimer);
					scrollTargetTimer = window.setTimeout(() => {
						scrollTargetTimer = null;
						scrollState.target = null;
					}, SCROLL_TARGET_TTL);
				}
				break;
			}
			case "SCROLL_EXACT": {
				const el = scrollEl();
				if (!el) break;

				clearScrollState();
				const maxTop = Math.max(0, el.scrollHeight - el.clientHeight);
				el.scrollTo({
					top: Math.min(Math.max(0, task.top), maxTop),
					behavior: "auto",
				});
				syncVisibleRows(calculateRange(), false);
				break;
			}
			case "SCROLL_BY": {
				const el = scrollEl();
				if (el) {
					clearScrollState();
					el.scrollBy({
						top: task.px,
						behavior: task.smooth ? "smooth" : "auto",
					});
					if (task.smooth) await settleScroll(el, true, abortSignal);
				}
				break;
			}
			case "WAIT": {
				if (abortSignal.aborted) break;
				// let the browser commit pending dom updates before continuing
				const frames = Math.max(1, task.frames ?? 1);
				await new Promise<void>((resolve) => {
					let remaining = frames;
					let timer: number | undefined;
					let done = false;
					const finish = () => {
						if (done) return;
						done = true;
						abortSignal.removeEventListener("abort", finish);
						if (timer !== undefined) window.clearTimeout(timer);
						resolve();
					};
					const step = () => {
						if (done) return;
						remaining--;
						if (remaining <= 0) finish();
						else requestAnimationFrame(step);
					};
					abortSignal.addEventListener("abort", finish, { once: true });
					requestAnimationFrame(step);
					// hidden tabs pause rAF: don't stall the queue forever
					timer = window.setTimeout(finish, WAIT_FALLBACK_MS);
				});
				if (!abortSignal.aborted) {
					await new Promise<void>((r) => window.setTimeout(r, 0));
				}
				break;
			}
		}
	});

	const beginJump = () => {
		queue.cancel("jump");
		scrollState.pending = true;
		clearScrollTarget();
	};

	return {
		queue,
		highlighter,
		accessLoading: loading,
		accessTotalSize: totalSize,
		accessVisibleRows: () => visibleRows,
		measurements,
		scrollState,
		beginJump,
		clearScrollState,
		refreshVisibleRows: () => {
			syncVisibleRows(calculateRange(), false);
		},
		getIndexAtScrollTop: (st: number) => indexAtScrollTop(cachedLayout, st),
	};
};
