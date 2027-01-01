import { onCleanup } from "solid-js";
import { useCtx } from "@/app/context";
import { useVoice } from "@/components/features/voice/context.tsx";
import { useMenu, useUserPopout } from "@/contexts/mod.tsx";
import { useModals } from "@/contexts/modal";
import { useNavigate, useRouter } from "@/contexts/router";
import { useContextMenu } from "./useContextMenu.ts";

export function useGlobalEventHandlers() {
	const ctx = useCtx();
	const [modals, modalCtl] = useModals();
	const [voice, voiceActions] = useVoice();
	const router = useRouter();
	const nav = useNavigate();
	const { menu, setMenu } = useMenu();
	const { userView, setUserView } = useUserPopout();
	const { handleContextMenu } = useContextMenu(setMenu);

	const handleClick = (e: MouseEvent) => {
		// 1. close context menu if open
		if (menu()) {
			setMenu(null);
			return;
		}

		// TODO: implement as written
		// 2. close existing overlay (user view, reaction picker, etc...)
		// NOTE: or overlay*s*? how would multiple work?
		setUserView(null);
		ctx.setThreadsView(null);
		if (!(e.target instanceof Element && e.target.closest(".forum2-activity")))
			ctx.setActivityLogView(null);
		ctx.setDocumentCommentsView(null);

		// TODO: implement as written
		// 3. close modal if background clicked
		// if (modals.length) {
		// 	modalCtl.close();
		// }

		// TODO: implement as written
		// 4. open user view
		// const target = (e.target as Element);
		// target.closest(".user-view");
		// data-user-id

		if (!e.isTrusted) return;
	};

	const dismissReplyJump = (e: KeyboardEvent) => {
		if (
			e.defaultPrevented ||
			ctx.popout()?.id ||
			ctx.threadsView() ||
			ctx.documentCommentsView() ||
			ctx.documentTocView()
		) {
			return;
		}
		let target = e.target;
		if (target === document.body) {
			// The jump can virtualize away the message that had focus.
			const banners = Array.from(
				document.querySelectorAll(".message-input > .reply-jump"),
			).filter((el) => el.getClientRects().length);
			if (banners.length !== 1) return;
			target = banners[0];
		}
		if (!(target instanceof Element)) return;
		const id = target.closest<HTMLElement>(".chat[data-channel-id]")?.dataset
			.channelId;
		if (!id) return;
		const channel = ctx.channel_contexts.get(id);
		if (!channel?.[0].reply_jump_source) return;
		e.preventDefault();
		channel[1]("reply_jump_source", undefined);
	};

	const handleKeypress = (e: KeyboardEvent) => {
		if (
			e.altKey &&
			!e.ctrlKey &&
			!e.metaKey &&
			!e.shiftKey &&
			(e.key.toLowerCase() === "v" || e.code === "KeyV") &&
			!e.defaultPrevented &&
			!e.isComposing
		) {
			const channelId = voice.joinedChannelId;
			if (!channelId) return;
			e.preventDefault();
			nav(`/channel/${channelId}`);
		} else if (
			e.altKey &&
			e.shiftKey &&
			!e.ctrlKey &&
			!e.metaKey &&
			(e.key.toLowerCase() === "v" || e.code === "KeyV") &&
			!e.defaultPrevented &&
			!e.isComposing
		) {
			if (!voice.joinedChannelId) return;
			e.preventDefault();
			if (!e.repeat) voiceActions.disconnect();
		} else if (
			e.altKey &&
			!e.ctrlKey &&
			!e.metaKey &&
			!e.shiftKey &&
			(e.key.toLowerCase() === "c" || e.code === "KeyC") &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				'button[aria-keyshortcuts~="Alt+C"]:enabled',
			);
			const toggle = Array.from(buttons).find((b) => b.getClientRects().length);
			if (!toggle) return;
			e.preventDefault();
			if (!e.repeat) toggle.click();
		} else if (e.key === "Escape") {
			if (menu()) {
				setMenu(null);
			} else if (modals.length) {
				modalCtl.close();
			} else if (userView()) {
				// return focus to whatever opened the user popout
				const ref = userView()?.ref;
				if (ref && document.contains(ref)) ref.focus();
				setUserView(null);
			} else if (ctx.activityLogView()) {
				ctx.activityLogView()?.ref.focus();
				ctx.setActivityLogView(null);
			} else {
				dismissReplyJump(e);
			}
		} else if (e.key === "k" && e.ctrlKey) {
			e.preventDefault();
			if (modals.length) {
				modalCtl.close();
			} else {
				modalCtl.open({ type: "palette" });
			}
		} else if (e.key === "/" && e.ctrlKey) {
			e.preventDefault();
			if (router.location === "/settings/keybinds") {
				nav(router.main);
			} else {
				nav("/settings/keybinds");
			}
		} else if (
			e.ctrlKey &&
			!e.altKey &&
			!e.metaKey &&
			!e.shiftKey &&
			e.key.toLowerCase() === "p" &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				'button[aria-keyshortcuts~="Control+P"]:enabled',
			);
			const toggle = Array.from(buttons).find((b) => b.getClientRects().length);
			if (!toggle) return;
			e.preventDefault();
			if (!e.repeat) toggle.click();
		} else if (
			e.ctrlKey &&
			!e.altKey &&
			!e.metaKey &&
			!e.shiftKey &&
			e.key === "'" &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				`button[aria-keyshortcuts~="Control+'"]:enabled`,
			);
			const button = Array.from(buttons).find(
				(b) => b.getClientRects().length,
			);
			if (!button) return;
			e.preventDefault();
			if (!e.repeat) button.click();
		} else if (
			e.ctrlKey &&
			e.shiftKey &&
			!e.altKey &&
			!e.metaKey &&
			e.key.toLowerCase() === "m" &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				'button[aria-keyshortcuts~="Control+Shift+M"]:enabled',
			);
			const toggle = Array.from(buttons).find((b) => b.getClientRects().length);
			if (!toggle) return;
			e.preventDefault();
			if (!e.repeat) toggle.click();
		} else if (
			e.ctrlKey &&
			e.shiftKey &&
			!e.altKey &&
			!e.metaKey &&
			e.key.toLowerCase() === "d" &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				'button[aria-keyshortcuts~="Control+Shift+D"]:enabled',
			);
			const toggle = Array.from(buttons).find((b) => b.getClientRects().length);
			if (!toggle) return;
			e.preventDefault();
			if (!e.repeat) toggle.click();
		} else if (
			e.ctrlKey &&
			!e.altKey &&
			!e.metaKey &&
			!e.shiftKey &&
			e.key.toLowerCase() === "u" &&
			!e.defaultPrevented &&
			!e.isComposing &&
			!modals.length
		) {
			// Every header toggles the same preference, even in split view.
			const buttons = document.querySelectorAll<HTMLButtonElement>(
				'button[aria-keyshortcuts~="Control+U"]:enabled',
			);
			const toggle = Array.from(buttons).find((b) => b.getClientRects().length);
			if (!toggle) return;
			e.preventDefault();
			if (!e.repeat) toggle.click();
		} else if (e.key === "f" && e.ctrlKey) {
			e.preventDefault();
			const searchInput = document.querySelector(
				".search-input .ProseMirror",
			) as HTMLElement | null;
			searchInput?.focus();
		}
	};

	window.addEventListener("keydown", handleKeypress);
	window.addEventListener("click", handleClick);
	window.addEventListener("contextmenu", handleContextMenu);

	onCleanup(() => {
		window.removeEventListener("keydown", handleKeypress);
		window.removeEventListener("click", handleClick);
		window.removeEventListener("contextmenu", handleContextMenu);
	});

	return { handleContextMenu, handleClick, handleKeypress };
}
