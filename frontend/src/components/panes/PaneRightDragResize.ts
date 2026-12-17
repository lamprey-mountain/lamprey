import type { PaneNode } from "./context";
import { createPointerDrag } from "./pointerDrag";
import {
	canSplitAxis,
	clampSplitRatio,
	isSplitNode,
	type SplitPaneNode,
} from "./tree";

const DRAG_THRESHOLD_PX = 5;
const TRAILING_SUPPRESS_MS = 400;

const SKIP_SELECTOR = [
	".contextmenu",
	".modal",
	".floating",
	".dropdown-items",
	"menu",
	"input",
	"textarea",
	'[contenteditable=""]',
	'[contenteditable="true"]',
	'[contenteditable="plaintext-only"]',
	".cm-editor",
	".pane-corner-grip",
].join(",");

export type ResolvedAxisDivider<P> = {
	axis: "horizontal" | "vertical";
	split: SplitPaneNode<P>;
	first: PaneNode<P>;
	second: PaneNode<P>;
	edge: "start" | "end";
};

export type ResolvedRightDragDividers<P> = {
	horizontal: ResolvedAxisDivider<P> | null;
	vertical: ResolvedAxisDivider<P> | null;
};

type AncestorStep<P> = {
	split: SplitPaneNode<P>;
	childIndex: number;
};

type CapturedContextMenu = {
	target: EventTarget | null;
	clientX: number;
	clientY: number;
	screenX: number;
	screenY: number;
	ctrlKey: boolean;
	shiftKey: boolean;
	altKey: boolean;
	metaKey: boolean;
};

function findAncestorPath<P>(
	node: PaneNode<P>,
	targetId: number,
	path: AncestorStep<P>[] = [],
): AncestorStep<P>[] | null {
	if (node.id === targetId) return path;
	if (!isSplitNode(node)) return null;
	for (const [i, child] of node.children.entries()) {
		const found = findAncestorPath(child, targetId, [
			...path,
			{ split: node, childIndex: i },
		]);
		if (found) return found;
	}
	return null;
}

function pickDividerForAxis<P>(
	ancestors: AncestorStep<P>[],
	axis: "horizontal" | "vertical",
	preferEnd: boolean,
): ResolvedAxisDivider<P> | null {
	const targetType =
		axis === "horizontal" ? "split_horizontal" : "split_vertical";
	let fallback: ResolvedAxisDivider<P> | null = null;
	// Prefer the clicked side, falling back to the nearest opposite edge.
	for (const { split, childIndex } of ancestors.slice().reverse()) {
		if (split.type !== targetType) continue;
		for (const end of [preferEnd, !preferEnd]) {
			const index = end ? childIndex : childIndex - 1;
			const first = split.children[index];
			const second = split.children[index + 1];
			if (!first || !second) continue;
			const divider: ResolvedAxisDivider<P> = {
				axis,
				split,
				first,
				second,
				edge: end ? "end" : "start",
			};
			if (end === preferEnd) return divider;
			fallback ??= divider;
		}
	}
	return fallback;
}

export function resolveRightDragDividers<P>(
	root: PaneNode<P> | undefined,
	paneId: number,
	preferRight: boolean,
	preferBottom: boolean,
): ResolvedRightDragDividers<P> {
	if (!root) return { horizontal: null, vertical: null };
	const ancestors = findAncestorPath(root, paneId);
	if (!ancestors || ancestors.length === 0) {
		return { horizontal: null, vertical: null };
	}
	return {
		horizontal: pickDividerForAxis(ancestors, "horizontal", preferRight),
		vertical: pickDividerForAxis(ancestors, "vertical", preferBottom),
	};
}

type ActiveAxisSession<P> = {
	divider: ResolvedAxisDivider<P>;
	firstStartPx: number;
	totalPairPx: number;
	pairWeight: number;
	siblingWeights: Array<{ id: number; weight: number }>;
	mode: "resize_first_px" | "resize_second_px" | "ratio";
};

export type PaneRightDragResizeOptions<P> = {
	paneElements: ReadonlyMap<number, HTMLElement>;
	getRoot: () => PaneNode<P> | undefined;
	getNodeSize: (node: PaneNode<P>) => number | undefined;
	getNodeRatio: (node: PaneNode<P>) => number | undefined;
	isDisabled: () => boolean;
	resizePx: (id: number, px: number) => void;
	resizeRatios: (updates: Array<{ id: number; ratio: number }>) => void;
};

export function createPaneRightDragResizeController<P>(
	opts: PaneRightDragResizeOptions<P>,
) {
	const drag = createPointerDrag({ capture: true, cancelOnEscape: false });
	let captureMenu: ((event: MouseEvent) => void) | undefined;
	let suppressTimer: ReturnType<typeof setTimeout> | undefined;

	const teardownContextSuppress = () => {
		clearTimeout(suppressTimer);
		suppressTimer = undefined;
		captureMenu = undefined;
	};

	const cancel = () => {
		drag.cancel();
		teardownContextSuppress();
	};

	const buildAxisSession = (
		divider: ResolvedAxisDivider<P> | null,
	): ActiveAxisSession<P> | null => {
		if (!divider) return null;
		const firstEl = opts.paneElements.get(divider.first.id);
		const secondEl = opts.paneElements.get(divider.second.id);
		if (!firstEl || !secondEl) return null;

		const isH = divider.axis === "horizontal";
		const firstStartPx = isH ? firstEl.offsetWidth : firstEl.offsetHeight;
		const secondStartPx = isH ? secondEl.offsetWidth : secondEl.offsetHeight;
		const totalPairPx = firstStartPx + secondStartPx;
		if (!canSplitAxis(divider.axis, totalPairPx)) return null;

		const firstSize = opts.getNodeSize(divider.first);
		const secondSize = opts.getNodeSize(divider.second);
		const mode: ActiveAxisSession<P>["mode"] =
			firstSize === undefined && secondSize !== undefined
				? "resize_second_px"
				: firstSize !== undefined
					? "resize_first_px"
					: "ratio";

		const count = divider.split.children.length;
		const weight = (node: PaneNode<P>) => opts.getNodeRatio(node) ?? 1 / count;
		const siblingWeights = divider.split.children
			.filter(
				(child) =>
					child !== divider.first &&
					child !== divider.second &&
					opts.getNodeSize(child) === undefined,
			)
			.map((child) => ({ id: child.id, weight: weight(child) }));
		return {
			divider,
			firstStartPx,
			totalPairPx,
			pairWeight: weight(divider.first) + weight(divider.second),
			siblingWeights,
			mode,
		};
	};

	const applyAxisDelta = (session: ActiveAxisSession<P>, delta: number) => {
		const ratio = clampSplitRatio(
			(session.firstStartPx + delta) / session.totalPairPx,
			session.divider.axis,
			session.totalPairPx,
		);
		if (session.mode === "resize_first_px") {
			opts.resizePx(
				session.divider.first.id,
				Math.round(session.totalPairPx * ratio),
			);
			return;
		}
		if (session.mode === "resize_second_px") {
			opts.resizePx(
				session.divider.second.id,
				Math.round(session.totalPairPx * (1 - ratio)),
			);
			return;
		}
		const updates: Array<{ id: number; ratio: number }> = [
			{ id: session.divider.first.id, ratio: session.pairWeight * ratio },
			{
				id: session.divider.second.id,
				ratio: session.pairWeight * (1 - ratio),
			},
			...session.siblingWeights.map((s) => ({ id: s.id, ratio: s.weight })),
		];
		opts.resizeRatios(updates);
	};

	const onPointerDown = (e: PointerEvent) => {
		if (e.button !== 2 || opts.isDisabled()) return;
		// Allow Shift/Ctrl/Alt/Meta+Right-Click to pass through untouched (e.g. browser DevTools).
		if (e.shiftKey || e.ctrlKey || e.altKey || e.metaKey) return;

		const target =
			e.target instanceof Element
				? e.target
				: e.target instanceof Node
					? e.target.parentElement
					: null;
		if (
			!target ||
			(target instanceof HTMLElement && target.isContentEditable) ||
			target.closest(SKIP_SELECTOR)
		) {
			return;
		}

		const leafEl = target.closest<HTMLElement>('[data-pane-leaf="true"]');
		if (!leafEl) return;
		const paneId = Number(leafEl.dataset.paneId);
		if (opts.paneElements.get(paneId) !== leafEl) return;
		const startX = e.clientX;
		const startY = e.clientY;
		const rect = leafEl.getBoundingClientRect();
		const preferRight = startX >= rect.left + rect.width / 2;
		const preferBottom = startY >= rect.top + rect.height / 2;

		const preResolved = resolveRightDragDividers(
			opts.getRoot(),
			paneId,
			preferRight,
			preferBottom,
		);
		if (!preResolved.horizontal && !preResolved.vertical) return;

		cancel();

		let dragging = false;
		let released = false;
		let capturedMenu: CapturedContextMenu | null = null;
		let hSession: ActiveAxisSession<P> | null = null;
		let vSession: ActiveAxisSession<P> | null = null;

		// Armed immediately on pointerdown so BOTH Linux/macOS (contextmenu on mousedown)
		// and Windows (contextmenu on mouseup) cannot pop up the native OS menu during a drag.
		captureMenu = (ev: MouseEvent) => {
			if (!ev.isTrusted) return;
			ev.preventDefault();
			ev.stopImmediatePropagation();

			if (!dragging && !released) {
				capturedMenu = {
					target: ev.target,
					clientX: ev.clientX,
					clientY: ev.clientY,
					screenX: ev.screenX,
					screenY: ev.screenY,
					ctrlKey: ev.ctrlKey,
					shiftKey: ev.shiftKey,
					altKey: ev.altKey,
					metaKey: ev.metaKey,
				};
			} else if (released) {
				teardownContextSuppress();
			}
		};

		const stop = (isRelease: boolean) => {
			released = true;

			if (dragging) {
				capturedMenu = null;
				// Keep capture suppressor armed across pointerup until the trailing contextmenu fires
				// or the fallback timeout expires.
				suppressTimer = setTimeout(
					teardownContextSuppress,
					TRAILING_SUPPRESS_MS,
				);
				return;
			}

			// Normal right-click (<= 5px movement): immediately disarm suppressor.
			teardownContextSuppress();

			// On Linux/macOS where contextmenu fired on mousedown, re-dispatch a synthetic
			// contextmenu event so custom Lamprey menus (FileTree, Redex, etc.) still open cleanly.
			if (isRelease && capturedMenu) {
				const menuTarget = capturedMenu.target;
				const canDispatch =
					menuTarget instanceof EventTarget &&
					(!(menuTarget instanceof Node) || menuTarget.isConnected);
				if (canDispatch) {
					menuTarget.dispatchEvent(
						new MouseEvent("contextmenu", {
							bubbles: true,
							cancelable: true,
							view: window,
							button: 2,
							buttons: 0,
							clientX: capturedMenu.clientX,
							clientY: capturedMenu.clientY,
							screenX: capturedMenu.screenX,
							screenY: capturedMenu.screenY,
							ctrlKey: capturedMenu.ctrlKey,
							shiftKey: capturedMenu.shiftKey,
							altKey: capturedMenu.altKey,
							metaKey: capturedMenu.metaKey,
						}),
					);
				}
			}
			capturedMenu = null;
		};

		const onMove = (ev: PointerEvent) => {
			const dx = ev.clientX - startX;
			const dy = ev.clientY - startY;

			if (!dragging) {
				if (Math.hypot(dx, dy) <= DRAG_THRESHOLD_PX) return;
				const resolved = resolveRightDragDividers(
					opts.getRoot(),
					paneId,
					preferRight,
					preferBottom,
				);
				hSession = buildAxisSession(resolved.horizontal);
				vSession = buildAxisSession(resolved.vertical);
				if (!hSession && !vSession) {
					drag.cancel();
					return;
				}
				dragging = true;
				capturedMenu = null;
				if (hSession && vSession) {
					const sameCorner = hSession.divider.edge === vSession.divider.edge;
					drag.setCursor(sameCorner ? "nwse-resize" : "nesw-resize");
				} else if (hSession) {
					drag.setCursor("col-resize");
				} else {
					drag.setCursor("row-resize");
				}
			}

			ev.preventDefault();
			if (hSession) applyAxisDelta(hSession, dx);
			if (vSession) applyAxisDelta(vSession, dy);
		};

		drag.start({ pointerId: e.pointerId, move: onMove, finish: stop });
	};

	return {
		cursor: drag.cursor,
		onPointerDown,
		cancel,
		mount(signal: AbortSignal) {
			drag.mount(signal);
			window.addEventListener("contextmenu", (event) => captureMenu?.(event), {
				capture: true,
				signal,
			});
		},
	};
}
