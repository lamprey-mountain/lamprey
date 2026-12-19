import type { JSX } from "solid-js";
import { columns, rows } from "@/assets/icons";
import sheet from "@/assets/icons.png";
import type { Sprite } from "@/lib/sprites";

/** Untinted artwork, including icons embedded in other SVGs. */
export const SpriteImage = (props: {
	src: Sprite;
	class?: string;
	style?: JSX.CSSProperties;
	x?: number;
	y?: number;
	size?: number;
}) => (
	<svg
		aria-hidden="true"
		class={props.class}
		style={props.style}
		x={props.x}
		y={props.y}
		width={props.size ?? "1em"}
		height={props.size ?? "1em"}
		overflow="hidden"
		viewBox={`${props.src.col} ${props.src.row} 1 1`}
	>
		<image href={sheet} width={columns} height={rows} />
	</svg>
);
