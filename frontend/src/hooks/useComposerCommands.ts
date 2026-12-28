import type { Channel } from "sdk";
import { type Accessor, createEffect, on, onCleanup } from "solid-js";
import { unwrap } from "solid-js/store";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { createEditor, type Editor } from "@/components/features/editor/Editor";
import { useAutocomplete } from "@/contexts/autocomplete";
import { useFormattingToolbar } from "@/contexts/formatting-toolbar";
import { useSlashCommands } from "@/contexts/slash-commands";
import { useUserPopout } from "@/contexts/user-popout";
import { userCommand } from "@/lib/commands/builtin";
import { SlashCommands } from "@/lib/commands/registry";

export function useComposerCommands(
	channel: Accessor<Channel>,
	anchor: () => HTMLElement | undefined,
	parent?: SlashCommands,
) {
	const api = useApi();
	const { userView, setUserView } = useUserPopout();
	const autocomplete = useAutocomplete();
	const slashCommands = new SlashCommands(parent);
	const lookup = userCommand(api, (userId) => {
		const ref = anchor();
		if (!(ref instanceof HTMLElement) || !ref.isConnected) return;
		setUserView({
			user_id: userId,
			room_id: channel().room_id ?? undefined,
			channel_id: channel().id,
			ref,
			source: "message",
		});
	});
	slashCommands.register(lookup);

	const hideCommandAutocomplete = () => {
		const kind = autocomplete.state.kind;
		if (
			(kind?.type === "command" && kind.slashCommands === slashCommands) ||
			(kind?.type === "commandArg" && lookup.options.includes(unwrap(kind.option)))
		) {
			autocomplete.hide();
		}
	};

	createEffect(
		on(
			() => channel().id,
			() => {
				onCleanup(() => {
					const view = userView();
					if (view && view.ref === anchor()) setUserView(null);
					hideCommandAutocomplete();
				});
			},
		),
	);

	const isValidUser = (value: string) => {
		const mention = /^<@([^>]+)>$/.exec(value);
		if (mention) return !!api.users.cache.get(mention[1]);
		if (api.users.cache.get(value)) return true;
		for (const user of api.users.cache.values()) {
			if (user.name === value) return true;
		}
		const roomId = channel().room_id;
		if (!roomId) return false;
		for (const member of api.roomMembers.cache.values()) {
			if (member.room_id === roomId && member.override_name === value) {
				return true;
			}
		}
		return false;
	};

	return { autocomplete, slashCommands, isValidUser, hideCommandAutocomplete };
}

export function useThreadCreateEditor(
	channel: Accessor<Channel>,
	options?: {
		initialContent?: Accessor<string>;
		unknownCommands?: "literal" | "block";
	},
) {
	const ctx = useCtx();
	const api = useApi();
	const globalCommands = useSlashCommands();
	// No parent registry: only local lookups may run before a thread exists.
	const { autocomplete, slashCommands, isValidUser, hideCommandAutocomplete } =
		useComposerCommands(channel, () => editor.view?.dom);
	const editor: Editor = createEditor({
		channelId: () => channel().id,
		roomId: () => channel().room_id ?? "",
		toolbar: useFormattingToolbar(),
		autocomplete,
		slashCommands: () => slashCommands,
		isValidUser,
		initialContent: options?.initialContent,
	});

	// The registry separates names with a space. Also recognize pasted tabs
	// and line breaks without changing the original message payload.
	const matchCommand = (text: string) => {
		const input = text.trimStart().replace(/^(\/\S+)\s/, "$1 ");
		if (!input.startsWith("/")) return;
		if (slashCommands.match(input)) return { input, allowed: true };
		if (options?.unknownCommands !== "literal" || globalCommands.match(input)) {
			return { input, allowed: false };
		}
	};

	const handleCommand = (text: string) => {
		const match = matchCommand(text);
		if (!match) return false;
		hideCommandAutocomplete();
		if (match.allowed) {
			void slashCommands.run(
				ctx,
				api,
				api.channels,
				channel().id,
				match.input,
				api,
			);
		}
		return true;
	};

	return { editor, matchCommand, handleCommand };
}
