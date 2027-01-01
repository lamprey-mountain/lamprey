import { createSignal, onCleanup } from "solid-js";

export type KeyboardDndDirection = "up" | "down" | "left" | "right";

type KeyboardDndOptions = {
	onStart: () => string | null;
	onMove: (direction: KeyboardDndDirection, dragId: string) => void;
	onConfirm: (dragId: string) => void;
	onCancel: (dragId: string) => void;
};

const DIRECTIONS: Record<string, KeyboardDndDirection> = {
	ArrowUp: "up",
	ArrowDown: "down",
	ArrowLeft: "left",
	ArrowRight: "right",
};

export function useKeyboardDnd(options: KeyboardDndOptions) {
	const [dragId, setDragId] = createSignal<string | null>(null);

	const start = (e: KeyboardEvent) => {
		e.preventDefault();
		if (dragId()) return;
		const id = options.onStart();
		if (id) setDragId(id);
	};

	const handleKeyDown = (e: KeyboardEvent) => {
		const id = dragId();
		if (!id) return;
		const direction = DIRECTIONS[e.key];
		if (direction) {
			e.preventDefault();
			e.stopPropagation();
			options.onMove(direction, id);
			return;
		}
		if (e.key === "Enter" || e.key === " ") {
			e.preventDefault();
			e.stopPropagation();
			setDragId(null);
			options.onConfirm(id);
		} else if (e.key === "Escape") {
			e.preventDefault();
			e.stopPropagation();
			setDragId(null);
			options.onCancel(id);
		}
	};

	window.addEventListener("keydown", handleKeyDown, true);
	onCleanup(() => window.removeEventListener("keydown", handleKeyDown, true));

	return { start };
}
