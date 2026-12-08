import { createIntersectionObserver } from "@solid-primitives/intersection-observer";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	Show,
	type VoidProps,
} from "solid-js";
import { useInvites, useRoomMembers, useRooms, useUsers } from "@/api";
import { DurationInput, type DurationPreset } from "@/atoms/DurationInput";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time.tsx";
import { createTooltip } from "@/atoms/Tooltip";
import { Avatar } from "@/components/shared/User";
import { useModals } from "@/contexts/modal";
import { tick } from "@/hooks/tick";
import { useRovingTabindex } from "@/hooks/useRovingTabindex";
import type { RoomT } from "@/types";
import { Copyable, getDate } from "@/utils/general";
import { icChevron } from "@/utils/icons";

const PAUSE_PRESETS: DurationPreset[] = [
	{ label: "2 hours", seconds: 2 * 3600 },
	{ label: "8 hours", seconds: 8 * 3600 },
	{ label: "24 hours", seconds: 24 * 3600 },
	{ label: "72 hours", seconds: 72 * 3600 },
	{ label: "indefinitely", seconds: "forever" },
];

const INDEFINITE_PAUSE_ISO = "9999-12-31T23:59:59.000Z";
const INDEFINITE_YEAR_THRESHOLD = 9000;

export function Invites(props: VoidProps<{ room: RoomT }>) {
	const invites2 = useInvites();
	const rooms2 = useRooms();
	const users2 = useUsers();
	const roomMembers2 = useRoomMembers();
	const [, modalCtl] = useModals();

	const invites = invites2.useRoomList(() => props.room.id);

	const roving = useRovingTabindex({
		ids: () => invites()?.state.ids ?? [],
	});

	const pausedUntil = createMemo(() =>
		props.room.invites_paused_until
			? getDate(props.room.invites_paused_until)
			: null,
	);

	const isPaused = createMemo(() => {
		tick();
		const until = pausedUntil();
		return !!until && until.valueOf() > Date.now();
	});

	const isIndefinite = createMemo(() => {
		const until = pausedUntil();
		return !!until && until.getUTCFullYear() >= INDEFINITE_YEAR_THRESHOLD;
	});

	const [pickingDuration, setPickingDuration] = createSignal(false);
	const [pauseLoading, setPauseLoading] = createSignal(false);
	const pauseChevronTooltip = createTooltip({
		tip: () => "update pause duration",
	});

	const openPicker = () => {
		if (!pauseLoading()) setPickingDuration(true);
	};

	const applyPause = async (duration: number | "forever" | null) => {
		if (duration === null) return;
		if (typeof duration === "number" && duration <= 0) return;
		setPickingDuration(false);
		setPauseLoading(true);
		try {
			const invites_paused_until =
				duration === "forever"
					? INDEFINITE_PAUSE_ISO
					: new Date(Date.now() + duration * 1000).toISOString();
			await rooms2.update(props.room.id, { invites_paused_until });
		} catch (e) {
			console.error("failed to pause invites", e);
			modalCtl.alert("failed to pause invites");
		} finally {
			setPauseLoading(false);
		}
	};

	const unpauseInvites = async () => {
		setPickingDuration(false);
		setPauseLoading(true);
		try {
			await rooms2.update(props.room.id, { invites_paused_until: null });
		} catch (e) {
			console.error("failed to unpause invites", e);
			modalCtl.alert("failed to unpause invites");
		} finally {
			setPauseLoading(false);
		}
	};

	const createInvite = () => {
		modalCtl.open({ type: "invite_create", room_id: props.room.id });
	};

	const deleteInvite = (code: string) => {
		modalCtl.confirm(
			"are you sure you want to delete this invite?",
			async (confirmed) => {
				if (!confirmed) return;
				try {
					await invites2.deleteInvite(code);
				} catch (e) {
					console.error("failed to delete invite", e);
					modalCtl.alert("failed to delete invite");
				}
			},
		);
	};

	const [bottom, setBottom] = createSignal<Element | undefined>();

	const fetchMore = () => {
		const list = invites();
		if (!list || !list.state.has_more || list.state.isLoading) return;
		invites2.fetchNextRoomPage(props.room.id);
	};

	// keep fetching while the sentinel is visible (e.g. when a page is too
	// short to push the sentinel out of the viewport)
	createEffect(() => {
		const list = invites();
		const el = bottom();
		if (!list || !el || !el.isConnected) return;
		if (!list.state.has_more || list.state.isLoading) return;
		if (el.getBoundingClientRect().top > window.innerHeight) return;
		fetchMore();
	});

	createIntersectionObserver(
		() => (bottom() ? [bottom()!] : []),
		(entries) => {
			if (entries.some((entry) => entry.isIntersecting)) fetchMore();
		},
	);

	return (
		<div class="room-settings-invites">
			<h2>invites</h2>
			<Show when={isPaused()}>
				<div class="invites-paused-banner dim">
					<span class="paused-label">paused</span>{" "}
					<Show
						when={isIndefinite()}
						fallback={
							<>
								for <Time date={pausedUntil()!} format="duration" />
							</>
						}
					>
						indefinitely
					</Show>
				</div>
			</Show>
			<div class="invites-actions">
				<button type="button" class="button big primary" onClick={createInvite}>
					create invite
				</button>
				<div class="invite-pause-control">
					<Show
						when={!pickingDuration()}
						fallback={
							<div class="invite-pause-picker">
								<DurationInput
									autoOpen
									showCustom={false}
									tabNavigatesOptions={false}
									presets={PAUSE_PRESETS}
									placeholder={
										isPaused()
											? "update pause duration..."
											: "pause invites for..."
									}
									onInput={applyPause}
									onBlur={() => setPickingDuration(false)}
									onCancel={() => setPickingDuration(false)}
								/>
							</div>
						}
					>
						<Show
							when={isPaused()}
							fallback={
								<button
									type="button"
									class="button big invite-pause-btn"
									disabled={pauseLoading()}
									onClick={openPicker}
									onFocus={openPicker}
								>
									<span>pause invites</span>
									<Icon src={icChevron} color={null} class="chevron" />
								</button>
							}
						>
							<div class="invite-pause-split">
								<button
									type="button"
									class="button big"
									disabled={pauseLoading()}
									onClick={unpauseInvites}
								>
									unpause invites
								</button>
								<button
									ref={pauseChevronTooltip.content}
									type="button"
									class="button big invite-pause-chevron"
									disabled={pauseLoading()}
									aria-label="update invite pause duration"
									onClick={openPicker}
									onFocus={openPicker}
								>
									<Icon src={icChevron} color={null} class="chevron" />
								</button>
							</div>
						</Show>
					</Show>
				</div>
			</div>
			<br />
			<div class="invites">
				<header>
					<div class="code">code</div>
					<div class="creator">creator</div>
					<div class="uses">uses</div>
					<div class="expires">expires</div>
				</header>
				<Show
					when={invites()}
					fallback={
						<div class="dim empty">
							{invites.error ? "failed to load invites" : "loading..."}
						</div>
					}
				>
					{(list) => (
						<Show
							when={list().state.ids.length > 0}
							fallback={<div class="dim empty">no invites yet</div>}
						>
							<ul {...roving.containerProps}>
								<For each={list().state.ids}>
									{(code) => {
										const i = invites2.cache.get(code);
										if (!i) return null;
										const user = users2.cache.get(i.creator_id);
										const rm = roomMembers2.cache.get(
											`${props.room.id}:${i.creator_id}`,
										);
										const creatorName = () => {
											return rm?.override_name || user?.name || "unknown";
										};
										const expired = () =>
											!!i.expires_at &&
											getDate(i.expires_at).valueOf() < Date.now();
										return (
											<li
												class="invites-invite"
												data-roving-id={i.code}
												tabIndex={roving.tabIndex(i.code)}
												onKeyDown={(e) => {
													if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey)
														return;
													if (e.key === "Delete" || e.key === "Backspace") {
														if (i.is_vanity) return;
														e.preventDefault();
														deleteInvite(i.code);
													}
												}}
											>
												<div class="code">
													<Copyable>{i.code}</Copyable>
													<Show when={i.description}>
														{(desc) => <div class="dim">{desc()}</div>}
													</Show>
												</div>
												<div class="creator">
													<Avatar user={i.creator} pad={0} />
													<div class="info">
														<div class="name">{creatorName()}</div>
														<Time date={getDate(i.created_at)} />
													</div>
												</div>
												<div class="uses">
													<span class="mono">{i.uses ?? 0}</span>
													<span class="dim">/</span>
													<span class="mono">{i.max_uses ?? "\u221e"}</span>
												</div>
												<div class="expires">
													<Show
														when={i.expires_at}
														fallback={<span class="dim">never</span>}
													>
														<Show
															when={!expired()}
															fallback={<span class="expired">expired</span>}
														>
															<Time date={getDate(i.expires_at!)} />
														</Show>
													</Show>
												</div>
												<div>
													<Show when={!i.is_vanity}>
														<button
															type="button"
															class="button"
															tabIndex={-1}
															onClick={() => deleteInvite(i.code)}
														>
															delete
														</button>
													</Show>
												</div>
											</li>
										);
									}}
								</For>
							</ul>
							<div ref={setBottom}></div>
						</Show>
					)}
				</Show>
			</div>
		</div>
	);
}
