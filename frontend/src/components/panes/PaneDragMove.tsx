import { type Accessor, createSignal } from "solid-js";
import { createPointerDrag } from "./pointerDrag";
import { canSplitAxis } from "./tree";

const DRAG_DEADZONE_PX = 8;
const EDGE_THRESHOLD = 0.26;

const INTERACTIVE_SELECTOR = [
	"button",
	"input",
	"select",
	"textarea",
	"a",
	".dropdown-container",
	".pane-type-picker",
	".pane-header-actions",
].join(",");

export type PaneDropZone = "center" | "left" | "right" | "top" | "bottom";

export type PaneDragHover = {
	targetId: number;
	zone: PaneDropZone;
};

export type PaneDragControllerOptions = {
	getContainerEl: () => HTMLElement | undefined;
	onDrop: (sourceId: number, targetId: number, zone: PaneDropZone) => void;
};

export type PaneDragController = {
	draggingId: Accessor<number | null>;
	hover: Accessor<PaneDragHover | null>;
	start: (sourceId: number, e: PointerEvent) => void;
	cursor: () => string | undefined;
	mount: (signal: AbortSignal) => void;
	cancel: () => void;
};

const computeDropZone = (
	clientX: number,
	clientY: number,
	rect: DOMRect,
): PaneDropZone => {
	if (rect.width <= 0 || rect.height <= 0) return "center";
	const nx = (clientX - rect.left) / rect.width;
	const ny = (clientY - rect.top) / rect.height;

	const edges: { zone: Exclude<PaneDropZone, "center">; dist: number }[] = [];
	if (canSplitAxis("horizontal", rect.width)) {
		edges.push({ zone: "left", dist: nx }, { zone: "right", dist: 1 - nx });
	}
	if (canSplitAxis("vertical", rect.height)) {
		edges.push({ zone: "top", dist: ny }, { zone: "bottom", dist: 1 - ny });
	}
	if (edges.length === 0) return "center";

	let best = edges[0];
	for (const edge of edges) {
		if (edge.dist < best.dist) best = edge;
	}
	return best.dist < EDGE_THRESHOLD ? best.zone : "center";
};

export function createPaneDragController(
	opts: PaneDragControllerOptions,
): PaneDragController {
	const [draggingId, setDraggingId] = createSignal<number | null>(null);
	const [hover, setHover] = createSignal<PaneDragHover | null>(null);
	const drag = createPointerDrag();

	const hitTestLeaf = (
		containerEl: HTMLElement,
		sourceId: number,
		clientX: number,
		clientY: number,
	): PaneDragHover | null => {
		const leaf = document
			.elementFromPoint(clientX, clientY)
			?.closest<HTMLElement>('[data-pane-leaf="true"]');
		if (!leaf || leaf.closest(".pane-container") !== containerEl) return null;
		const targetId = Number(leaf.dataset.paneId);
		if (!Number.isFinite(targetId) || sourceId === targetId) return null;
		return {
			targetId,
			zone: computeDropZone(clientX, clientY, leaf.getBoundingClientRect()),
		};
	};

	const start = (sourceId: number, e: PointerEvent) => {
		if (e.button !== 0) return;
		const targetEl = e.target as HTMLElement | null;
		if (targetEl?.closest(INTERACTIVE_SELECTOR)) return;

		const containerEl = opts.getContainerEl();
		if (!containerEl) return;

		drag.cancel();

		const pointerId = e.pointerId;
		const startX = e.clientX;
		const startY = e.clientY;
		let started = false;
		let latestHover: PaneDragHover | null = null;

		const finish = (commit: boolean) => {
			try {
				if (containerEl.hasPointerCapture(pointerId)) {
					containerEl.releasePointerCapture(pointerId);
				}
			} catch {
				// Ignore release errors
			}
			const dropTarget = commit && started ? latestHover : null;
			latestHover = null;
			started = false;
			setDraggingId(null);
			setHover(null);
			if (dropTarget) {
				opts.onDrop(sourceId, dropTarget.targetId, dropTarget.zone);
			}
		};

		const onPointerMove = (ev: PointerEvent) => {
			if (!started) {
				if (
					Math.hypot(ev.clientX - startX, ev.clientY - startY) <
					DRAG_DEADZONE_PX
				) {
					return;
				}
				started = true;
				setDraggingId(sourceId);
				drag.setCursor("grabbing");
				try {
					containerEl.setPointerCapture(pointerId);
				} catch {
					// Ignore capture errors
				}
			}

			const next = hitTestLeaf(containerEl, sourceId, ev.clientX, ev.clientY);
			if (
				next?.targetId !== latestHover?.targetId ||
				next?.zone !== latestHover?.zone
			) {
				latestHover = next;
				setHover(next);
			}
		};

		drag.start({ pointerId, move: onPointerMove, finish });
	};

	return {
		draggingId,
		hover,
		start,
		cursor: drag.cursor,
		mount: drag.mount,
		cancel: drag.cancel,
	};
}
