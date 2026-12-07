import {
	autocompletion,
	CompletionContext,
	closeBrackets,
	// autocompletion, completionKeymap, closeBrackets,
	closeBracketsKeymap,
} from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { javascript } from "@codemirror/lang-javascript";
import {
	bracketMatching,
	foldGutter,
	HighlightStyle,
	indentOnInput,
	syntaxHighlighting,
	// indentOnInput,
	// bracketMatching, foldGutter, foldKeymap
} from "@codemirror/language";
import { highlightSelectionMatches } from "@codemirror/search";
import { Compartment, EditorState, Extension } from "@codemirror/state";
import {
	crosshairCursor,
	Decoration,
	DecorationSet,
	drawSelection,
	dropCursor,
	EditorView,
	highlightActiveLine,
	highlightActiveLineGutter,
	highlightSpecialChars,
	keymap,
	lineNumbers,
	MatchDecorator,
	placeholder,
	rectangularSelection,
	ViewPlugin,
	ViewUpdate,
	WidgetType,
} from "@codemirror/view";
import {
	createEffect,
	createResource,
	createSignal,
	onCleanup,
	onMount,
} from "solid-js";
import type { Redex } from "sdk";
import { yCollab } from "y-codemirror.next";
import * as Y from "yjs";
import { useApi } from "@/api";
import { useDocumentSync } from "@/hooks/useDocumentSync";
import { getGetUrl } from "@/media/util";
import {
	cursorPlugin,
	handleCodeMirrorPresence,
} from "./codemirror-editor-cursors";
import { highlight, theme } from "./theme";
// import {lintKeymap} from "@codemirror/lint"

export const CodeEditor = (props: {
	script: Redex;
	onChange?: (val: string) => void;
}) => {
	const api = useApi();

	const getUrl = getGetUrl();

	const [loading, setLoading] = createSignal(true);

	let editorRef!: HTMLDivElement;
	let view: EditorView | undefined;
	const stateConfigCompartment = new Compartment();

	const [mediaContent] = createResource(
		() => props.script,
		async (s) => {
			if (s.latest_version.location.type === "Hosted") {
				return fetch(getUrl(s.latest_version.location.media)).then((r) =>
					r.text(),
				);
			}
			return undefined;
		},
	);

	const ydoc = new Y.Doc();
	onCleanup(() => ydoc.destroy());

	const documentId = () =>
		props.script.latest_version.location.type === "Document"
			? props.script.id
			: undefined;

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

	createEffect(() => {
		if (props.script.latest_version.location.type !== "Document") {
			setLoading(mediaContent.loading);
		}
	});

	onMount(() => {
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
			// FIXME: rectangular selection
			// rectangularSelection(),
			// crosshairCursor(),
			highlightActiveLine(),
			highlightSelectionMatches(),
			keymap.of([
				...closeBracketsKeymap,
				...defaultKeymap,
				// ...searchKeymap,
				...historyKeymap,
				// ...foldKeymap,
				// ...completionKeymap,
				// ...lintKeymap
				{
					key: "Mod-s",
					// preventDefault: true,
					run(_view) {
						// const content = view.state.doc.toString();

						api.scripts
							.updateContentInnerAsync(
								props.script.channel_id,
								props.script.id,
								{
									format: "Javascript",
									location: { type: "Document" },
								},
							)
							.then((res) => {
								console.log("AAAA", res);
							});

						return true;
					},
				},
			]),
			theme,
			javascript(), // TODO(future): swap this depending on language
			syntaxHighlighting(highlight),
			stateConfigCompartment.of([
				EditorView.editable.of(!loading()),
				EditorState.readOnly.of(loading()),
			]),
			EditorView.updateListener.of((update) => {
				if (update.docChanged && props.onChange) {
					props.onChange(update.state.doc.toString());
				}
			}),
		];

		// TODO: manage documents/subscriptions in script context
		if (props.script.latest_version.location.type === "Document") {
			const ytype = ydoc.getText("doc");
			const undoManager = new Y.UndoManager(ytype);
			extensions.push(yCollab(ytype, null, { undoManager }));
			extensions.push(cursorPlugin(api, props.script.id, ytype, sync.stream));
		} else {
			// TODO(?): move mediaContent-specific logic here
		}

		view = new EditorView({
			parent: editorRef,
			extensions,
		});
		onCleanup(() => {
			view?.destroy();
			view = undefined;
		});
	});

	// sync source text for media sources
	createEffect(() => {
		if (!view) return;

		if (props.script.latest_version.location.type === "Document") return;

		// TODO: show indicator when media changes, button to reload mediaContent
		const nextDoc = mediaContent();
		const currentDoc = view.state.doc.toString();

		if (nextDoc !== undefined && currentDoc !== nextDoc) {
			view.dispatch({
				changes: { from: 0, to: currentDoc.length, insert: nextDoc },
			});
		}
	});

	// disable editor when loading
	createEffect(() => {
		if (!view) return;
		view.dispatch({
			effects: stateConfigCompartment.reconfigure([
				EditorView.editable.of(!loading()),
				EditorState.readOnly.of(loading()),
			]),
		});
	});

	return <div ref={editorRef!}></div>;
};
