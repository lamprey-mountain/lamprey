import { type Accessor, createEffect, createSignal, onCleanup } from "solid-js";
import { useKeyboardDnd } from "@/hooks/useKeyboardDnd";
import { createKeybinds } from "@/lib/keybinds";

export type NavItemType = "category" | "channel" | "thread";

export type NavItem = {
	id: string;
	type: NavItemType;
	categoryId: string | null;
	channelId: string | null;
	hasThreads?: boolean;
	unread?: boolean;
	/** info channels link out to an external url and are skipped when navigating */
	info?: boolean;
};

export type KeyboardListProps = {
	items: Accessor<NavItem[]>;
	categories: Accessor<any>;
	selectedId: Accessor<string | null>;
	onToggleCategory: (id: string) => void;
	onSelectChannel: (id: string) => void;
	onDragStart?: (item: NavItem) => boolean;
	onDragTarget?: (item: NavItem, direction: 1 | -1) => boolean;
	onDragConfirm?: () => void;
	onDragCancel?: () => void;
};

export const useChannelNavKeybinds = (props: KeyboardListProps) => {
	let containerEl: HTMLElement | undefined;
	const [focusedId, setFocusedId] = createSignal<string | null>(null);

	const onFocusOut = (e: FocusEvent) => {
		if (containerEl && !containerEl.contains(e.relatedTarget as Node)) {
			setFocusedId(props.selectedId());
		}
	};

	createEffect(() => {
		const id = props.selectedId();
		if (id && (!containerEl || !containerEl.contains(document.activeElement))) {
			setFocusedId(id);
		}
	});

	const rowFor = (id: string) =>
		containerEl?.querySelector<HTMLElement>(`[data-nav-id="${id}"]`);

	const focusItem = (id: string) => {
		setFocusedId(id);
		const focus = () => {
			const el = rowFor(id);
			if (!el) return;
			// focus the channel/thread item itself, not the wrapper <li> (which may
			// contain nested threads, making the focus ring too tall)
			const item = el.querySelector(
				":scope > .channel-link, :scope > .category-header",
			) as HTMLElement | null;
			(item ?? el).focus();
		};
		focus();
		setTimeout(focus, 0);
	};

	const getVisibleCategoryBlocks = () => {
		const blocks: { categoryId: string | null; items: NavItem[] }[] = [];
		let currentBlock: NavItem[] = [];
		let currentCatId: string | null = undefined as any;

		const allItems = props.items();
		for (const item of allItems) {
			if (item.type === "thread") continue;

			if (item.categoryId !== currentCatId) {
				if (currentCatId !== undefined) {
					blocks.push({ categoryId: currentCatId, items: currentBlock });
				}
				currentCatId = item.categoryId;
				currentBlock = [];
			}
			currentBlock.push(item);
		}
		if (currentCatId !== undefined) {
			blocks.push({ categoryId: currentCatId, items: currentBlock });
		}
		return blocks;
	};

	// move the selection to the next/previous channel in the list, optionally
	// only stopping at unread channels (wrapping around when searching)
	const moveChannel = (direction: 1 | -1, unreadOnly: boolean) => {
		const channels = props
			.items()
			.filter((i) => (i.type === "channel" || i.type === "thread") && !i.info);
		if (!channels.length) return;

		const currentId = props.selectedId() ?? focusedId();
		let currentIndex = channels.findIndex((i) => i.id === currentId);
		if (currentIndex === -1) {
			currentIndex = direction === 1 ? -1 : channels.length;
		}

		if (!unreadOnly) {
			const nextIndex = currentIndex + direction;
			if (nextIndex < 0 || nextIndex >= channels.length) return;
			props.onSelectChannel(channels[nextIndex].id);
			return;
		}

		const len = channels.length;
		for (let step = 1; step <= len; step++) {
			const idx = (((currentIndex + direction * step) % len) + len) % len;
			if (idx === currentIndex) break;
			if (channels[idx].unread) {
				props.onSelectChannel(channels[idx].id);
				return;
			}
		}
	};

	const globalBinds = createKeybinds({
		"Alt-ArrowDown": (e) => {
			e.preventDefault();
			moveChannel(1, false);
		},
		"Alt-ArrowUp": (e) => {
			e.preventDefault();
			moveChannel(-1, false);
		},
		"Alt-Shift-ArrowDown": (e) => {
			e.preventDefault();
			moveChannel(1, true);
		},
		"Alt-Shift-ArrowUp": (e) => {
			e.preventDefault();
			moveChannel(-1, true);
		},
	});

	const moveDrag = (sourceId: string, direction: 1 | -1) => {
		const items = props.items();
		const sourceIndex = items.findIndex((i) => i.id === sourceId);
		const source = items[sourceIndex];
		if (!source) return;

		const isTarget = (item: NavItem) => {
			if (item.id === sourceId) return false;
			if (source.type === "category") return item.type === "category";
			if (source.type === "thread") return item.type === "channel";
			return item.type !== "thread";
		};

		for (
			let index = sourceIndex + direction;
			index >= 0 && index < items.length;
			index += direction
		) {
			const candidate = items[index];
			if (isTarget(candidate) && props.onDragTarget?.(candidate, direction)) {
				return;
			}
		}
	};

	let slide: Animation | undefined;
	const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
	const stopSlide = () => {
		slide?.cancel();
		slide = undefined;
	};
	onCleanup(stopSlide);

	const slideRow = (row: HTMLElement, fromTop: number | undefined) => {
		if (fromTop == null || reducedMotion.matches) return;
		const dy = fromTop - row.getBoundingClientRect().top;
		if (!dy) return;
		slide = row.animate(
			[
				{ translate: `var(--drag-offset) ${dy}px` },
				{ translate: "var(--drag-offset) 0" },
			],
			{ duration: 100, easing: "cubic-bezier(.17,.67,.61,1.11)" },
		);
	};

	const keyboardDnd = useKeyboardDnd({
		onStart: () => {
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const current = items.find((i) => i.id === currentId);
			if (!current || !props.onDragStart?.(current)) return null;
			return current.id;
		},
		onMove: (direction, sourceId) => {
			const dir = direction === "down" || direction === "right" ? 1 : -1;
			// Sample the current visual position even on a repeated keypress.
			const top = rowFor(sourceId)?.getBoundingClientRect().top;
			stopSlide();
			moveDrag(sourceId, dir);
			focusItem(sourceId);

			// The preview can remount the row under a different parent.
			const row = rowFor(sourceId);
			if (row) slideRow(row, top);
		},
		onConfirm: (id) => {
			stopSlide();
			props.onDragConfirm?.();
			focusItem(id);
		},
		onCancel: (id, reason) => {
			stopSlide();
			props.onDragCancel?.();
			if (reason === "escape") focusItem(id);
		},
		getContainer: () => containerEl,
	});

	const binds = createKeybinds({
		"Ctrl-d": (e) => keyboardDnd.start(e),
		ArrowDown: (e) => {
			e.preventDefault();
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) {
				if (items.length > 0) focusItem(items[0].id);
				return;
			}

			if (current.type === "thread") {
				const nextThread = items.findIndex(
					(i, idx) =>
						idx > currentIndex &&
						i.type === "thread" &&
						i.channelId === current.channelId,
				);
				if (nextThread !== -1) focusItem(items[nextThread].id);
			} else {
				const nextMain = items.findIndex(
					(i, idx) =>
						idx > currentIndex &&
						(i.type === "category" || i.type === "channel"),
				);
				if (nextMain !== -1) focusItem(items[nextMain].id);
			}
		},
		ArrowUp: (e) => {
			e.preventDefault();
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) return;

			if (current.type === "thread") {
				const prevThreadIdx = items.findLastIndex(
					(i, idx) =>
						idx < currentIndex &&
						i.type === "thread" &&
						i.channelId === current.channelId,
				);
				if (prevThreadIdx !== -1) focusItem(items[prevThreadIdx].id);
			} else {
				const prevMainIdx = items.findLastIndex(
					(i, idx) =>
						idx < currentIndex &&
						(i.type === "category" || i.type === "channel"),
				);
				if (prevMainIdx !== -1) focusItem(items[prevMainIdx].id);
			}
		},
		ArrowRight: (e) => {
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) return;

			if (current.type === "channel" && current.hasThreads) {
				e.preventDefault();
				const firstThreadIdx = items.findIndex(
					(i, idx) =>
						idx > currentIndex &&
						i.type === "thread" &&
						i.channelId === current.channelId,
				);
				if (firstThreadIdx !== -1) focusItem(items[firstThreadIdx].id);
			}
		},
		ArrowLeft: (e) => {
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) return;

			if (current.type === "thread") {
				e.preventDefault();
				const parentChannelIdx = items.findIndex(
					(i) => i.id === current.channelId,
				);
				if (parentChannelIdx !== -1) focusItem(items[parentChannelIdx].id);
			}
		},
		PageDown: (e) => {
			e.preventDefault();
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) return;

			if (current.type === "thread") {
				const lastThreadIdx = items.findLastIndex(
					(i) => i.type === "thread" && i.channelId === current.channelId,
				);
				if (lastThreadIdx !== -1 && lastThreadIdx !== currentIndex) {
					focusItem(items[lastThreadIdx].id);
				}
			} else {
				const blocks = getVisibleCategoryBlocks();
				const blockIdx = blocks.findIndex((b) =>
					b.items.some((i) => i.id === current.id),
				);
				if (blockIdx !== -1) {
					const block = blocks[blockIdx];
					if (!block.items.length) return;
					const lastItem = block.items[block.items.length - 1];
					if (current.id !== lastItem.id) {
						focusItem(lastItem.id);
					} else if (blockIdx + 1 < blocks.length) {
						const nextBlock = blocks[blockIdx + 1];
						focusItem(nextBlock.items[nextBlock.items.length - 1].id);
					}
				}
			}
		},
		PageUp: (e) => {
			e.preventDefault();
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const currentIndex = items.findIndex((i) => i.id === currentId);
			const current = items[currentIndex];
			if (!current) return;

			if (current.type === "thread") {
				const firstThreadIdx = items.findIndex(
					(i) => i.type === "thread" && i.channelId === current.channelId,
				);
				if (firstThreadIdx !== -1 && firstThreadIdx !== currentIndex) {
					focusItem(items[firstThreadIdx].id);
				}
			} else {
				const blocks = getVisibleCategoryBlocks();
				const blockIdx = blocks.findIndex((b) =>
					b.items.some((i) => i.id === current.id),
				);
				if (blockIdx !== -1) {
					const block = blocks[blockIdx];
					if (!block.items.length) return;

					const findFirstChannel = (items: NavItem[]) =>
						items.find((i) => i.type === "channel") || items[0];

					const targetItem = findFirstChannel(block.items);
					if (current.id !== targetItem.id) {
						focusItem(targetItem.id);
					} else if (blockIdx - 1 >= 0) {
						const prevBlock = blocks[blockIdx - 1];
						const prevTarget = findFirstChannel(prevBlock.items);
						focusItem(prevTarget.id);
					}
				}
			}
		},
		"Enter, Space": (e) => {
			e.preventDefault();
			const items = props.items();
			const currentId = focusedId() ?? props.selectedId();
			const current = items.find((i) => i.id === currentId);
			if (!current) return;

			if (current.type === "category") {
				props.onToggleCategory(current.id);
			} else {
				if (containerEl) {
					const el = containerEl.querySelector(`[data-nav-id="${current.id}"]`);
					if (el) {
						const link = el.querySelector("a");
						if (link) {
							(link as HTMLElement).click();
						} else {
							(el as HTMLElement).click();
						}
					}
				}
			}
		},
	});

	const container = (el: HTMLElement) => {
		containerEl = el;
		el.addEventListener("keydown", binds);
		el.addEventListener("focusout", onFocusOut);
		// global shortcuts for jumping between channels
		window.addEventListener("keydown", globalBinds);
		onCleanup(() => {
			el.removeEventListener("keydown", binds);
			el.removeEventListener("focusout", onFocusOut);
			window.removeEventListener("keydown", globalBinds);
		});
	};

	return {
		container,
		focusedId,
	};
};
