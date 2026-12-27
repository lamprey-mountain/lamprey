// TODO: split apart this component?

import {
	autoUpdate,
	type ClientRectObject,
	computePosition,
	flip,
	offset,
	type Placement,
	type ReferenceElement,
	type Strategy,
	shift,
} from "@floating-ui/dom";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	Match,
	onCleanup,
	type ParentProps,
	Show,
	Switch,
} from "solid-js";
import { createStore } from "solid-js/store";
import { Portal } from "solid-js/web";
import { useChannels, useRoomMembers, useThreadMembers, useUsers } from "@/api";
import { useCtx } from "@/app/context";
import { Autocomplete } from "@/atoms/Autocomplete.tsx";
import { EmojiPicker } from "@/atoms/EmojiPicker.tsx";
import { DocumentComments } from "@/components/document/DocumentComments.tsx";
import { DocumentTocPopout } from "@/components/document/DocumentTocPopout.tsx";
import {
	PopupEventEditor,
	useCalendarPopup,
} from "@/components/features/calendar/Calendar.tsx";
import { ThreadPopout } from "@/components/features/chat/ThreadPopout.tsx";
import { ThreadActivity } from "@/components/features/forum/ThreadActivity.tsx";
import { Authenticate } from "@/components/shared/Authenticate.tsx";
import {
	EmojiInfo,
	type EmojiInfoProps,
} from "@/components/shared/CustomEmojiInfo.tsx";
import { UserProfile } from "@/components/shared/UserProfile.tsx";
import { UserProfileEdit } from "@/components/shared/UserProfileEdit.tsx";
import {
	CalendarEventMenu,
	ChannelMenu,
	ChannelNavMenu,
	ChannelNotificationMenu,
	ColorPickerOptions,
	EmojiMenu,
	FolderMenu,
	InviteApplicationMenu,
	MediaAdminMenu,
	MemberRolesMenu,
	MessageMenu,
	PermissionOverwriteMenu,
	RedexMenu,
	RoleMenu,
	RoomAdminMenu,
	RoomMenu,
	ScriptChangeMenu,
	ScriptDeployMenu,
	ScriptEvalMenu,
	SettingsMenu,
	TopicMenu,
	UserAdminMenu,
	UserMenu,
	ViewChannelMenu,
	ViewMenu,
	VoiceInputMenu,
	VoiceMenu,
	VoiceOutputMenu,
} from "@/menus/mod.ts";
import { Menu as MenuRoot } from "@/menus/Parts.tsx";
import { getModal } from "@/modals/mod.tsx";
import { FormattingToolbar } from "./FormattingToolbar.tsx";
import type { Menu } from "./menu.tsx";
import {
	useAutocomplete,
	useFormattingToolbar,
	useMenu,
	useUserPopout,
} from "./mod.tsx";
import { type Modal, useModals } from "./modal.tsx";

type FloatingPosition = {
	x: number;
	y: number;
	strategy: Strategy;
	placement: Placement;
};

export function OverlayProvider(props: ParentProps) {
	const ctx = useCtx();
	const { menu } = useMenu();
	const { state: autocompleteState } = useAutocomplete();
	const { userView } = useUserPopout();
	const { toolbar, hideToolbar } = useFormattingToolbar();
	const users2 = useUsers();
	const roomMembers2 = useRoomMembers();
	const threadMembers2 = useThreadMembers();
	const [modals] = useModals();
	const { popup: calendarPopup, closePopup: closeCalendarPopup } =
		useCalendarPopup();

	const [toolbarRef, setToolbarRef] = createSignal<HTMLElement>();
	const [toolbarFloating, setToolbarFloating] = createStore<FloatingPosition>({
		x: 0,
		y: 0,
		strategy: "fixed",
		placement: "top",
	});

	const [popupRef, setPopupRef] = createSignal<HTMLElement>();
	const [popupFloating, setPopupFloating] = createStore<FloatingPosition>({
		x: 0,
		y: 0,
		strategy: "absolute",
		placement: "bottom-start",
	});

	createEffect(() => {
		const reference = toolbar().reference;
		const floating = toolbarRef();
		if (!reference || !floating) return;

		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				placement: "top",
				middleware: [offset({ mainAxis: 8 }), flip(), shift({ padding: 8 })],
			}).then(({ x, y, strategy, placement }) => {
				setToolbarFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	createEffect(() => {
		const referenceEl = calendarPopup()?.ref;
		const floatingEl = popupRef();
		if (!referenceEl || !floatingEl) return;

		const cleanup = autoUpdate(referenceEl, floatingEl, () => {
			computePosition(referenceEl, floatingEl, {
				placement: calendarPopup()?.placement ?? "bottom-start",
				middleware: [
					offset({ mainAxis: 8 }),
					flip(),
					shift({ mainAxis: true, crossAxis: true, padding: 8 }),
				],
			}).then(({ x, y, strategy, placement }) => {
				setPopupFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	const [menuParentRef, setMenuParentRef] = createSignal<ReferenceElement>();
	const [menuRef, setMenuRef] = createSignal<HTMLElement>();
	const [menuFloating, setMenuFloating] = createStore<FloatingPosition>({
		x: 0,
		y: 0,
		strategy: "absolute",
		placement: "right-start",
	});

	createEffect(() => {
		const reference = menuParentRef();
		const floating = menuRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
				placement: "right-start",
			}).then(({ x, y, strategy, placement }) => {
				setMenuFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	const [autocompleteRef, setAutocompleteRef] = createSignal<HTMLElement>();
	const [autocompleteFloating, setAutocompleteFloating] =
		createStore<FloatingPosition>({
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "top-start",
		});

	createEffect(() => {
		const reference = autocompleteState.reference;
		const floating = autocompleteRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [offset({ mainAxis: 8 })],
				placement: "top-start",
			}).then(({ x, y, strategy, placement }) => {
				setAutocompleteFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	const [userViewRef, setUserViewRef] = createSignal<HTMLElement>();
	const [userViewFloating, setUserViewFloating] = createStore<FloatingPosition>(
		{
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "right-start",
		},
	);

	createEffect(() => {
		const reference = userView()?.ref;
		const floating = userViewRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			const v = userView();
			computePosition(reference, floating, {
				middleware: [
					flip(),
					shift({ mainAxis: true, crossAxis: true, padding: 8 }),
					offset({ mainAxis: 4 }),
				],
				placement:
					v?.source === "message"
						? "right-start"
						: v?.source === "user-tray"
							? "top-start"
							: "left-start",
			}).then(({ x, y, strategy, placement }) => {
				setUserViewFloating({ x, y, strategy, placement });
				if (v?.source === "user-tray") {
					floating.style.width = `${reference.getBoundingClientRect().width - 16}px`;
				} else {
					floating.style.width = "";
				}
			});
		});
		onCleanup(cleanup);
	});

	const [threadsViewRef, setThreadsViewRef] = createSignal<HTMLElement>();
	const [threadsViewFloating, setThreadsViewFloating] =
		createStore<FloatingPosition>({
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "bottom-end",
		});

	createEffect(() => {
		const reference = ctx.threadsView()?.ref;
		const floating = threadsViewRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
				placement: "bottom-end",
			}).then(({ x, y, strategy, placement }) => {
				setThreadsViewFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	const [activityLogViewRef, setActivityLogViewRef] =
		createSignal<HTMLElement>();
	const [activityLogViewFloating, setActivityLogViewFloating] =
		createStore<FloatingPosition>({
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "bottom-end",
		});

	const [documentCommentsViewRef, setDocumentCommentsViewRef] =
		createSignal<HTMLElement>();
	const [documentCommentsViewFloating, setDocumentCommentsViewFloating] =
		createStore<FloatingPosition>({
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "bottom-end",
		});

	const [documentTocViewRef, setDocumentTocViewRef] =
		createSignal<HTMLElement>();
	const [documentTocViewFloating, setDocumentTocViewFloating] =
		createStore<FloatingPosition>({
			x: 0,
			y: 0,
			strategy: "absolute",
			placement: "bottom-end",
		});

	createEffect(() => {
		const reference = ctx.activityLogView()?.ref;
		const floating = activityLogViewRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
				placement: "bottom-end",
			}).then(({ x, y, strategy, placement }) => {
				setActivityLogViewFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	createEffect(() => {
		const reference = ctx.documentCommentsView()?.ref;
		const floating = documentCommentsViewRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
				placement: "bottom-end",
			}).then(({ x, y, strategy, placement }) => {
				setDocumentCommentsViewFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	createEffect(() => {
		const reference = ctx.documentTocView()?.ref;
		const floating = documentTocViewRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [shift({ mainAxis: true, crossAxis: true, padding: 8 })],
				placement: "bottom-end",
			}).then(({ x, y, strategy, placement }) => {
				setDocumentTocViewFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	const [popoutRef, setPopoutRef] = createSignal<HTMLElement>();
	const [popoutFloating, setPopoutFloating] = createStore<FloatingPosition>({
		x: 0,
		y: 0,
		strategy: "absolute",
		placement: "top",
	});

	createEffect(() => {
		const reference = ctx.popout()?.ref;
		const floating = popoutRef();
		if (!reference || !floating) return;
		const cleanup = autoUpdate(reference, floating, () => {
			computePosition(reference, floating, {
				middleware: [
					offset({ mainAxis: 4 }),
					shift({ mainAxis: true, crossAxis: true, padding: 8 }),
					flip(),
				],
				placement: ctx.popout()?.placement ?? "top",
			}).then(({ x, y, strategy, placement }) => {
				setPopoutFloating({ x, y, strategy, placement });
			});
		});
		onCleanup(cleanup);
	});

	createEffect(() => {
		const popout = ctx.popout();
		if (
			!popout ||
			(popout.id !== "authenticate" && popout.id !== "custom-emoji-info")
		)
			return;

		const handleMouseDown = (e: MouseEvent) => {
			const target = e.target as HTMLElement;
			const floating = popoutRef();
			const reference = popout.ref;

			if (
				(floating && floating.contains(target)) ||
				(reference && reference.contains(target))
			) {
				return;
			}

			ctx.setPopout(null);
		};

		const handleKeyDown = (e: KeyboardEvent) => {
			if (e.code === "Escape") {
				e.preventDefault();
				ctx.setPopout(null);
			}
		};

		document.addEventListener("mousedown", handleMouseDown);
		document.addEventListener("keydown", handleKeyDown);
		onCleanup(() => {
			document.removeEventListener("mousedown", handleMouseDown);
			document.removeEventListener("keydown", handleKeyDown);
		});
	});

	createEffect(() => {
		menu();

		setMenuParentRef({
			getBoundingClientRect(): ClientRectObject {
				const m = menu();
				if (!m) return {} as ClientRectObject;
				return {
					x: m.x,
					y: m.y,
					left: m.x,
					top: m.y,
					right: m.x,
					bottom: m.y,
					width: 0,
					height: 0,
				};
			},
		});
	});

	// TODO: use Switch/Match instead?
	function getMenu(menu: Menu) {
		const channels = useChannels();
		switch (menu.type) {
			case "room": {
				return menu.admin ? (
					<RoomAdminMenu room_id={menu.room_id} />
				) : (
					<RoomMenu room_id={menu.room_id} />
				);
			}
			case "media": {
				return <MediaAdminMenu media_id={menu.media_id} />;
			}
			case "channel": {
				return <ChannelMenu channel_id={menu.channel_id} />;
			}
			case "channel_notifications": {
				const channel = channels.use(() => menu.channel_id);
				return (
					<Show when={channel()}>
						{(c) => (
							<MenuRoot>
								<ChannelNotificationMenu channel={c()} inline />
							</MenuRoot>
						)}
					</Show>
				);
			}
			case "voice": {
				const channel = channels.use(() => menu.channel_id);
				return (
					<Show when={channel()}>{(c) => <VoiceMenu channel={c()} />}</Show>
				);
			}
			case "message": {
				return (
					<MessageMenu
						channel_id={menu.channel_id}
						message_id={menu.message_id}
						version_id={menu.version_id}
					/>
				);
			}
			case "user": {
				// server admin panel: no room context
				if (menu.admin && !menu.room_id) {
					return <UserAdminMenu user_id={menu.user_id} />;
				}
				return (
					<UserMenu
						user_id={menu.user_id}
						room_id={menu.room_id}
						channel_id={menu.channel_id}
						admin={menu.admin}
					/>
				);
			}
			case "settings": {
				return <SettingsMenu />;
			}
			case "voice_input": {
				return <VoiceInputMenu />;
			}
			case "voice_output": {
				return <VoiceOutputMenu />;
			}
			case "folder": {
				return <FolderMenu folder_id={menu.folder_id} />;
			}
			case "view": {
				return <ViewMenu view_id={menu.view_id} />;
			}
			case "view_channel": {
				return (
					<ViewChannelMenu
						view_id={menu.view_id}
						channel_id={menu.channel_id}
					/>
				);
			}
			case "emoji": {
				return (
					<EmojiMenu
						key={menu.key}
						id={menu.id}
						name={menu.name}
						content={menu.content}
						animated={menu.animated}
					/>
				);
			}
			case "role": {
				return <RoleMenu role_id={menu.role_id} room_id={menu.room_id} />;
			}
			case "member_roles": {
				return (
					<MemberRolesMenu room_id={menu.room_id} user_id={menu.user_id} />
				);
			}
			case "topic": {
				return <TopicMenu channel_id={menu.channel_id} />;
			}
			case "permission_overwrite": {
				return (
					<PermissionOverwriteMenu
						channel_id={menu.channel_id}
						overwrite_id={menu.overwrite_id}
						overwrite_type={menu.overwrite_type}
						onDelete={menu.onDelete}
					/>
				);
			}
			case "calendar_event": {
				return (
					<CalendarEventMenu
						channel_id={menu.channel_id}
						event={menu.event}
						anchor={menu.anchor}
					/>
				);
			}
			case "channel_nav": {
				return <ChannelNavMenu room_id={menu.room_id} view_id={menu.view_id} />;
			}
			case "invite_application": {
				return <InviteApplicationMenu app={menu.app} />;
			}
			case "color_picker_options": {
				return (
					<ColorPickerOptions onColorSpaceChange={menu.onColorSpaceChange} />
				);
			}
			case "redex": {
				return (
					<RedexMenu
						redex_id={menu.redex_id}
						channel_id={menu.channel_id}
						view_id={menu.view_id}
					/>
				);
			}
			case "script_change": {
				return <ScriptChangeMenu change_id={menu.change_id} data={menu.data} />;
			}
			case "script_deploy": {
				return (
					<ScriptDeployMenu
						deploy={menu.deploy}
						is_live={menu.is_live}
						can_deploy={menu.can_deploy}
						can_manage={menu.can_manage}
						onViewSource={menu.onViewSource}
						onRollback={menu.onRollback}
						onDelete={menu.onDelete}
					/>
				);
			}
			case "script_eval": {
				return (
					<ScriptEvalMenu
						eval={menu.eval}
						can_manage={menu.can_manage}
						onStop={menu.onStop}
					/>
				);
			}
		}
	}

	const userViewData = createMemo(() => {
		const uv = userView();
		if (!uv) return null;
		const user = users2.use(() => uv.user_id);
		const room_member = uv.room_id
			? roomMembers2.use(() => `${uv.room_id!}:${uv.user_id}`)
			: () => null;
		const thread_member = uv.channel_id
			? threadMembers2.use(() => `${uv.channel_id!}:${uv.user_id}`)
			: () => null;
		return { user, room_member, thread_member };
	});

	return (
		<>
			{props.children}
			<Portal mount={document.getElementById("overlay")!}>
				<For each={modals}>{(modal) => getModal(modal as Modal)}</For>
				<Show when={menu()}>
					<div class="contextmenu">
						<div
							ref={setMenuRef}
							class="inner"
							style={{
								position: menuFloating.strategy,
								top: "0px",
								left: "0px",
								translate: `${menuFloating.x}px ${menuFloating.y}px`,
							}}
						>
							{getMenu(menu()!)}
						</div>
					</div>
				</Show>
				<Show when={ctx.popout()?.id === "emoji" && ctx.popout()?.ref}>
					<div
						ref={setPopoutRef}
						style={{
							position: popoutFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${popoutFloating.x}px ${popoutFloating.y}px`,
							"z-index": 100,
						}}
					>
						<EmojiPicker
							{...(ctx.popout()?.props as {
								selected: (value: string | null, shiftKey: boolean) => void;
							})}
						/>
					</div>
				</Show>
				<Show
					when={ctx.popout()?.id === "custom-emoji-info" && ctx.popout()?.ref}
				>
					<div
						ref={setPopoutRef}
						style={{
							position: popoutFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${popoutFloating.x}px ${popoutFloating.y}px`,
							"z-index": 100,
						}}
					>
						<div
							class="user-popout-animate"
							data-placement={userViewFloating.placement}
						>
							<EmojiInfo {...(ctx.popout()?.props as EmojiInfoProps)} />
						</div>
					</div>
				</Show>
				<Show when={ctx.popout()?.id === "authenticate" && ctx.popout()?.ref}>
					<div
						ref={setPopoutRef}
						style={{
							position: popoutFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${popoutFloating.x}px ${popoutFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Authenticate />
					</div>
				</Show>
				<Show when={ctx.threadsView()}>
					<div
						ref={setThreadsViewRef}
						style={{
							position: threadsViewFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${threadsViewFloating.x}px ${threadsViewFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Show when={ctx.threadsView()?.channel_id}>
							{(cid) => <ThreadPopout channel_id={cid()} />}
						</Show>
					</div>
				</Show>
				<Show when={ctx.documentCommentsView()}>
					<div
						ref={setDocumentCommentsViewRef}
						style={{
							position: documentCommentsViewFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${documentCommentsViewFloating.x}px ${documentCommentsViewFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Show when={ctx.documentCommentsView()?.channel_id}>
							{(cid) => <DocumentComments channel_id={cid()} />}
						</Show>
					</div>
				</Show>
				<Show when={ctx.documentTocView()}>
					<div
						ref={setDocumentTocViewRef}
						style={{
							position: documentTocViewFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${documentTocViewFloating.x}px ${documentTocViewFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Show when={ctx.documentTocView()}>
							{(view) => (
								<DocumentTocPopout
									headings={view().headings}
									onSelect={view().onSelect}
								/>
							)}
						</Show>
					</div>
				</Show>
				<Show when={ctx.activityLogView()}>
					<div
						ref={setActivityLogViewRef}
						style={{
							position: activityLogViewFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${activityLogViewFloating.x}px ${activityLogViewFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Show when={ctx.activityLogView()?.channel_id}>
							{(cid) => <ThreadActivity channel_id={cid()} />}
						</Show>
					</div>
				</Show>
				<Show when={autocompleteState.visible}>
					<div
						ref={setAutocompleteRef}
						style={{
							position: autocompleteFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${autocompleteFloating.x}px ${autocompleteFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Autocomplete />
					</div>
				</Show>
				<Show when={toolbar().visible}>
					<div
						ref={setToolbarRef}
						style={{
							position: toolbarFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${toolbarFloating.x}px ${toolbarFloating.y}px`,
							"z-index": 1000,
						}}
					>
						<FormattingToolbar onClose={hideToolbar} />
					</div>
				</Show>
				<Show when={calendarPopup()}>
					<div
						ref={setPopupRef}
						style={{
							position: popupFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${popupFloating.x}px ${popupFloating.y}px`,
							"z-index": 100,
						}}
					>
						<Show when={calendarPopup()?.props.channel_id}>
							{(cid) => (
								<PopupEventEditor
									channel_id={cid()}
									event={calendarPopup()?.props.event}
									onClose={closeCalendarPopup}
								/>
							)}
						</Show>
					</div>
				</Show>
				<Show when={userViewData()}>
					<div
						ref={setUserViewRef}
						style={{
							position: userViewFloating.strategy,
							top: "0px",
							left: "0px",
							translate: `${userViewFloating.x}px ${userViewFloating.y}px`,
							"z-index": 100,
						}}
					>
						<div
							class="user-popout-animate"
							data-placement={userViewFloating.placement}
						>
							<Show when={userViewData()?.user()}>
								<Switch>
									<Match when={userView()?.source === "user-tray"}>
										<UserProfileEdit
											user={userViewData()?.user()!}
											room_member={userViewData()?.room_member() ?? undefined}
											thread_member={
												userViewData()?.thread_member() ?? undefined
											}
										/>
									</Match>
									<Match when={true}>
										<UserProfile
											user={userViewData()?.user()!}
											room_member={userViewData()?.room_member() ?? undefined}
											thread_member={
												userViewData()?.thread_member() ?? undefined
											}
										/>
									</Match>
								</Switch>
							</Show>
						</div>
					</div>
				</Show>
			</Portal>
		</>
	);
}
