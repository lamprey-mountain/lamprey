import { Parser } from "@lamprey/markdown";
import {
	chainCommands,
	deleteSelection,
	joinBackward,
	joinForward,
	selectAll,
	selectNodeBackward,
	selectNodeForward,
} from "prosemirror-commands";
import { history, redo, undo } from "prosemirror-history";
import { keymap } from "prosemirror-keymap";
import { DOMParser } from "prosemirror-model";
import { type Command, EditorState, Selection } from "prosemirror-state";
import type { AutocompleteContext } from "@/contexts/autocomplete.tsx";
import type { FormattingToolbarContextT } from "@/contexts/formatting-toolbar.tsx";
import type { SlashCommands } from "@/lib/commands/registry";
import { createAutocompletePlugin } from "./autocomplete-plugin.ts";
import { createPastePlugin, createSubmitPlugin } from "./core-plugins.ts";
import { serializeToEditorHTML } from "./editor-html.ts";
import {
	createListContinueCommand,
	createWrapCommand,
} from "./editor-utils.ts";
import { createEmojiPlugin } from "./emoji-plugin.ts";
import {
	createMarkdownInputRulesPlugin,
	joinBlockquoteBackward,
	joinBlockquoteForward,
} from "./input-rules-plugin.ts";
import { createMarkdownHighlightPlugin } from "./markdown-highlight-plugin.ts";
import {
	createEditor as createBaseEditor,
	createPlaceholderPlugin,
	type EditorViewProps,
} from "./mod.tsx";
import { createEditorNodeViews } from "./node-views.tsx";
import { schema } from "./schema.ts";
import { createSlashCommandPlugin } from "./slash-command-plugin.ts";
import { createToolbarPlugin } from "./toolbar-plugin.ts";

let isApplyingFormat = false;
export const setIsApplyingFormat = (value: boolean) => {
	isApplyingFormat = value;
};
export const getIsApplyingFormat = () => isApplyingFormat;

export { schema };

export type EditorProps = {
	initialContent?: () => string;
	initialState?: () => EditorState | undefined;
	keymap?: { [key: string]: Command };
	initialSelection?: "start" | "end";
	mentionRenderer?: (node: HTMLElement, userId: string) => void;
	mentionChannelRenderer?: (node: HTMLElement, channelId: string) => void;

	channelId: () => string;
	roomId?: () => string;
	toolbar?: FormattingToolbarContextT;
	autocomplete?: AutocompleteContext;
	slashCommands?: () => SlashCommands | undefined;
	isValidUser?: (value: string) => boolean;
};

export type Editor = {
	schema: typeof schema;
	setState: (state?: EditorState) => void;
	state: () => EditorState | undefined;
	focus: () => void;
	view: any;
	View: (props: EditorViewProps) => any;
	createState: () => EditorState;
};

export const createEditor = (opts: EditorProps): Editor => {
	const toolbarPlugin = createToolbarPlugin(opts.toolbar!);
	const autocompletePlugin = createAutocompletePlugin(
		opts.autocomplete!,
		opts.channelId,
		opts.roomId ?? (() => ""),
		opts.slashCommands,
	);
	const emojiPlugin = createEmojiPlugin();

	const createState = () => {
		let doc;

		// FIXME: handle wasm not loaded yet
		if (opts.initialContent) {
			const div = document.createElement("div");
			const parser = new Parser();
			const parsed = parser.parse(opts.initialContent());
			const html = serializeToEditorHTML(parsed.ast());
			div.innerHTML = html;
			doc = DOMParser.fromSchema(schema).parse(div);
		}

		let selection;
		if (doc && opts.initialSelection) {
			selection =
				opts.initialSelection === "end"
					? Selection.atEnd(doc)
					: Selection.atStart(doc);
		}

		return EditorState.create({
			doc,
			selection,
			schema,
			plugins: [
				history(),
				createPlaceholderPlugin(),
				autocompletePlugin,
				createMarkdownHighlightPlugin(),
				...(opts.slashCommands
					? [createSlashCommandPlugin(opts.slashCommands, opts.isValidUser)]
					: []),
				createMarkdownInputRulesPlugin(),
				createPastePlugin(),
				createSubmitPlugin(),
				keymap({
					// Include the wrappers, not just the text inside the first/last block.
					"Mod-a": selectAll,
					"Ctrl-z": undo,
					"Ctrl-Shift-z": redo,
					"Ctrl-y": redo,
					"Ctrl-b": createWrapCommand("**"),
					"Ctrl-i": createWrapCommand("*"),
					"Ctrl-`": createWrapCommand("`"),
					"Shift-Enter": createListContinueCommand(),
					Backspace: chainCommands(
						deleteSelection,
						joinBlockquoteBackward,
						joinBackward,
						selectNodeBackward,
					),
					Delete: chainCommands(
						deleteSelection,
						joinBlockquoteForward,
						joinForward,
						selectNodeForward,
					),
					...opts.keymap,
				}),
				toolbarPlugin,
				emojiPlugin,
			],
		});
	};

	const editor = createBaseEditor({
		schema,
		createState: () => createState(),
		initialState: opts.initialState,
		nodeViews: createEditorNodeViews(opts.roomId),
	});

	return {
		...editor,
		createState,
		get view() {
			return editor.view;
		},
		state: () => editor.view?.state,
		View: (props: Parameters<typeof editor.View>[0]) => {
			return <editor.View {...props} />;
		},
	};
};
