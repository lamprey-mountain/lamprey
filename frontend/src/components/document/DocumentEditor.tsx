import type { Parser as MarkdownParser } from "@lamprey/markdown";
import {
	chainCommands,
	deleteSelection,
	joinBackward,
	joinForward,
	selectNodeBackward,
	selectNodeForward,
} from "prosemirror-commands";
import { keymap } from "prosemirror-keymap";
import { DOMParser } from "prosemirror-model";
import { EditorState } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import { createEffect, createSignal, onCleanup } from "solid-js";
import {
	initProseMirrorDoc,
	redo,
	undo,
	ySyncPlugin,
	yUndoPlugin,
} from "y-prosemirror";
import * as Y from "yjs";
import { useApi } from "@/api";
import { useAutocomplete } from "@/contexts/autocomplete";
import { useFormattingToolbar } from "@/contexts/formatting-toolbar";
import { useDocumentSync } from "@/hooks/useDocumentSync";
import { parser as markdownParser } from "@/lib/markdown";
import { createAutocompletePlugin } from "../features/editor/autocomplete-plugin";
import {
	createPastePlugin,
	createSubmitPlugin,
	submitPluginKey,
} from "../features/editor/core-plugins";
import { createDiffPlugin } from "../features/editor/diff-plugin";
import {
	cursorPlugin,
	handleDocumentPresence,
} from "../features/editor/editor-cursors";
import {
	createListContinueCommand,
	createWrapCommand,
} from "../features/editor/editor-utils";
import { createEmojiPlugin } from "../features/editor/emoji-plugin";
import {
	createMarkdownInputRulesPlugin,
	joinBlockquoteBackward,
	joinBlockquoteForward,
} from "../features/editor/input-rules-plugin";
import { createMarkdownHighlightPlugin } from "../features/editor/markdown-highlight-plugin";
import {
	createPlaceholderPlugin,
	placeholderPluginKey,
} from "../features/editor/mod";
import { createEditorNodeViews } from "../features/editor/node-views";
import { schema } from "../features/editor/schema";
import { createToolbarPlugin } from "../features/editor/toolbar-plugin";
import { useDocument } from "./context";

const domParser = DOMParser.fromSchema(schema);

let md: MarkdownParser;
markdownParser.then((p) => (md = p));

export type DocumentEditorProps = {
	channelId: string;
	documentId: string;

	disabled?: boolean;
	placeholder?: string;
};

export const DocumentEditor = (props: DocumentEditorProps) => {
	const api = useApi();
	const doc = useDocument();

	// PERF: reuse ydocs instead of resubscribing from scratch every time
	const ydoc = new Y.Doc();
	onCleanup(() => ydoc.destroy());

	const sync = useDocumentSync({
		documentId: () => props.documentId,
		ydoc,
		onPresence: (event) => {
			const editorView = doc.editor();
			if (editorView) {
				handleDocumentPresence(editorView, event, props.documentId, api);
			}
		},
	});

	const type = ydoc.get("doc", Y.XmlFragment);
	const mapping = initProseMirrorDoc(type, schema).mapping;

	// TODO: use this?
	const [diffMarks, _setDiffMarks] = createSignal([]);

	const toolbar = useFormattingToolbar();
	const toolbarPlugin = createToolbarPlugin(toolbar);

	const autocomplete = useAutocomplete();
	const autocompletePlugin = createAutocompletePlugin(
		autocomplete,
		() => props.channelId,
		() => "FIXME",
	);

	const emojiPlugin = createEmojiPlugin();

	const createState = () => {
		const initialDoc = domParser.parse(document.createElement("div"));

		return EditorState.create({
			doc: initialDoc,
			schema,
			plugins: [
				ySyncPlugin(type, { mapping }),
				cursorPlugin(
					api,
					props.documentId,
					sync.isSubscribed,
					() => !(props.disabled ?? false),
					sync.stream,
				),
				yUndoPlugin(),
				createPlaceholderPlugin(),
				createDiffPlugin(diffMarks),
				createMarkdownHighlightPlugin(),
				createMarkdownInputRulesPlugin(),
				createPastePlugin(),
				createSubmitPlugin(),
				keymap({
					"Ctrl-z": undo,
					"Ctrl-Shift-z": redo,
					"Ctrl-y": redo,
					"Ctrl-b": createWrapCommand("**"),
					"Ctrl-i": createWrapCommand("*"),
					"Ctrl-`": createWrapCommand("`"),
					"Ctrl-m": (_state) => {
						return false;
					},
					Enter: (state, dispatch) => {
						return createListContinueCommand()(state, dispatch);
					},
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
				}),
				toolbarPlugin,
				autocompletePlugin,
				emojiPlugin,
			],
		});
	};

	const init = (el: HTMLDivElement) => {
		const state = createState();
		const view = new EditorView(el, {
			state,
			domParser,
			nodeViews: createEditorNodeViews()(),
			editable: () => !(props.disabled ?? false),
			dispatchTransaction(tr) {
				const newState = view.state.apply(tr);
				view.updateState(newState);

				if (md) {
					// PERF: reuse parsed
					const parsed = md.parse(newState.doc.textContent);
					doc.setHeadings(parsed.headers());
				}
			},
		});

		doc.setEditor(view);
		onCleanup(() => {
			view.destroy();
			doc.setEditor(null);
		});

		// disable submit on enter
		view.dispatch(
			view.state.tr.setMeta(submitPluginKey, {
				submitOnEnter: false,
			}),
		);

		// reactively update placeholder
		createEffect(() => {
			const tr = view.state.tr.setMeta(placeholderPluginKey, props.placeholder);
			view.dispatch(tr);
		});
	};

	return (
		<div
			class="editor"
			classList={{ disabled: props.disabled ?? false }}
			ref={init}
			role="textbox"
			aria-label="document editor"
			aria-placeholder={props.placeholder}
			aria-multiline="true"
		></div>
	);
};
