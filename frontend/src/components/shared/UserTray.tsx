import { A } from "@solidjs/router";
import { createSignal, from, Match, onCleanup, Show, Switch } from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { createPopup } from "@/app/popup";
import { Duration } from "@/atoms/Duration.tsx";
import { Icon } from "@/atoms/Icon";
import { ToggleIcon } from "@/atoms/ToggleIcon.tsx";
import { createTooltip } from "@/atoms/Tooltip";
import { AvatarWithStatus } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { useMenu, useUserPopout } from "@/contexts/mod.tsx";
import { useNavigate } from "@/contexts/router";
import type { UserT } from "@/types";
import {
	icCamera,
	icCancel,
	icExit,
	icHeadphones,
	icMic,
	icScreenshare,
	icSettings,
} from "@/utils/icons";
import { useVoice } from "../features/voice/context";
import { VoiceDebug } from "../features/voice/VoiceDebug";

// TODO: move voice parts to a separate component(?)

export const UserTray = () => {
	const nav = useNavigate();
	const api = useApi();
	const menu = useMenu();

	const currentUser = useCurrentUser();
	const [voice, voiceActions] = useVoice();
	const { setUserView, userView } = useUserPopout();

	const openUserProfile = (e: MouseEvent & { currentTarget: HTMLElement }) => {
		if (userView()) return;

		const u = currentUser();
		if (u) {
			setTimeout(() => {
				const target = e.target as HTMLElement;
				const ref = target.closest(".user-tray") as HTMLElement;
				setUserView({
					user_id: u.id,
					ref,
					source: "user-tray",
				});
			});
		}
	};

	const voiceDebugPopup = createPopup({
		title: () => "webrtc debug",
		content: () => <VoiceDebug onClose={voiceDebugPopup.hide} />,
	});

	const openVoiceDebug = () => {
		if (voiceDebugPopup.visible()) {
			voiceDebugPopup.hide();
		} else {
			voiceDebugPopup.show();
		}
	};

	const voiceDuration = useVoiceDuration();

	const voiceChannel = () =>
		voice.joinedChannelId
			? api.channels.cache.get(voice.joinedChannelId)
			: null;
	const voiceRoom = api.rooms.use(() => voiceChannel()?.room_id ?? undefined);

	const stopScreenshareTooltip = createTooltip({
		tip: () => "Stop Screenshare",
	});
	const toggleCameraTooltip = createTooltip({
		tip: () => (voice.camera ? "Disable camera" : "Enable camera"),
	});
	const toggleScreenshareTooltip = createTooltip({
		tip: () => (voice.screensharing ? "Stop Screenshare" : "Start Screenshare"),
	});
	const disconnectTooltip = createTooltip({ tip: () => "Disconnect" });
	const toggleMicTooltip = createTooltip({
		tip: () => (voice.muted ? "Unmute" : "Mute"),
	});
	const toggleDeafenedTooltip = createTooltip({
		tip: () => (voice.deafened ? "Undeafen" : "Deafen"),
	});
	const settingsTooltip = createTooltip({ tip: () => "User Settings" });

	const ctx = useCtx();
	const state = from(ctx.client.state);

	// TODO: color .connection-state depending on "stopped" | "connecting" | "connected" | "ready" | undefined

	let trayRef!: HTMLDivElement;
	const loginOrRegister = () => {
		if (ctx.popout()) {
			ctx.setPopout(null);
		} else {
			ctx.setPopout({
				id: "authenticate",
				ref: trayRef,
				placement: "top-start",
			});
		}
	};

	return (
		<div class="user-tray" ref={trayRef}>
			<Show when={state() !== "ready"}>
				<div class="row connection-state">{state()}</div>
			</Show>
			<Show when={voiceChannel()}>
				{(chan) => (
					<>
						<Show when={voice.screensharing}>
							<div class="row screenshare-row">
								<div class="screenshare-info">
									{/* TODO: display more info */}
									sharing screen
								</div>
								<button
									type="button"
									class="button icon-button"
									ref={stopScreenshareTooltip.content}
									onClick={() => voiceActions.stopScreenshare()}
								>
									<Icon src={icCancel} />
								</button>
							</div>
						</Show>
						<div class="row voice-row">
							<div class="voice-info">
								<button
									type="button"
									class="voice-status"
									onClick={openVoiceDebug}
								>
									<Switch>
										<Match
											when={
												// TODO: separate these statuses?
												voice.connectionState === "connecting" ||
												voice.connectionState === "pending"
											}
										>
											<div class="status disconnected">disconnected</div>
										</Match>
										<Match when={voice.connectionState === "connected"}>
											<div class="status connected">connected</div>
										</Match>
										<Match when={voice.connectionState === "disconnected"}>
											<div class="status failed">disconnected (failed)</div>
										</Match>
									</Switch>
								</button>
								<div class="voice-location">
									in{" "}
									<A href={`/channel/${chan().id}`}>
										<Show when={voiceRoom()}>
											{(room) => (
												<>
													{room().name}
													{" / "}
												</>
											)}
										</Show>
										<Show
											when={chan().type === "Dm" && currentUser()}
											fallback={chan().name}
										>
											{(me) =>
												`@${chan().recipients?.find((i) => i.id !== me().id)?.name ?? "unknown user"}`
											}
										</Show>
									</A>{" "}
									for <Duration ms={voiceDuration.duration} />
								</div>
							</div>

							<menu class="voice-toolbar">
								<button
									type="button"
									class="button icon-button"
									ref={toggleCameraTooltip.content}
									onClick={() => voiceActions.toggleCamera()}
								>
									<ToggleIcon enabled={voice.camera} src={icCamera} />
								</button>
								<button
									type="button"
									class="button icon-button"
									ref={toggleScreenshareTooltip.content}
									onClick={() => voiceActions.toggleScreenshare()}
								>
									<ToggleIcon
										enabled={voice.screensharing}
										src={icScreenshare}
									/>
								</button>
								<button
									type="button"
									class="button icon-button"
									ref={disconnectTooltip.content}
									onClick={voiceActions.disconnect}
								>
									<Icon src={icExit} />
								</button>
							</menu>
						</div>
					</>
				)}
			</Show>
			<div class="row user-row">
				<Show
					when={currentUser()}
					fallback={
						<div
							class="current-user"
							onClick={loginOrRegister}
							onKeyDown={(e) => {
								if (e.key === "Enter" || e.key === " ") {
									e.preventDefault();
									loginOrRegister();
								}
							}}
						>
							<div class="avatar logged-out"></div>

							<div class="info">
								<div class="name">Anonymous</div>
								<div class="user-activity">Click here to login!</div>
							</div>
						</div>
					}
				>
					{(u) => (
						<div
							class="current-user"
							onClick={openUserProfile}
							onKeyDown={(e) => {
								if (e.key === "Enter" || e.key === " ") {
									e.preventDefault();
									openUserProfile(e as any);
								}
							}}
							role="button"
							tabindex={0}
						>
							<AvatarWithStatus user={u()} />
							<div class="info">
								<div class="name">
									{u().name}
									<Show when={!u().registered_at}>
										{" "}
										<b class="dim">(guest)</b>
									</Show>
								</div>
								<UserPresenceActivity user={u()} />
							</div>
						</div>
					)}
				</Show>
				<menu class="user-toolbar">
					<button
						type="button"
						class="button icon-button"
						ref={toggleMicTooltip.content}
						aria-keyshortcuts="Control+Shift+M"
						onClick={() => voiceActions.toggleMicrophone()}
						onContextMenu={(e) => {
							e.preventDefault();
							e.stopPropagation();
							menu.setMenu({
								type: "voice_input",
								x: e.clientX,
								y: e.clientY,
							});
						}}
					>
						<ToggleIcon enabled={!voice.muted} src={icMic} />
					</button>
					<button
						type="button"
						class="button icon-button"
						ref={toggleDeafenedTooltip.content}
						aria-keyshortcuts="Control+Shift+D"
						onClick={() => voiceActions.toggleDeafened()}
						onContextMenu={(e) => {
							e.preventDefault();
							e.stopPropagation();
							menu.setMenu({
								type: "voice_output",
								x: e.clientX,
								y: e.clientY,
							});
						}}
					>
						<ToggleIcon enabled={!voice.deafened} src={icHeadphones} />
					</button>
					<button
						type="button"
						class="button icon-button"
						ref={settingsTooltip.content}
						onClick={[nav, "/settings"]}
						onContextMenu={(e) => {
							e.preventDefault();
							e.stopPropagation();
							menu.setMenu({
								type: "settings",
								x: e.clientX,
								y: e.clientY,
							});
						}}
					>
						<Icon src={icSettings} />
					</button>
				</menu>
			</div>
			<voiceDebugPopup.View />
		</div>
	);
};

const UserPresenceActivity = (props: { user: UserT }) => {
	const getText = () => {
		for (const a of props.user.presence.activities) {
			if (a.type === "Custom") return a.text;
		}
	};

	return (
		<Show when={getText()}>
			{(t) => <div class="user-activity">{t()}</div>}
		</Show>
	);
};

const useVoiceDuration = () => {
	const api = useApi();
	const [duration, setDuration] = createSignal<number | null>(0);

	const interval = setInterval(() => {
		const joinedAt = api.voiceState?.joined_at;
		if (joinedAt) {
			setDuration(Date.now() - Date.parse(joinedAt));
		} else {
			setDuration(null);
		}
	}, 100);

	onCleanup(() => {
		clearInterval(interval);
	});

	return {
		get duration() {
			return duration();
		},
	};
};
