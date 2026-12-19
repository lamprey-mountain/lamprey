import type { JSX } from "solid-js";
import { Show } from "solid-js";
import { SpriteImage } from "@/atoms/SpriteImage";
import { iconMask, seededSprite } from "@/lib/sprites";

export const getCheckIcon = (seed: string) => seededSprite("check", seed);
export const getXIcon = (seed: string) => seededSprite("x", seed);
export const getSlashIcon = (seed: string) => seededSprite("slash", seed);

export const RadioDot = (props: { checked?: boolean }) => {
	return (
		<svg
			class="radio"
			viewBox="0 0 16 16"
			aria-hidden="true"
			xmlns="http://www.w3.org/2000/svg"
		>
			<circle
				cx="8"
				cy="8"
				r="6"
				fill={props.checked ? "oklch(var(--color-link-200))" : "none"}
				stroke={props.checked ? "oklch(var(--color-link-200))" : "currentColor"}
				stroke-width="1"
			/>
			<Show when={props.checked}>
				<circle cx="8" cy="8" r="3" fill="oklch(var(--color-fg1))" />
			</Show>
		</svg>
	);
};

export const Checkmark = (props: {
	seed: string;
	class?: string;
	style?: JSX.CSSProperties;
}) => {
	return (
		<SpriteImage
			src={getCheckIcon(props.seed)}
			class={props.class}
			style={{ height: "1em", width: "1em", ...props.style }}
		/>
	);
};

/**
 * A checkmark rendered as a mask so it can be tinted via its `color` prop
 * (defaults to the link color).
 */
export const CheckmarkIcon = (props: {
	seed: string;
	class?: string;
	color?: string;
	style?: JSX.CSSProperties;
}) => {
	return (
		<div
			class={`icon2 ${props.class ?? ""}`}
			style={{
				...iconMask(getCheckIcon(props.seed)),
				"--icon-color": props.color ?? "oklch(var(--color-link-500))",
				...props.style,
			}}
		/>
	);
};

export const XMark = (props: {
	seed: string;
	class?: string;
	style?: JSX.CSSProperties;
}) => {
	return (
		<SpriteImage
			src={getXIcon(props.seed)}
			class={`icon ${props.class || ""}`}
			style={{ height: "1em", width: "1em", ...props.style }}
		/>
	);
};

export const Checkbox = (props: {
	checked?: boolean;
	indeterminate?: boolean;
	seed?: string;
	/** fill/stroke color of the box when active (defaults to the link color) */
	background?: string;
}) => {
	const active = () => props.checked || props.indeterminate;
	const color = () => props.background ?? "oklch(var(--color-link-200))";
	return (
		<svg
			class="radio"
			viewBox="0 0 16 16"
			aria-hidden="true"
			xmlns="http://www.w3.org/2000/svg"
		>
			<rect
				x="2"
				y="2"
				width="12"
				height="12"
				rx="2"
				fill={active() ? color() : "none"}
				stroke={active() ? color() : "currentColor"}
				stroke-width="1"
			/>
			<Show when={active() && props.seed}>
				{(seed) => (
					<SpriteImage
						class="icon"
						src={
							props.indeterminate ? getSlashIcon(seed()) : getCheckIcon(seed())
						}
						size={12}
						x={2}
						y={2}
					/>
				)}
			</Show>
		</svg>
	);
};
