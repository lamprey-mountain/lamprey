import type { PaneDirection } from "./context";
import { createPointerDrag } from "./pointerDrag";
import { canSplitAxis, clampSplitRatio } from "./tree";

const DEADZONE_PX = 12;

export type ActiveCornerSplit = {
	splitId: number;
	firstChildId: number;
	secondChildId: number;
	direction: PaneDirection;
};

export type CornerSplitControllerOptions<P> = {
	getContainerEl: () => HTMLElement | undefined;
	createSplit: (
		targetId: number,
		targetData: P,
		direction: PaneDirection,
		ratio: number,
	) => { splitId: number; firstChildId: number; secondChildId: number };
	resizeSplit: (
		firstChildId: number,
		secondChildId: number,
		ratio: number,
	) => void;
	cancelSplit: (secondChildId: number) => void;
};

export type CornerSplitController<P> = {
	start: (
		targetId: number,
		targetData: P,
		paneEl: HTMLElement,
		e: PointerEvent,
	) => void;
	cursor: () => string | undefined;
	mount: (signal: AbortSignal) => void;
	cancel: () => void;
};

export function createCornerSplitController<P>(
	opts: CornerSplitControllerOptions<P>,
): CornerSplitController<P> {
	const drag = createPointerDrag();

	const start = (
		targetId: number,
		targetData: P,
		paneEl: HTMLElement,
		e: PointerEvent,
	) => {
		if (e.button !== 0) return;

		e.preventDefault();
		e.stopPropagation();

		drag.finish(true);

		const rect = paneEl.getBoundingClientRect();
		if (
			!canSplitAxis("horizontal", rect.width) &&
			!canSplitAxis("vertical", rect.height)
		) {
			return;
		}

		const containerEl = opts.getContainerEl();
		const pointerId = e.pointerId;
		if (containerEl) {
			try {
				containerEl.setPointerCapture(pointerId);
			} catch {
				// Ignore environments where pointer capture is unavailable
			}
		}
		const startX = e.clientX;
		const startY = e.clientY;
		let activeSplit: ActiveCornerSplit | null = null;

		drag.setCursor("crosshair");

		const finish = (commit: boolean) => {
			if (containerEl) {
				try {
					if (containerEl.hasPointerCapture(pointerId)) {
						containerEl.releasePointerCapture(pointerId);
					}
				} catch {
					// Ignore release errors
				}
			}
			const created = activeSplit;
			activeSplit = null;
			if (!commit && created) {
				opts.cancelSplit(created.secondChildId);
			}
		};

		const onPointerMove = (ev: PointerEvent) => {
			let direction = activeSplit?.direction;
			if (!direction) {
				const inwardX = Math.max(0, startX - ev.clientX);
				const inwardY = Math.max(0, startY - ev.clientY);
				if (Math.hypot(inwardX, inwardY) < DEADZONE_PX) return;
				direction = inwardX >= inwardY ? "horizontal" : "vertical";
			}
			const horizontal = direction === "horizontal";
			const total = horizontal ? rect.width : rect.height;
			if (!canSplitAxis(direction, total)) return;
			const position = horizontal
				? ev.clientX - rect.left
				: ev.clientY - rect.top;
			const ratio = clampSplitRatio(position / total, direction, total);
			if (!activeSplit) {
				const created = opts.createSplit(
					targetId,
					targetData,
					direction,
					ratio,
				);
				activeSplit = { ...created, direction };
				drag.setCursor(horizontal ? "col-resize" : "row-resize");
				return;
			}
			opts.resizeSplit(
				activeSplit.firstChildId,
				activeSplit.secondChildId,
				ratio,
			);
		};

		drag.start({ pointerId, move: onPointerMove, finish });
	};

	return {
		start,
		cursor: drag.cursor,
		mount: drag.mount,
		cancel: drag.cancel,
	};
}

export type CornerSplitGripProps = {
	onStart: (e: PointerEvent) => void;
};

export const CornerSplitGrip = (props: CornerSplitGripProps) => (
	<button
		type="button"
		class="pane-corner-grip"
		tabIndex={-1}
		aria-label="Drag inward to split pane"
		title="Drag inward to split pane"
		onPointerDown={(e) => props.onStart(e)}
	>
		<svg
			class="pane-corner-grip-icon"
			viewBox="0 0 14 14"
			width="14"
			height="14"
			aria-hidden="true"
		>
			<path d="M13 3L3 13M13 7L7 13M13 11L11 13" />
		</svg>
	</button>
);
