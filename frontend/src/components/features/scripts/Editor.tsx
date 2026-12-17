import {
	autocompletion,
	closeBrackets,
	closeBracketsKeymap,
} from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { javascript } from "@codemirror/lang-javascript";
import {
	bracketMatching,
	foldGutter,
	indentOnInput,
	syntaxHighlighting,
} from "@codemirror/language";
import { highlightSelectionMatches } from "@codemirror/search";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import {
	drawSelection,
	dropCursor,
	EditorView,
	highlightActiveLine,
	highlightSpecialChars,
	keymap,
	lineNumbers,
} from "@codemirror/view";
import { createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { yCollab } from "y-codemirror.next";
import * as Y from "yjs";
import { useApi } from "@/api";
import { useDocumentSync } from "@/hooks/useDocumentSync";
import {
	cursorPlugin,
	handleCodeMirrorPresence,
} from "./codemirror-editor-cursors";
import { highlight, theme } from "./theme";

export type CodeEditorProps = {
	documentId: string;
	readOnly?: boolean;
	fileName?: string;
	onChange?: (val: string) => void;
	onFlush?: () => void;
	onDeploy?: () => void;
};

export const CodeEditor = (props: CodeEditorProps) => {
	const api = useApi();

	const [loading, setLoading] = createSignal(true);

	let editorRef!: HTMLDivElement;
	let view: EditorView | undefined;
	const stateConfigCompartment = new Compartment();

	const ydoc = new Y.Doc();
	onCleanup(() => ydoc.destroy());

	const documentId = () => props.documentId;

	const sync = useDocumentSync({
		documentId,
		ydoc,
		onPresence: (event) => {
			const id = documentId();
			if (view && id) {
				handleCodeMirrorPresence(view, event, id, api);
			}
		},
		onSubscribed: () => setLoading(false),
	});

	const isReadOnly = () => loading() || !!props.readOnly;

	onMount(() => {
		const ytype = ydoc.getText("doc");
		const undoManager = new Y.UndoManager(ytype);

		const extensions = [
			drawSelection(),
			lineNumbers(),
			foldGutter(),
			highlightSpecialChars(),
			dropCursor(),
			EditorState.allowMultipleSelections.of(true),
			history(),
			indentOnInput(),
			bracketMatching(),
			closeBrackets(),
			autocompletion(),
			highlightActiveLine(),
			highlightSelectionMatches(),
			Prec.highest(
				keymap.of([
					{
						key: "Mod-s",
						preventDefault: true,
						run() {
							props.onFlush?.();
							return true;
						},
					},
					{
						key: "Mod-Enter",
						preventDefault: true,
						run() {
							if (!props.onDeploy) return false;
							props.onDeploy();
							return true;
						},
					},
				]),
			),
			keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...historyKeymap]),
			theme,
			javascript(),
			syntaxHighlighting(highlight),
			stateConfigCompartment.of([
				EditorView.editable.of(!isReadOnly()),
				EditorState.readOnly.of(isReadOnly()),
			]),
			EditorView.updateListener.of((update) => {
				if (update.docChanged && props.onChange) {
					props.onChange(update.state.doc.toString());
				}
			}),
			yCollab(ytype, null, { undoManager }),
			cursorPlugin(api, props.documentId, ytype, sync.stream),
		];

		view = new EditorView({
			parent: editorRef,
			extensions,
		});
		onCleanup(() => {
			view?.destroy();
			view = undefined;
		});
	});

	createEffect(() => {
		if (!view) return;
		const ro = isReadOnly();
		view.dispatch({
			effects: stateConfigCompartment.reconfigure([
				EditorView.editable.of(!ro),
				EditorState.readOnly.of(ro),
			]),
		});
	});

	return <div ref={editorRef!}></div>;
};

export type ReadOnlyCodeViewerProps = {
	content: string;
	fileName?: string;
};

export const ReadOnlyCodeViewer = (props: ReadOnlyCodeViewerProps) => {
	let editorRef!: HTMLDivElement;
	let view: EditorView | undefined;

	onMount(() => {
		view = new EditorView({
			parent: editorRef,
			doc: props.content,
			extensions: [
				drawSelection(),
				lineNumbers(),
				foldGutter(),
				highlightSpecialChars(),
				bracketMatching(),
				highlightActiveLine(),
				highlightSelectionMatches(),
				theme,
				javascript(),
				syntaxHighlighting(highlight),
				EditorView.editable.of(false),
				EditorState.readOnly.of(true),
			],
		});
		onCleanup(() => {
			view?.destroy();
			view = undefined;
		});
	});

	createEffect(() => {
		const next = props.content;
		if (!view) return;
		if (view.state.doc.toString() === next) return;
		view.dispatch({
			changes: { from: 0, to: view.state.doc.length, insert: next },
		});
	});

	return <div ref={editorRef!}></div>;
};
