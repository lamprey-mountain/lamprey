import { onCleanup } from "solid-js";

export function useDragSlide() {
	let slide: Animation | undefined;
	const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");

	const stop = () => {
		slide?.cancel();
		slide = undefined;
	};
	onCleanup(stop);

	const top = (el: HTMLElement | null | undefined) =>
		el?.getBoundingClientRect().top;

	const play = (
		el: HTMLElement | null | undefined,
		fromTop: number | undefined,
	) => {
		if (!el || fromTop == null || reducedMotion.matches) return;
		const dy = fromTop - el.getBoundingClientRect().top;
		if (!dy) return;
		slide = el.animate(
			[
				{ translate: `var(--drag-offset) ${dy}px` },
				{ translate: "var(--drag-offset) 0" },
			],
			{ duration: 100, easing: "cubic-bezier(.17,.67,.61,1.11)" },
		);
	};

	return { stop, top, play };
}
