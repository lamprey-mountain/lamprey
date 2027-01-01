import { onCleanup } from "solid-js";

export type KeyboardDndDirection = "up" | "down" | "left" | "right";
export type KeyboardDndCancelReason =
	| "escape"
	| "outside"
	| "blur"
	| "superseded";

type KeyboardDndOptions = {
	onStart: () => string | null;
	onMove: (direction: KeyboardDndDirection, dragId: string) => void;
	onConfirm: (dragId: string) => void;
	onCancel: (dragId: string, reason: KeyboardDndCancelReason) => void;
	getContainer?: () => HTMLElement | undefined;
};

type ActiveDrag = {
	owner: object;
	id: string;
	options: KeyboardDndOptions;
};

const DIRECTIONS: Record<string, KeyboardDndDirection> = {
	ArrowUp: "up",
	ArrowDown: "down",
	ArrowLeft: "left",
	ArrowRight: "right",
};

let activeDrag: ActiveDrag | null = null;

const isOutside = (drag: ActiveDrag, target: EventTarget | null) => {
	const container = drag.options.getContainer?.();
	return (
		!!container &&
		target instanceof Node &&
		!container.contains(target) &&
		target !== document.body
	);
};

const endDrag = (confirm: boolean, reason?: KeyboardDndCancelReason) => {
	const drag = activeDrag;
	if (!drag) return;
	activeDrag = null;
	window.removeEventListener("keydown", handleKeyDown, true);
	window.removeEventListener("blur", handleBlur);
	document.removeEventListener("focusin", handleFocusIn, true);
	document.removeEventListener("pointerdown", handlePointerDown, true);
	if (confirm) drag.options.onConfirm(drag.id);
	else drag.options.onCancel(drag.id, reason ?? "outside");
};

const handleKeyDown = (e: KeyboardEvent) => {
	const drag = activeDrag;
	if (!drag) return;
	if (isOutside(drag, e.target)) {
		endDrag(false, "outside");
		return;
	}

	const direction = DIRECTIONS[e.key];
	if (direction) {
		e.preventDefault();
		e.stopPropagation();
		drag.options.onMove(direction, drag.id);
		return;
	}
	if (e.key === "Enter" || e.key === " ") {
		e.preventDefault();
		e.stopPropagation();
		endDrag(true);
	} else if (e.key === "Escape") {
		e.preventDefault();
		e.stopPropagation();
		endDrag(false, "escape");
	}
};

const handleBlur = () => endDrag(false, "blur");

const handleFocusIn = (e: FocusEvent) => {
	const drag = activeDrag;
	if (drag && isOutside(drag, e.target)) endDrag(false, "outside");
};

const handlePointerDown = (e: PointerEvent) => {
	const drag = activeDrag;
	if (drag && isOutside(drag, e.target)) endDrag(false, "outside");
};

export function useKeyboardDnd(options: KeyboardDndOptions) {
	const owner = {};

	const start = (e: KeyboardEvent) => {
		e.preventDefault();
		if (activeDrag) {
			if (activeDrag.owner === owner) return;
			endDrag(false, "superseded");
		}
		const id = options.onStart();
		if (!id) return;
		activeDrag = { owner, id, options };
		window.addEventListener("keydown", handleKeyDown, true);
		window.addEventListener("blur", handleBlur);
		document.addEventListener("focusin", handleFocusIn, true);
		document.addEventListener("pointerdown", handlePointerDown, true);
	};

	onCleanup(() => {
		if (activeDrag?.owner === owner) endDrag(false, "outside");
	});

	return { start };
}
