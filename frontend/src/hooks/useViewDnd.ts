import type { api } from "sdk";
import { createSignal } from "solid-js";
import type { DndPlacement } from "@/hooks/useChannelDnd";
import { VIEW_UNCATEGORIZED_KEY, viewCategoryIndex } from "@/lib/room-nav";
import type { RoomNavView } from "@/types/room-nav";

type ViewChannel = api["ViewChannel"];

type ViewDndTarget =
	| {
			kind: "channel";
			categoryId: string | null;
			channelId: string;
			place: "before" | "after";
	  }
	| { kind: "category"; categoryId: string }
	| { kind: "uncategorized" };

type ViewDndState = {
	channelId: string;
	target?: ViewDndTarget;
};

type ChannelArray = ViewChannel[] | undefined;

const channelsForCategory = (
	view: RoomNavView,
	categoryId: string | null,
): ChannelArray => {
	if (categoryId === null) return view.uncategorized_channels;

	const index = viewCategoryIndex(categoryId);
	if (index === null) return undefined;

	const category = view.categories?.[index];
	return category && "channels" in category ? category.channels : undefined;
};

const removeChannel = (view: RoomNavView, channelId: string) => {
	const fromUncategorized = view.uncategorized_channels?.findIndex(
		(channel) => channel.id === channelId,
	);
	if (fromUncategorized !== undefined && fromUncategorized !== -1) {
		return view.uncategorized_channels?.splice(fromUncategorized, 1)[0];
	}

	for (const category of view.categories ?? []) {
		if (!("channels" in category)) continue;
		const index = category.channels.findIndex(
			(channel) => channel.id === channelId,
		);
		if (index !== -1) return category.channels.splice(index, 1)[0];
	}

	return undefined;
};

export interface ViewDndProps {
	view: () => RoomNavView | null;
	updateView: (update: (view: RoomNavView) => RoomNavView) => void;
}

export const useViewDnd = (props: ViewDndProps) => {
	const [state, setState] = createSignal<ViewDndState | null>(null);
	const [keyboardActive, setKeyboardActive] = createSignal(false);

	const handleStart = (e: DragEvent) => {
		if (!props.view()) return;

		const el = e.currentTarget as HTMLElement;
		const channelId = el.dataset.channelId;
		if (!channelId) return;

		e.stopPropagation();
		e.dataTransfer?.setData("text/plain", channelId);
		if (e.dataTransfer) e.dataTransfer.effectAllowed = "move";
		setKeyboardActive(false);
		setState({ channelId });
	};

	const overChannel = (
		e: DragEvent,
		categoryId: string | null,
		channelId: string,
	) => {
		const current = state();
		if (!current || current.channelId === channelId) return;

		e.preventDefault();
		e.stopPropagation();

		const el = e.currentTarget as HTMLElement;
		const rect = el.getBoundingClientRect();
		const after = e.clientY > rect.top + rect.height / 2;

		setState({
			...current,
			target: {
				kind: "channel",
				categoryId,
				channelId,
				place: after ? "after" : "before",
			},
		});
	};

	const overCategory = (e: DragEvent, categoryId: string) => {
		const current = state();
		if (!current) return;

		e.preventDefault();
		e.stopPropagation();
		setState({ ...current, target: { kind: "category", categoryId } });
	};

	const overUncategorized = (e: DragEvent) => {
		const current = state();
		if (!current) return;

		e.preventDefault();
		e.stopPropagation();
		setState({ ...current, target: { kind: "uncategorized" } });
	};

	const commitDrop = () => {
		const current = state();
		const view = props.view();
		setState(null);
		setKeyboardActive(false);

		if (!current?.target || !view) return;

		const next = JSON.parse(JSON.stringify(view)) as RoomNavView;
		const moved = removeChannel(next, current.channelId);
		if (!moved) return;

		const target = current.target;

		if (target.kind === "category") {
			const channels = channelsForCategory(next, target.categoryId);
			if (!channels) return;
			channels.push(moved);
		} else if (target.kind === "uncategorized") {
			const channels = next.uncategorized_channels ?? [];
			channels.push(moved);
			next.uncategorized_channels = channels;
		} else {
			const channels = channelsForCategory(next, target.categoryId);
			if (!channels) return;

			let index = channels.findIndex(
				(channel) => channel.id === target.channelId,
			);
			if (index === -1) index = channels.length;
			else if (target.place === "after") index += 1;

			channels.splice(index, 0, moved);
		}

		props.updateView(() => next);
	};

	const handleDrop = (e: DragEvent) => {
		e.preventDefault();
		e.stopPropagation();
		commitDrop();
	};

	const keyboardStart = (channelId: string) => {
		const view = props.view();
		if (!view) return false;
		const exists =
			channelsForCategory(view, null)?.some((c) => c.id === channelId) ||
			(view.categories ?? []).some(
				(category) =>
					"channels" in category &&
					category.channels.some((c) => c.id === channelId),
			);
		if (!exists) return false;
		setKeyboardActive(true);
		setState({ channelId });
		return true;
	};

	const keyboardOver = (
		categoryId: string | null,
		channelId: string,
		direction: 1 | -1,
	) => {
		const current = state();
		if (!current || current.channelId === channelId) return false;
		const view = props.view();
		if (!view) return false;
		const inCategory = channelsForCategory(view, categoryId);
		if (!inCategory?.some((c) => c.id === channelId)) return false;
		setState({
			...current,
			target: {
				kind: "channel",
				categoryId,
				channelId,
				place: direction === 1 ? "after" : "before",
			},
		});
		return true;
	};

	const keyboardOverCategory = (categoryId: string) => {
		const current = state();
		if (!current) return false;
		setState({ ...current, target: { kind: "category", categoryId } });
		return true;
	};

	const keyboardClearTarget = () => {
		setState((current) =>
			current ? { ...current, target: undefined } : current,
		);
	};

	const keyboardConfirm = () => {
		commitDrop();
		setState(null);
	};

	const keyboardCancel = () => {
		setState(null);
		setKeyboardActive(false);
	};

	const handleEnd = () => {
		setState(null);
		setKeyboardActive(false);
	};

	const placement = (id: string): DndPlacement | undefined => {
		if (keyboardActive()) return undefined;
		const target = state()?.target;
		if (!target) return undefined;

		if (target.kind === "channel" && target.channelId === id) {
			return target.place;
		}
		if (target.kind === "category" && target.categoryId === id) {
			return "inside-category";
		}
		if (target.kind === "uncategorized" && id === VIEW_UNCATEGORIZED_KEY) {
			return "inside-category";
		}

		return undefined;
	};

	const dropTarget = () => {
		const target = state()?.target;
		if (!target) return null;
		if (target.kind === "channel") {
			return { kind: "channel" as const, id: target.channelId, place: target.place };
		}
		if (target.kind === "category") {
			return {
				kind: "category" as const,
				id: target.categoryId,
				place: "inside-category" as const,
			};
		}
		return {
			kind: "uncategorized" as const,
			id: VIEW_UNCATEGORIZED_KEY,
			place: "inside-category" as const,
		};
	};

	return {
		handleStart,
		overChannel,
		overCategory,
		overUncategorized,
		handleDrop,
		handleEnd,
		placement,
		draggingId: () => state()?.channelId ?? null,
		dropTarget,
		keyboardActive,
		keyboardStart,
		keyboardOver,
		keyboardOverCategory,
		keyboardClearTarget,
		keyboardConfirm,
		keyboardCancel,
	};
};
