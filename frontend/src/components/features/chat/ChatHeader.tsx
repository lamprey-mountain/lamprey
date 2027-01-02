import type { Channel } from "sdk";
import { createMemo, createSignal, Match, Show, Switch } from "solid-js";
import { useChannels, useMessages, useRoomMembers } from "@/api";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { Markdown } from "@/atoms/Markdown.tsx";
import { createTooltip } from "@/atoms/Tooltip";
import { SearchInput } from "@/components/features/search/SearchInput";
import { ChannelIcon } from "@/components/shared/User";
import { useChannel } from "@/contexts/channel";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { useMenu } from "@/contexts/menu.tsx";
import { useModals } from "@/contexts/modal.tsx";
import { usePermissions } from "@/hooks/usePermissions.ts";
import { isChannelLocked } from "@/lib/permissions/calculator";
import type { ChannelReadState } from "@/types/chat";
import {
	channelDescription,
	channelDisplayName,
	isAutoDescription,
} from "@/utils/channel";
import { getDate } from "@/utils/general";
import {
	icActivityLog,
	icCall,
	icX as icCancel,
	icDelete,
	icInbox,
	icMembers,
	icPin,
	icEmojiSymbols as icRemove,
	icThread as icThreads,
} from "@/utils/icons";
import { useVoice } from "../voice/context";

type ChatHeaderProps = {
	channel: Channel;
	showMembersButton?: boolean;
};

export const ChatHeader = (props: ChatHeaderProps) => {
	const ctx = useCtx();
	const channels2 = useChannels();
	const messagesService = useMessages();
	const roomMembers = useRoomMembers();
	const [channelState, setChannelState] = useChannel()!;
	const [, modalctl] = useModals();
	const { menu, setMenu } = useMenu();
	const [hovered, setHovered] = createSignal(false);
	const currentUser = useCurrentUser();
	const [editingName, setEditingName] = createSignal<string | undefined>();
	let inputRef!: HTMLInputElement;

	const topicTooltip = createTooltip({ tip: () => "Click to view topic" });
	const deleteTooltip = createTooltip({ tip: () => "Delete" });
	const removeTooltip = createTooltip({ tip: () => "Remove" });
	const cancelTooltip = createTooltip({ tip: () => "Cancel" });
	const callTooltip = createTooltip({ tip: () => "Start call" });
	const threadsTooltip = createTooltip({ tip: () => "Threads" });
	const pinnedTooltip = createTooltip({ tip: () => "Show pinned messages" });
	const membersTooltip = createTooltip({ tip: () => "Show members" });
	const activityTooltip = createTooltip({
		tip: () => ctx.t("thread_activity.show"),
	});
	const notifTooltip = createTooltip({ tip: () => "Notification settings" });

	const selected = () => channelState.selectedMessages;
	const isSelecting = () => channelState.selectMode;

	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id as string | undefined,
		() => props.channel.room_id as string | undefined,
		() => props.channel.id,
	);

	const isThread = () =>
		props.channel.type === "ThreadPublic" ||
		props.channel.type === "ThreadPrivate" ||
		props.channel.type === "ThreadForum2";

	const roomMember = () => {
		const room_id = props.channel.room_id;
		const user_id = currentUser()?.id;
		return room_id && user_id
			? roomMembers.cache.get(`${room_id}:${user_id}`)
			: undefined;
	};

	const canEditChannelName = () => {
		if (props.channel.type === "Dm") return false;
		if (!isThread()) return hasPermission("ChannelManage");
		if (hasPermission("ThreadManage")) return true;
		if (isChannelLocked(props.channel, roomMember())) return false;
		return (
			props.channel.creator_id === currentUser()?.id ||
			hasPermission("ThreadEdit")
		);
	};

	const canDeleteMessages = () => hasPermission("MessageDelete");
	const canRemoveMessages = () => hasPermission("MessageRemove");

	const exitSelectMode = () => {
		setChannelState("selectMode", false);
		setChannelState("selectedMessages", []);
	};

	const deleteSelected = () => {
		modalctl.confirm(
			`Are you sure you want to delete ${selected().length} messages?`,
			(confirmed) => {
				if (!confirmed) return;
				messagesService.deleteBulk(props.channel.id, selected());
				exitSelectMode();
			},
		);
	};

	const removeSelected = () => {
		modalctl.confirm(
			`Are you sure you want to remove ${selected().length} messages?`,
			(confirmed) => {
				if (!confirmed) return;
				messagesService.removeBulk(props.channel.id, selected());
				exitSelectMode();
			},
		);
	};

	const toggleMembers = () => {
		const c = ctx.preferences();
		ctx.setPreferences({
			...c,
			frontend: {
				...c.frontend,
				showMembers: !(c.frontend.showMembers ?? true),
			},
		});
	};

	const isShowingPinned = () => channelState.pinned_view;

	const togglePinned = () => {
		setChannelState("pinned_view", (v) => !v);
	};

	const hasChannelNotifications = () =>
		props.channel.type !== "Dm" &&
		props.channel.type !== "Gdm" &&
		props.channel.type !== "Category";

	const toggleNotifications = (
		e: MouseEvent & { currentTarget: HTMLButtonElement },
	) => {
		const current = menu();
		if (
			current?.type === "channel_notifications" &&
			current.channel_id === props.channel.id
		) {
			setMenu(null);
			return;
		}

		const rect = e.currentTarget.getBoundingClientRect();
		setTimeout(() => {
			setMenu({
				x: rect.left,
				y: rect.bottom,
				type: "channel_notifications",
				channel_id: props.channel.id,
			});
		});
	};

	const startEditingName = () => {
		if (!canEditChannelName()) return;
		setEditingName(name());
		setTimeout(() => inputRef.focus());
	};

	const [isSaving, setIsSaving] = createSignal(false);

	const saveName = async () => {
		const newName = editingName()?.trim();
		if (newName && newName !== name()) {
			setIsSaving(true);
			try {
				await channels2.update(props.channel.id, { name: newName });
			} finally {
				queueMicrotask(() => {
					setIsSaving(false);
					setEditingName(undefined);
				});
			}
		} else {
			setEditingName(undefined);
		}
	};

	const cancelEditingName = () => {
		setEditingName(undefined);
	};

	const handleKeyDown = (e: KeyboardEvent) => {
		if (e.key === "Enter") {
			e.preventDefault();
			e.stopPropagation();
			saveName();
		} else if (e.key === "Escape") {
			cancelEditingName();
		}
	};

	// TODO: make name an Option; optional for threads(?) and None for dms
	const isAutoName = () =>
		props.channel.name === "thread" && !!props.channel.auto_name;

	const name = createMemo(() => {
		if (props.channel.type === "Dm") {
			const user_id = currentUser()?.id;
			return (
				props.channel.recipients?.find((i) => i.id !== user_id)?.name ?? "dm"
			);
		}

		return channelDisplayName(props.channel);
	});

	const hasPins = () =>
		props.channel.type === "Text" ||
		props.channel.type === "ThreadPublic" ||
		props.channel.type === "ThreadPrivate" ||
		props.channel.type === "ThreadForum2" ||
		props.channel.type === "Announcement" ||
		props.channel.type === "Dm" ||
		props.channel.type === "Gdm" ||
		props.channel.type === "Voice" ||
		props.channel.type === "Broadcast";

	const [_voice, voiceActions] = useVoice();

	return (
		<header
			class="chat-header"
			classList={{
				selecting: isSelecting(),
				deleted: !!props.channel.deleted_at,
			}}
			onMouseEnter={[setHovered, true]}
			onMouseLeave={[setHovered, false]}
		>
			<div class="channel-icon">
				<ChannelIcon channel={props.channel} animate={hovered()} />
			</div>

			<div
				class="name"
				data-focus-ring-target
				classList={{
					editable: !isSelecting() && canEditChannelName(),
					editing: editingName() !== undefined,
				}}
				tabindex="0"
				onClick={startEditingName}
				onKeyDown={(e) => {
					if (e.key === "Enter") {
						e.preventDefault();
						startEditingName();
					}
				}}
			>
				<Switch>
					<Match when={isSelecting()}>
						<h3 class="name-text">{selected().length} message(s) selected</h3>
					</Match>
					<Match when={isSaving()}>
						<h3 class="name-text local">{editingName()}</h3>
					</Match>
					<Match when={editingName() !== undefined}>
						<input
							ref={inputRef}
							placeholder="awesome-channel"
							class="name-input"
							type="text"
							value={editingName()}
							onInput={(e) => setEditingName(e.currentTarget.value)}
							onBlur={saveName}
							onKeyDown={handleKeyDown}
						/>
					</Match>
					<Match when={true}>
						<h3
							class="name-text"
							classList={{ "name-automatic": isAutoName() }}
						>
							{name()}
						</h3>
					</Match>
				</Switch>
			</div>

			<Show when={channelDescription(props.channel)}>
				{/*<span class="dim" style="white-space:pre;font-size:1em">*/}
				<div>{"  -  "}</div>
				<div
					class="topic"
					onClick={() => {
						// TODO: extract into function
						if (channelDescription(props.channel)) {
							modalctl.open({
								type: "channel_topic",
								channel_id: props.channel.id,
							});
						}
					}}
					onContextMenu={(e) => {
						// TODO: extract into function
						e.preventDefault();
						queueMicrotask(() => {
							setMenu({
								x: e.clientX,
								y: e.clientY,
								type: "topic",
								channel_id: props.channel.id,
							});
						});
					}}
					ref={topicTooltip.content}
				>
					<Show when={channelDescription(props.channel)}>
						{(desc) => (
							<Markdown
								content={desc()}
								classList={{
									"description-automatic": isAutoDescription(props.channel),
								}}
							/>
						)}
					</Show>
				</div>
			</Show>
			<div class="spacer"></div>
			{/* TODO: tooltips */}
			<Show when={isSelecting()}>
				<menu class="menu">
					{/* TODO: forwarding selected messages */}
					<Show when={canDeleteMessages()}>
						<button
							type="button"
							class="button icon-button danger"
							onClick={deleteSelected}
							ref={deleteTooltip.content}
						>
							<Icon src={icDelete} color={null} />
						</button>
					</Show>
					<Show when={canRemoveMessages()}>
						<button
							type="button"
							class="button icon-button danger"
							onClick={removeSelected}
							ref={removeTooltip.content}
						>
							<Icon src={icRemove} color={null} />
						</button>
					</Show>
					<button
						type="button"
						class="button icon-button"
						onClick={exitSelectMode}
						ref={cancelTooltip.content}
					>
						<Icon src={icCancel} color={null} />
					</button>
				</menu>
			</Show>
			<Show when={!isSelecting()}>
				<SearchInput channel={props.channel} />
				<menu class="menu">
					<Show when={hasChannelNotifications()}>
						<button
							type="button"
							class="button icon-button"
							onClick={toggleNotifications}
							ref={notifTooltip.content}
						>
							<Icon src={icInbox} color={null} />
						</button>
					</Show>
					<Show
						when={props.channel.type === "Dm" || props.channel.type === "Gdm"}
					>
						<button
							type="button"
							class="button icon-button"
							aria-keyshortcuts={
								props.channel.type === "Dm" ? "Control+'" : undefined
							}
							onClick={() => voiceActions.selectChannel(props.channel.id)}
							ref={callTooltip.content}
						>
							<Icon src={icCall} color={null} />
						</button>
					</Show>
					<Show
						when={
							props.channel.type === "Text" ||
							props.channel.type === "Announcement" ||
							props.channel.type === "Gdm"
						}
					>
						<button
							type="button"
							class="button icon-button"
							classList={{ active: ctx.threadsView() !== null }}
							onClick={(e) => {
								if (!ctx.threadsView()) {
									const ref = e.currentTarget;
									setTimeout(() => {
										ctx.setThreadsView({
											channel_id: props.channel.id,
											ref,
										});
									});
								}
							}}
							ref={(el) => {
								threadsTooltip.content(el);
								ctx.setHeaderThreadsButtonRef(el);
							}}
						>
							<Icon src={icThreads} color={null} />
						</button>
					</Show>
					<Show when={props.channel.type === "ThreadForum2"}>
						<button
							type="button"
							class="button icon-button"
							aria-label={ctx.t("thread_activity.title")}
							aria-expanded={
								ctx.activityLogView()?.channel_id === props.channel.id
							}
							onClick={(e) => {
								if (ctx.activityLogView()?.channel_id !== props.channel.id) {
									const ref = e.currentTarget;
									setTimeout(() => {
										ctx.setActivityLogView({
											channel_id: props.channel.id,
											ref,
										});
									});
								}
							}}
							ref={activityTooltip.content}
						>
							<Icon src={icActivityLog} />
						</button>
					</Show>
					<Show when={hasPins()}>
						<PinButton
							channel={props.channel}
							active={isShowingPinned()}
							onClick={togglePinned}
							buttonRef={pinnedTooltip.content}
						/>
					</Show>
					<Show when={props.showMembersButton ?? true}>
						<button
							type="button"
							class="button icon-button"
							aria-keyshortcuts="Control+U"
							onClick={toggleMembers}
							ref={membersTooltip.content}
						>
							<Icon src={icMembers} color={null} />
						</button>
					</Show>
				</menu>
			</Show>
		</header>
	);
};

function PinButton(props: {
	channel: Channel;
	active: boolean;
	onClick: () => void;
	buttonRef: (el: HTMLElement) => void;
}) {
	const channels2 = useChannels();
	const messagesService = useMessages();
	const pinned = messagesService.listPinned(() => props.channel.id);

	const pinsReadAt = (): string | null | undefined => {
		const channel: ChannelReadState | undefined = channels2.get(
			props.channel.id,
		);
		return channel?.pins_read_at;
	};

	const hasUnreadPins = () => {
		const items = pinned()?.items;
		if (!items?.length) return false;

		const read_at = pinsReadAt();
		// pins that were never read count as unread
		if (!read_at) return true;

		const read_time = getDate(read_at).getTime();
		return items.some(
			(m) => getDate(m.pinned?.time ?? m.created_at).getTime() > read_time,
		);
	};

	return (
		<button
			type="button"
			class="button icon-button pin-button"
			aria-keyshortcuts="Control+P"
			classList={{ active: props.active }}
			onClick={props.onClick}
			ref={props.buttonRef}
		>
			<Icon src={icPin} color={null} />
			<Show when={hasUnreadPins()}>
				<span class="unread-indicator" />
			</Show>
		</button>
	);
}
