import type {
	AutomodAction,
	Message as MessageT,
	MessageVersion as MessageVersionT,
} from "sdk";
import {
	createMemo,
	type JSX,
	Match,
	type ParentProps,
	Show,
	Switch,
} from "solid-js";
import { useApi, useChannels } from "@/api";
import { useCtx } from "@/app/context";
import { Duration } from "@/atoms/Duration.tsx";
import { Markdown } from "@/atoms/Markdown.tsx";
import { SpriteImage } from "@/atoms/SpriteImage";
import { Time } from "@/atoms/Time";
import { Avatar } from "@/avatar/UserAvatar.tsx";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { useMessageTabbable } from "@/contexts/message-focus";
import { useNavigate } from "@/contexts/router.tsx";
import { renderTemplate } from "@/lib/render-template.ts";
import type { Sprite } from "@/lib/sprites";
import { MARK_END, MARK_START, PUA_REGEX } from "@/utils/diff.ts";
import { getDate } from "@/utils/general.tsx";
import {
	icCall,
	icChannelMove,
	icEdit,
	icMemberAdd,
	icMemberJoin,
	icMemberRemove,
	icPin,
	icQuestion,
	icReply,
	icThread,
} from "@/utils/icons.ts";
import { useVoice } from "../voice/context.tsx";
import { MessageThread, UserDisplayName } from "./Message";
import { useMessageToolbar } from "./message-toolbar-context";

export type SystemMessageBaseProps = {
	message: MessageT;
	date: Date;
	separate: boolean;
	toolbarVisible: boolean;
	handleClick: (e: MouseEvent) => void;
	onMouseDown: (e: MouseEvent) => void;
	handleAltClick: (e: MouseEvent) => void;
	setHovered: (v: boolean) => void;
	messageArticleRef: (el: HTMLElement | undefined) => void;
	room_id?: string;
};

export type SystemMessageProps = SystemMessageBaseProps & {
	icon: Sprite;
	content: JSX.Element;
	accessories?: JSX.Element;
	class?: string;
};

export const SystemMessage = (props: ParentProps<SystemMessageProps>) => {
	const toolbar = useMessageToolbar();
	const tabbable = useMessageTabbable();

	return (
		<article
			ref={props.messageArticleRef}
			class={`message menu-message oneline ${props.class ?? ""}`}
			data-message-id={props.message.id}
			classList={{
				separate: props.separate,
				"keyboard-focused": tabbable(),
			}}
			onClick={props.handleClick}
			onMouseDown={(e) => {
				props.onMouseDown(e);
				props.handleAltClick(e);
			}}
			onMouseEnter={(e) => {
				props.setHovered(true);
				toolbar.setTarget({ message: props.message, element: e.currentTarget });
			}}
			onMouseLeave={(e) => {
				props.setHovered(false);
				const toolbarEl = toolbar.containerRef();
				if (
					toolbarEl &&
					e.relatedTarget instanceof Node &&
					toolbarEl.contains(e.relatedTarget)
				) {
					return;
				}
				toolbar.setTarget(null);
			}}
		>
			<aside class="aside">
				<SpriteImage class="icon" src={props.icon} />
				<Show when={props.message.thread}>
					<div class="thread-spine"></div>
				</Show>
			</aside>
			<div class="content">
				{props.content}
				<Time
					date={props.date}
					animGroup="message-ts"
					class="onlytime"
					format="time"
				/>
				<Time
					date={props.date}
					animGroup="message-ts"
					class="full"
					format="full"
				/>
			</div>
			<Show when={props.accessories}>
				<div class="accessories">{props.accessories}</div>
			</Show>
		</article>
	);
};

export function SystemMessageMemberAdd(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const version = () =>
		props.message.latest_version as MessageVersionT & {
			target_user_id: string;
		};

	return (
		<SystemMessage
			{...props}
			icon={icMemberAdd}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.member_add"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						<span class="author">
							<UserDisplayName
								user_id={version().target_user_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageMemberRemove(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const version = () =>
		props.message.latest_version as MessageVersionT & {
			target_user_id: string;
		};

	return (
		<SystemMessage
			{...props}
			icon={icMemberRemove}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.member_remove"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						<span class="author">
							<UserDisplayName
								user_id={version().target_user_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageMemberJoin(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	return (
		<SystemMessage
			{...props}
			icon={icMemberJoin}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.member_join"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessagePinned(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const navigate = useNavigate();
	const tabbable = useMessageTabbable();
	const version = () =>
		props.message.latest_version as MessageVersionT & {
			pinned_message_id: string;
		};

	return (
		<SystemMessage
			{...props}
			icon={icPin}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.message_pinned"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						((text: string) => (
							<button
								type="button"
								style="color: oklch(var(--color-fg1))"
								class="link"
								tabIndex={tabbable() ? 0 : -1}
								onClick={(e) => {
									e.stopPropagation();
									navigate(
										`/channel/${props.message.channel_id}/message/${
											version().pinned_message_id
										}`,
									);
								}}
							>
								{text}
							</button>
						))(t("message_content.a_message")),
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageChannelRename(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const version = () =>
		props.message.latest_version as MessageVersionT & { name_new: string };

	return (
		<SystemMessage
			{...props}
			icon={icEdit}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.channel_rename"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						<b>{version().name_new}</b>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageCall(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const [voice, voiceActions] = useVoice();
	const getMe = useCurrentUser();
	const tabbable = useMessageTabbable();
	const version = () =>
		props.message.latest_version as MessageVersionT & {
			ended_at?: string | null;
			participants: string[];
		};

	const participated = createMemo(() =>
		version().participants.includes(getMe()?.id ?? ""),
	);
	const duration = createMemo(() => {
		const { ended_at } = version();
		if (!ended_at) return null;
		return Date.parse(ended_at) - Date.parse(props.message.created_at);
	});

	const joined = () => voice.joinedChannelId === props.message.channel_id;

	const joinCall = () => {
		voiceActions.selectChannel(props.message.channel_id);
	};

	return (
		<SystemMessage
			{...props}
			icon={icCall}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					<Switch>
						<Match when={duration() !== null && !participated()}>
							{renderTemplate(
								t("message_content.call_missed"),
								<span class="author">
									<UserDisplayName
										user_id={props.message.author_id}
										room_id={props.room_id}
										onClick
									/>
								</span>,
								<Duration ms={duration()!} dim={false} />,
							)}
						</Match>
						<Match when={duration() !== null}>
							{renderTemplate(
								t("message_content.call_ended"),
								<span class="author">
									<UserDisplayName
										user_id={props.message.author_id}
										room_id={props.room_id}
										onClick
									/>
								</span>,
								<Duration ms={duration()!} dim={false} />,
							)}
						</Match>
						<Match when={true}>
							{renderTemplate(
								t("message_content.call_started"),
								<span class="author">
									<UserDisplayName
										user_id={props.message.author_id}
										room_id={props.room_id}
										onClick
									/>
								</span>,
							)}
							<Show when={!joined()}>
								{" - "}
								<button
									type="button"
									class="button link"
									style="display:inline-block"
									tabIndex={tabbable() ? 0 : -1}
									onClick={joinCall}
								>
									{renderTemplate(t("message_content.call_join"))}
								</button>
							</Show>
						</Match>
					</Switch>
				</div>
			}
		/>
	);
}

export function SystemMessageChannelPingback(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	return (
		<SystemMessage
			{...props}
			icon={icReply}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.channel_pingback"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageChannelIcon(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	return (
		<SystemMessage
			{...props}
			icon={icEdit}
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.channel_icon"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageThreadCreated(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const navigate = useNavigate();
	const ctx = useCtx();
	const channels = useChannels();
	const tabbable = useMessageTabbable();

	const threadId = () =>
		(props.message.latest_version as MessageVersionT & { thread_id: string })
			.thread_id;
	const thread = channels.use(threadId);

	const link = () => (
		<button
			type="button"
			class="link"
			tabIndex={tabbable() ? 0 : -1}
			onClick={(e) => {
				e.stopPropagation();
				if (threadId()) {
					navigate(`/channel/${threadId()}`);
				}
			}}
		>
			<Show
				when={thread()?.name}
				fallback={<em class="dim">unknown thread</em>}
			>
				{(name) => name()}
			</Show>
		</button>
	);

	const viewAll = (text: string) => (
		<button
			type="button"
			class="link"
			tabIndex={tabbable() ? 0 : -1}
			onClick={(e) => {
				if (!ctx.threadsView()) {
					e.stopPropagation();
					const ref = ctx.headerThreadsButtonRef() ?? e.currentTarget;
					queueMicrotask(() => {
						ctx.setThreadsView({
							channel_id: props.message.channel_id,
							ref,
						});
					});
				}
			}}
		>
			{text}
		</button>
	);

	return (
		<SystemMessage
			{...props}
			icon={icThread}
			class="message-dim-content"
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.thread_created"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						link,
						viewAll(t("message_content.view_all_threads")),
					)}
				</div>
			}
			accessories={
				<Show when={thread()}>
					{(thread) => (
						<Show when={channels.get(props.message.channel_id)}>
							{(parentChannel) => (
								<MessageThread
									thread={thread()}
									parentChannel={parentChannel()}
									preferences={ctx.preferences()}
								/>
							)}
						</Show>
					)}
				</Show>
			}
		></SystemMessage>
	);
}

export function SystemMessageChannelMoved(props: SystemMessageBaseProps) {
	const { t } = useCtx();
	const navigate = useNavigate();
	const channels = useChannels();
	const tabbable = useMessageTabbable();

	const m = () =>
		props.message.latest_version as MessageVersionT & { type: "ChannelMoved" };
	const oldChan = channels.use(() => m().parent_id_old ?? undefined);

	return (
		<SystemMessage
			{...props}
			icon={icChannelMove}
			class="message-dim-content"
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.channel_moved"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
						<button
							type="button"
							class="link"
							tabIndex={tabbable() ? 0 : -1}
							onClick={(e) => {
								e.stopPropagation();
								const oldId = m().parent_id_old;
								if (oldId) {
									navigate(`/channel/${oldId}`);
								}
							}}
						>
							<Show when={oldChan()} fallback={<em>unknown channel</em>}>
								{(c) => c().name}
							</Show>
						</button>,
					)}
				</div>
			}
		/>
	);
}

export function SystemMessageAutomodExecution(props: SystemMessageBaseProps) {
	const api = useApi();
	const navigate = useNavigate();
	const toolbar = useMessageToolbar();
	const tabbable = useMessageTabbable();

	const m = () =>
		props.message.latest_version as MessageVersionT & {
			type: "AutomodExecution";
		};

	// TODO: fix timestamp position
	// TODO: if automod acted on a message, render pseudo message and highlight phrases that triggered the action
	// TODO: if its not a message, still highlight matches? (how would the ui look in this case?)

	const content = createMemo(() => {
		const matches = m().matches;
		if (!matches) return "";

		// NOTE: RegExp.escape exists but probably needs a polyfill since its so new
		const allFragments = new RegExp(
			matches.fragments
				.filter((i) => i.text)
				.map((i) => i.text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
				.join("|"),
			"g",
		);
		return matches.text
			.replace(PUA_REGEX, "")
			.replace(allFragments, `${MARK_START}$&${MARK_END}`);
	});

	const renderAction = (action: AutomodAction) => {
		switch (action.type) {
			case "Block":
				return "Blocked";
			// TODO: better styling for Timeout duration
			// case "Timeout": return <>Timed out <Duration ms={action.duration} /></>
			case "Timeout":
				return "Timed out";
			case "Remove":
				return "Message removed";
			case "SendAlert":
				return null; // redundant
		}
	};

	const author = api.users.use(() => m().user_id ?? undefined);
	const channel = api.channels.use(() => m().channel_id ?? undefined);
	const created = () => getDate(props.message.created_at);

	const fmt = new Intl.ListFormat();

	return (
		<article
			ref={props.messageArticleRef}
			class="message menu-message"
			data-message-id={props.message.id}
			classList={{
				separate: props.separate,
			}}
			onClick={props.handleClick}
			onMouseDown={(e) => {
				props.onMouseDown(e);
				props.handleAltClick(e);
			}}
			onMouseEnter={(e) => {
				props.setHovered(true);
				toolbar.setTarget({ message: props.message, element: e.currentTarget });
			}}
			onMouseLeave={(e) => {
				props.setHovered(false);
				const toolbarEl = toolbar.containerRef();
				if (
					toolbarEl &&
					e.relatedTarget instanceof Node &&
					toolbarEl.contains(e.relatedTarget)
				) {
					return;
				}
				toolbar.setTarget(null);
			}}
		>
			<div class="content">
				<div class="automod-execution markdown">
					<div class="automod-execution-header">
						<a
							href={`/room/${props.room_id}/settings/automod`}
							tabIndex={tabbable() ? 0 : -1}
						>
							automod
						</a>{" "}
						execution
						<Show when={channel()}>
							{(ch) => (
								<>
									{" "}
									in{" "}
									<span
										class="mention mention-channel"
										onClick={(e) => {
											e.stopPropagation();
											e.preventDefault();
											navigate(`/channel/${ch().id}`);
										}}
									>
										#{ch().name}
									</span>
								</>
							)}
						</Show>
					</div>
					<article class="message separate">
						<aside class="aside">
							<Avatar
								user={author()}
								animate={false /* TODO: make this work */}
							/>
							<Time date={created()} animGroup="message-ts" format="time" />
						</aside>
						<div class="content">
							<h3 class="header">
								<UserDisplayName
									// TODO: dedicated "guest" user id?
									user_id={
										author()?.id ?? "00000000-0000-7000-0000-0000726f6f74"
									}
									class="author"
								/>
								<Time
									date={created()}
									animGroup="message-ts"
									class="onlytime"
									format="time"
								/>
								<Time
									date={created()}
									animGroup="message-ts"
									class="full"
									format="full"
								/>
							</h3>
							<Markdown
								class="body"
								content={content()}
								kindaInline
								allowMarkFormatting
							/>
						</div>
					</article>
					<div class="automod-execution-details">
						<Show when={m().flagged_message_id}>
							{(mid) => (
								<a
									href={`/channel/${m().channel_id}/message/${mid()}`}
									tabIndex={tabbable() ? 0 : -1}
								>
									jump
								</a>
							)}
						</Show>
						<div class="rules">
							<strong>Rules: </strong>
							{fmt.format(m().rules.map((i) => i.name))}
						</div>
						<div class="actions">
							<strong>Actions: </strong>
							{fmt.format(
								m()
									.actions.map(renderAction)
									.filter((i) => i !== null),
							)}{" "}
						</div>
					</div>
				</div>
			</div>
		</article>
	);
}

export function SystemMessageNudge(props: SystemMessageBaseProps) {
	const { t } = useCtx();

	return (
		<SystemMessage
			{...props}
			icon={icQuestion} // TODO: better icon
			class="message-dim-content"
			content={
				<div
					class="body markdown"
					classList={{ local: props.message.is_local }}
				>
					{/* @ts-ignore */}
					{renderTemplate(
						t("message_content.nudge"),
						<span class="author">
							<UserDisplayName
								user_id={props.message.author_id}
								room_id={props.room_id}
								onClick
							/>
						</span>,
					)}
				</div>
			}
		/>
	);
}
