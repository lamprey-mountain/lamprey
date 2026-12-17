import { createSignal, onMount, type ParentProps } from "solid-js";

type ResizableProps = ParentProps<{
	storageKey: string;
	initialWidth: number;
	minWidth?: number;
	maxWidth?: number;
	side?: "left" | "right";
	classList?: Record<string, boolean>;
}>;

export const Resizable = (props: ResizableProps) => {
	const [width, setWidth] = createSignal(props.initialWidth);
	const minWidth = () => props.minWidth ?? 240;
	const maxWidth = () => props.maxWidth ?? 800;
	const side = () => props.side ?? "right";

	onMount(() => {
		const savedWidth = localStorage.getItem(props.storageKey);
		if (savedWidth) {
			setWidth(Number(savedWidth));
		}
	});

	const handleMouseDown = (e: MouseEvent) => {
		e.preventDefault();

		document.body.classList.add("resizing");

		const startX = e.clientX;
		const startWidth = width();

		const handleMouseMove = (e: MouseEvent) => {
			const dx = e.clientX - startX;
			let newWidth;
			if (side() === "right") {
				// Right sidebar, handle on left
				newWidth = startWidth - dx;
			} else {
				// Left sidebar, handle on right
				newWidth = startWidth + dx;
			}
			if (newWidth < minWidth()) newWidth = minWidth();
			if (newWidth > maxWidth()) newWidth = maxWidth();
			setWidth(newWidth);
		};

		const handleMouseUp = () => {
			window.removeEventListener("mousemove", handleMouseMove);
			window.removeEventListener("mouseup", handleMouseUp);
			document.body.classList.remove("resizing");
			localStorage.setItem(props.storageKey, String(width()));
		};

		window.addEventListener("mousemove", handleMouseMove);
		window.addEventListener("mouseup", handleMouseUp);
	};

	return (
		<div
			class="resizable-sidebar"
			classList={props.classList}
			data-side={side()}
			style={{ "--width": `${width()}px` }}
		>
			<div class="resize-handle" onMouseDown={handleMouseDown} />
			{props.children}
		</div>
	);
};

export const PaneResizeHandle = (props: {
	isHorizontal: boolean;
	minSize: number;
	resizeTarget?: "prev" | "next";
	onResize: (size: number) => void;
}) => {
	const [drag, setDrag] = createSignal<{
		pointerId: number;
		resize: (event: PointerEvent) => void;
	}>();

	const handlePointerDown = (
		e: PointerEvent & { currentTarget: HTMLDivElement },
	) => {
		if (e.button !== 0 || drag()) return;
		const handle = e.currentTarget;
		const prev = handle.previousElementSibling;
		const next = handle.nextElementSibling;
		if (!(prev instanceof HTMLElement && next instanceof HTMLElement)) return;
		const { isHorizontal, minSize, resizeTarget } = props;
		const dimension = isHorizontal ? "offsetWidth" : "offsetHeight";
		const coordinate = isHorizontal ? "clientX" : "clientY";
		const start = e[coordinate];
		const prevStart = prev[dimension];
		const nextStart = next[dimension];
		const maxSize = prevStart + nextStart - minSize;
		if (maxSize <= minSize) return;
		e.preventDefault();
		handle.setPointerCapture(e.pointerId);
		setDrag({
			pointerId: e.pointerId,
			resize(ev) {
				const delta = ev[coordinate] - start;
				const size =
					resizeTarget === "next" ? nextStart - delta : prevStart + delta;
				props.onResize(Math.max(minSize, Math.min(maxSize, size)));
			},
		});
	};

	return (
		<div
			class="pane-resize-handle"
			classList={{
				horizontal: props.isHorizontal,
				vertical: !props.isHorizontal,
				dragging: !!drag(),
			}}
			role="separator"
			aria-orientation={props.isHorizontal ? "vertical" : "horizontal"}
			onPointerDown={handlePointerDown}
			onPointerMove={(e) => {
				const active = drag();
				if (active?.pointerId === e.pointerId) active.resize(e);
			}}
			onLostPointerCapture={(e) => {
				if (drag()?.pointerId === e.pointerId) setDrag(undefined);
			}}
		/>
	);
};
