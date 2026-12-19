import type { Channel, ChannelType } from "sdk";
import { createMemo, Match, Show, Switch } from "solid-js";
import { useApi } from "@/api";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { getColor } from "@/lib/colors";
import { iconMask, seededSprite } from "@/lib/sprites";
import { getThumbFromId } from "@/media/util";
import { icChanNsfw } from "@/utils/icons";
import { AvatarWithStatus } from "./UserAvatar";

export const channelIcon = (channelType: ChannelType, seed: string) => {
	switch (channelType) {
		case "Voice":
			return seededSprite("channel-voice", seed);
		case "Broadcast":
			return seededSprite("camera", seed);
		case "Forum":
			return seededSprite("channel-forum", seed);
		case "Forum2":
			return seededSprite("channel-forum2", seed);
		case "Ticket":
			return seededSprite("channel-ticket", seed);
		case "ThreadPublic":
		case "ThreadForum2":
			return seededSprite("channel-thread", seed);
		case "ThreadPrivate":
			return seededSprite("channel-thread-private", seed);
		case "Calendar":
			return seededSprite("channel-calendar", seed);
		case "Document":
			return seededSprite("channel-document", seed);
		case "Wiki":
			return seededSprite("channel-wiki", seed);
		case "Scripts":
			return seededSprite("channel-scripts", seed);
		case "Category":
			return seededSprite("folder", seed);
		case "Info":
			return seededSprite("channel-info", seed);
		case "Text":
			return seededSprite("channel-text", seed);
		// TODO: case "Announcement":
		// TODO: case "DocumentComment":
		default:
			return seededSprite("question", seed);
	}
};

export const ChannelIcon = (props: {
	channel: Channel;
	animate?: boolean;
	style?: string;
	extraSpacing?: boolean;
}) => {
	const api = useApi();
	const currentUser = useCurrentUser();
	const otherUser = createMemo(() => {
		if (props.channel.type === "Dm") {
			const selfId = currentUser()?.id;
			return props.channel.recipients?.find((i) => i.id !== selfId);
		}
		return undefined;
	});
	const typing = createMemo(() => {
		const other = otherUser();
		if (!other) return false;
		return api.typing.get(props.channel.id)?.has(other.id) ?? false;
	});

	return (
		<Switch>
			<Match when={props.channel.type === "Dm" && otherUser()}>
				<AvatarWithStatus
					user={otherUser()}
					animate={props.animate}
					typing={typing()}
					extraSpacing={props.extraSpacing}
					style={props.style}
				/>
			</Match>
			<Match when={props.channel.type === "Gdm"}>
				<ChannelIconGdm
					id={props.channel.id}
					icon={props.channel.icon}
					animate={props.animate}
				/>
			</Match>
			<Match when={true}>
				<ChannelIconRoom
					id={props.channel.id}
					type={props.channel.type}
					nsfw={props.channel.nsfw}
					animate={props.animate}
					style={props.style}
				/>
			</Match>
		</Switch>
	);
};

export const ChannelIconRoom = (props: {
	id: string;
	type: ChannelType;
	nsfw?: boolean;
	animate?: boolean;
	style?: string;
}) => {
	return (
		<svg
			aria-hidden="true"
			class="channel-icon"
			viewBox="0 0 64 64"
			style={props.style}
		>
			<defs>
				<mask id="nsfw">
					<rect width="64" height="64" x="0" y="0" fill="white" />
					<rect rx="4" width="32" height="32" x="32" y="0" fill="black" />
				</mask>
			</defs>
			<g mask={props.nsfw ? "url(#nsfw)" : undefined}>
				<rect
					width="64"
					height="64"
					x="0"
					y="0"
					class="inner"
					style={iconMask(channelIcon(props.type, props.id))}
				/>
			</g>

			<Show when={props.nsfw}>
				<rect
					width="64"
					height="64"
					x="0"
					y="0"
					class="inner"
					style={iconMask(icChanNsfw)}
				/>
			</Show>
		</svg>
	);
};

export const ChannelIconGdm = (props: {
	id: string;
	icon?: string | null;
	pad?: number;
	animate?: boolean;
}) => {
	const pad = () => props.pad ?? 8;
	const size = 64;
	const totalSize = () => size + pad() * 2;
	return (
		<svg
			aria-hidden="true"
			class="avatar"
			viewBox={`0 0 ${totalSize()} ${totalSize()}`}
			role="img"
			style={{ "--pad": `${pad()}px` }}
		>
			<defs>
				<mask id="thread-icon-mask">
					<rect
						rx="6"
						width={size}
						height={size}
						x={pad()}
						y={pad()}
						fill="white"
					/>
				</mask>
			</defs>
			<g mask="url(#thread-icon-mask)">
				<rect
					width={size}
					height={size}
					x={pad()}
					y={pad()}
					fill={props.icon ? "oklch(var(--color-bg3))" : getColor(props.id)}
				/>
				<Show when={props.icon}>
					{(icon) => (
						<image
							preserveAspectRatio="xMidYMid slice"
							width={size}
							height={size}
							x={pad()}
							y={pad()}
							href={getThumbFromId(icon(), 64, props.animate)}
						/>
					)}
				</Show>
			</g>
		</svg>
	);
};
