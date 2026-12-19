import type { VoidProps } from "solid-js";
import { colors } from "@/lib/colors";
import { iconMask, type Sprite } from "@/lib/sprites";

export type IconProps = {
	src: Sprite;
	alt?: string;
	color?: string | null;
	class?: string;
};

const DEFAULT_ICON_COLOR = colors.fg400;

export const Icon = (props: VoidProps<IconProps>) => {
	return (
		<div
			class={`icon2 ${props.class ?? ""}`}
			role="img"
			aria-label={props.alt}
			style={{
				...iconMask(props.src),
				// TODO: deprecate and remove props.color/--icon-color
				"--icon-color":
					props.color === null
						? undefined
						: (props.color ?? DEFAULT_ICON_COLOR),
			}}
		/>
	);
};
