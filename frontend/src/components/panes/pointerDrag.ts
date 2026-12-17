import { createSignal } from "solid-js";

type Drag = {
	pointerId: number;
	move: (event: PointerEvent) => void;
	finish: (commit: boolean) => void;
};

// Listeners live with the pane root. Only the callbacks belong to a gesture.
export function createPointerDrag({
	capture = false,
	cancelOnEscape = true,
} = {}) {
	let active: Drag | undefined;
	const [cursor, setCursor] = createSignal<
		| "crosshair"
		| "col-resize"
		| "row-resize"
		| "nwse-resize"
		| "nesw-resize"
		| "grabbing"
	>();

	const finish = (commit: boolean) => {
		const drag = active;
		active = undefined;
		setCursor(undefined);
		drag?.finish(commit);
	};

	const mount = (signal: AbortSignal) => {
		const options = { signal, capture };
		window.addEventListener(
			"pointermove",
			(e) => {
				if (active?.pointerId === e.pointerId) active.move(e);
			},
			options,
		);
		window.addEventListener(
			"pointerup",
			(e) => {
				if (active?.pointerId === e.pointerId) finish(true);
			},
			options,
		);
		window.addEventListener(
			"pointercancel",
			(e) => {
				if (active?.pointerId === e.pointerId) finish(false);
			},
			options,
		);
		if (cancelOnEscape) {
			window.addEventListener(
				"keydown",
				(e) => {
					if (!active || e.key !== "Escape") return;
					e.preventDefault();
					e.stopPropagation();
					finish(false);
				},
				{ signal, capture: true },
			);
		}
	};

	return {
		cursor,
		setCursor,
		mount,
		start(drag: Drag) {
			active = drag;
		},
		finish,
		cancel: () => finish(false),
	};
}
