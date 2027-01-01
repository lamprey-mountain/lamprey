import { createEffect, createSignal } from "solid-js";
import { type ChannelsService, useApi, useChannels } from "@/api";
import type { ChannelT } from "@/types";
import { logger } from "@/utils/logger";

const log = logger.for("channel_nav/dnd");

export const UNCATEGORIZED_CHANNEL_ID = "__uncategorized__";

type DndStateNone = { type: "none" };

type DndStateChannel = {
	type: "channel";
	id: string;
	targetId?: string;
	place?: "before" | "after" | "inside-category";
};

type DndStateCategory = {
	type: "category";
	id: string;
	targetId?: string;
	place?: "before" | "after";
};

type DndStateThread = {
	type: "thread";
	id: string;
	parentId?: string;
};

type DndStateVoice = {
	type: "voice";
	userId: string;
	channelId: string;
	targetChannelId?: string;
};

type DndState =
	| DndStateNone
	| DndStateChannel
	| DndStateCategory
	| DndStateThread
	| DndStateVoice;

// for styling
export type DndPlacement =
	| "before"
	| "after"
	| "inside-thread"
	| "inside-category"
	| "inside-voice";

const isVoice = (chan: ChannelT): boolean => {
	return chan.type === "Voice" || chan.type === "Broadcast";
};

const isThread = (chan: ChannelT): boolean => {
	return (
		chan.type === "ThreadPublic" ||
		chan.type === "ThreadPrivate" ||
		chan.type === "ThreadForum2"
	);
};

/** return if a thread channel can be in another channel */
const canThreadBeIn = (child: ChannelT, parent: ChannelT): boolean => {
	if (child.type === "ThreadPublic" || child.type === "ThreadPrivate") {
		return ["Text", "Announcement", "Forum"].includes(parent.type);
	}

	if (child.type === "ThreadForum2") {
		return parent.type === "Forum2";
	}

	if (child.type === "Document") {
		return parent.type === "Wiki";
	}

	return false;
};

const calculateDndState = (
	channels: ChannelsService,
	cd: ChannelT,
	ct: ChannelT,
	after: boolean,
): Partial<DndStateChannel | DndStateCategory | DndStateThread> | null => {
	// move threads between channels
	if (canThreadBeIn(cd, ct)) {
		return { type: "thread", parentId: ct.id };
	}

	// use target's parent if target is a thread
	if (isThread(ct) && ct.parent_id) {
		const parent = channels.cache.get(ct.parent_id);
		if (parent) return calculateDndState(channels, cd, parent, after);
	}

	// reorder categories
	if (cd.type === "Category") {
		if (ct.type === "Category") {
			return {
				type: "category",
				targetId: ct.id,
				place: after ? "after" : "before",
			};
		} else if (ct.parent_id) {
			const parent = channels.cache.get(ct.parent_id);
			if (parent) return calculateDndState(channels, cd, parent, after);
		} else {
			const allCategories = [...channels.listByRoom(cd.room_id!)].filter(
				(c) => c.type === "Category",
			);
			allCategories.sort((a, b) => (a.position ?? 0) - (b.position ?? 0));

			const first = allCategories[0];
			if (first) {
				return { type: "category", targetId: first.id, place: "before" };
			}
		}
	}

	// dragging channel into a category
	if (ct.type === "Category") {
		return { type: "channel", targetId: ct.id, place: "inside-category" };
	}

	return {
		type: "channel",
		targetId: ct.id,
		place: after ? "after" : "before",
	};
};

export const useChannelDnd = () => {
	const api = useApi();
	const channels = useChannels();

	const [state, setState] = createSignal<DndState>({ type: "none" });
	const [keyboardActive, setKeyboardActive] = createSignal(false);
	const [pendingId, setPendingId] = createSignal<string | null>(null);

	let generation = 0;
	let requestQueue = Promise.resolve();

	const trackPending = (
		channelId: string,
		request: () => Promise<unknown>,
		rollback: () => void,
	) => {
		const gen = ++generation;
		setPendingId(channelId);
		const run = () =>
			request()
				.then((result) => {
					if (gen !== generation) return;
					if (
						result &&
						typeof result === "object" &&
						"error" in result &&
						result.error
					) {
						rollback();
						console.error("Failed to update channel order", result.error);
					}
				})
				.catch((e) => {
					if (gen !== generation) return;
					rollback();
					console.error("Failed to update channel order", e);
				})
				.finally(() => {
					if (gen === generation) setPendingId(null);
				});
		requestQueue = requestQueue.then(run, run);
	};

	const commitDrop = () => {
		const s = state();
		if (s.type === "none") return;
		setState({ type: "none" });
		setKeyboardActive(false);

		if (s.type === "voice") {
			if (!s.targetChannelId) return;
			const ct = channels.cache.get(s.targetChannelId);
			if (!ct || !isVoice(ct)) return;

			log.info("drop", "move voice");

			api.client.http.POST("/api/v1/voice/{channel_id}/member/{user_id}/move", {
				params: {
					path: {
						channel_id: s.channelId,
						user_id: s.userId,
					},
				},
				body: {
					target_id: s.targetChannelId,
				},
			});
			return;
		}

		const cd = channels.cache.get(s.id);
		if (!cd) return;

		let targetId: string | undefined;
		let place: string | undefined;

		if (s.type === "thread") {
			targetId = s.parentId;
			place = "inside-thread";
		} else if (s.type === "category") {
			targetId = s.targetId;
			place = s.place;
		} else if (s.type === "channel") {
			targetId = s.targetId;
			place = s.place;
		}

		if (!targetId || !place) return;

		const patchLocal = (patch: Partial<ChannelT>) => {
			const current = channels.cache.get(cd.id) ?? cd;
			const previous = {
				parent_id: current.parent_id ?? null,
				position: current.position,
			};
			channels.cache.set(cd.id, { ...current, ...patch });
			return () => {
				const latest = channels.cache.get(cd.id);
				if (latest) channels.cache.set(cd.id, { ...latest, ...previous });
			};
		};
		const updateWithRollback = (patch: Partial<ChannelT>) =>
			trackPending(
				cd.id,
				() => channels.update(cd.id, patch),
				patchLocal(patch),
			);

		if (targetId === UNCATEGORIZED_CHANNEL_ID) {
			log.info("drop", "move to uncategorized");
			updateWithRollback({ parent_id: null });
			return;
		}

		const ct = channels.cache.get(targetId);
		const roomId = ct?.room_id;
		if (!ct || !roomId) return;

		// reparenting
		if (place === "inside-thread" || place === "inside-category") {
			log.info("drop", "reparent thread");
			updateWithRollback({ parent_id: ct.id });
			return;
		}

		let body: { id: string; parent_id: string | null; position: number }[];
		if (cd.type === "Category") {
			// reordering categories
			const allCategories = [...channels.listByRoom(roomId)].filter(
				(c) => c.type === "Category",
			);
			allCategories.sort((a, b) => (a.position ?? 0) - (b.position ?? 0));

			const fromIndex = allCategories.findIndex((c) => c.id === cd.id);
			if (fromIndex !== -1) allCategories.splice(fromIndex, 1);

			let toIndex = allCategories.findIndex((c) => c.id === ct.id);
			if (place === "after") toIndex++;

			allCategories.splice(toIndex, 0, cd);

			body = allCategories.map((c, i) => ({
				id: c.id,
				parent_id: null,
				position: i,
			}));

			log.info("drop", "reorder categories", body);
		} else {
			// reordering channels
			const siblings = [...channels.listByRoom(roomId)].filter(
				(c) => c.parent_id === ct.parent_id,
			);
			siblings.sort((a, b) => (a.position ?? 0) - (b.position ?? 0));

			const fromIndex = siblings.findIndex((c) => c.id === cd.id);
			if (fromIndex !== -1) siblings.splice(fromIndex, 1);

			let toIndex = siblings.findIndex((c) => c.id === ct.id);
			if (place === "after") toIndex++;

			siblings.splice(toIndex, 0, cd);

			body = siblings.map((c, i) => ({
				id: c.id,
				parent_id: ct.parent_id ?? null,
				position: i,
			}));

			log.info("drop", "reorder channels", body);
		}

		const previous = body.map(({ id }) => {
			const channel = channels.cache.get(id);
			return channel
				? {
						id,
						parent_id: channel.parent_id ?? null,
						position: channel.position,
					}
				: null;
		});
		for (const update of body) {
			const channel = channels.cache.get(update.id);
			if (channel) {
				channels.cache.set(update.id, {
					...channel,
					parent_id: update.parent_id,
					position: update.position,
				});
			}
		}
		trackPending(
			cd.id,
			() =>
				api.client.http.PATCH("/api/v1/room/{room_id}/channel", {
					params: { path: { room_id: roomId } },
					body: { channels: body },
				}),
			() => {
				for (const prev of previous) {
					if (!prev) continue;
					const channel = channels.cache.get(prev.id);
					if (channel) {
						channels.cache.set(prev.id, {
							...channel,
							parent_id: prev.parent_id,
							position: prev.position,
						});
					}
				}
			},
		);
	};

	const handleDrop = (e: DragEvent) => {
		e.preventDefault();
		e.stopPropagation();
		commitDrop();
	};

	const startChannelDrag = (channelId: string, keyboard = false) => {
		const cd = channels.cache.get(channelId);
		if (!cd) return false;
		setKeyboardActive(keyboard);
		if (cd.type === "Category") {
			setState({ type: "category", id: channelId });
		} else if (isThread(cd)) {
			setState({ type: "thread", id: channelId });
		} else {
			setState({ type: "channel", id: channelId });
		}
		return true;
	};

	const handleStart = (e: DragEvent) => {
		const el = e.currentTarget as HTMLElement;
		const channelId = el.dataset.channelId;
		const userId = el.dataset.userId;

		if (el.classList.contains("voice-participant")) {
			if (!channelId || !userId) return;
			e.dataTransfer?.setData("text/plain", userId);
			setKeyboardActive(false);
			setState({ type: "voice", userId, channelId });
		} else if (channelId) {
			e.dataTransfer?.setData("text/plain", channelId);
			startChannelDrag(channelId);
		}
	};

	const keyboardStart = (channelId: string) => startChannelDrag(channelId, true);

	const keyboardOver = (targetId: string, direction: 1 | -1) => {
		const s = state();
		if (s.type === "none" || s.type === "voice") return false;

		if (targetId === UNCATEGORIZED_CHANNEL_ID) {
			if (s.type !== "channel") return false;
			setState({ ...s, targetId, place: "inside-category" });
			return true;
		}

		const ct = channels.cache.get(targetId);
		const cd = channels.cache.get(s.id);
		if (!ct || !cd) return false;

		if (s.type === "thread") {
			if (!canThreadBeIn(cd, ct)) return false;
			setState({ ...s, parentId: ct.id });
			return true;
		}

		const update = calculateDndState(channels, cd, ct, direction === 1);
		if (!update) return false;
		setState({ ...s, ...update } as any);
		return true;
	};

	const keyboardConfirm = () => {
		commitDrop();
	};

	const keyboardCancel = () => {
		setState({ type: "none" });
		setKeyboardActive(false);
	};

	const handleOver = (e: DragEvent) => {
		const s = state();
		if (s.type === "none") return;

		const el = e.currentTarget as HTMLElement;
		const channelId = el.dataset.channelId;
		if (!channelId) return;

		if (channelId === UNCATEGORIZED_CHANNEL_ID) {
			if (s.type === "channel") {
				setState({ ...s, targetId: channelId, place: "inside-category" });
			}
			return;
		}

		const ct = channels.cache.get(channelId);
		if (!ct) return;

		if (s.type === "voice") {
			if (isVoice(ct)) {
				setState({ ...s, targetChannelId: channelId });
			}
			return;
		}

		const cd = channels.cache.get(s.id);
		if (!cd) return;
		const rect = el.getBoundingClientRect();
		const update = calculateDndState(
			channels,
			cd,
			ct,
			e.clientY > rect.top + rect.height / 2,
		);
		if (update) {
			setState({ ...s, ...update } as any);
		}
	};

	const handleEnd = (_e: DragEvent) => {
		setState({ type: "none" });
		setKeyboardActive(false);
	};

	const handle = (e: DragEvent) => {
		e.stopPropagation();

		if (e.dataTransfer) {
			e.dataTransfer.effectAllowed = "move";
		}

		log.debug("handle", e.type, e);

		switch (e.type) {
			case "dragstart":
				handleStart(e);
				break;
			case "dragover":
				e.preventDefault();
				handleOver(e);
				break;
			case "dragend":
				e.preventDefault();
				handleEnd(e);
				break;
			case "drop":
				e.preventDefault();
				handleDrop(e);
				break;
		}
	};

	const placement = (id: string) => {
		if (keyboardActive()) return undefined;
		const s = state();
		if (s.type === "none") return undefined;
		if (s.type === "voice" && s.targetChannelId === id) return "inside-voice";
		if (s.type === "thread" && s.parentId === id) return "inside-thread";
		if (s.type === "category" && s.targetId === id) return s.place;
		if (s.type === "channel" && s.targetId === id) return s.place;
		return undefined;
	};

	createEffect(() => {
		log.info("dnd state", JSON.parse(JSON.stringify(state())));
	});

	const dropTarget = () => {
		const s = state();
		if (s.type === "thread" && s.parentId) {
			return { id: s.parentId, place: "inside-thread" as const };
		}
		if ((s.type === "channel" || s.type === "category") && s.targetId && s.place) {
			return { id: s.targetId, place: s.place };
		}
		return null;
	};

	const draggingId = () => {
		const s = state();
		return "id" in s ? s.id : null;
	};

	return {
		handle,
		placement,
		draggingId,
		dropTarget,
		keyboardActive,
		pendingId,
		keyboardStart,
		keyboardOver,
		keyboardConfirm,
		keyboardCancel,
	};
};
