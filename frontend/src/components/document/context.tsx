import {
	createGlobalEmitter,
	type GlobalEmitter,
} from "@solid-primitives/event-bus";
import type { EditorView } from "prosemirror-view";
import {
	type Accessor,
	createContext,
	createEffect,
	createSignal,
	type ParentProps,
	type Setter,
	useContext,
} from "solid-js";
import type { ChangeSelection, HeaderItem } from "./types";

export type DocumentController = {
	events: GlobalEmitter<DocumentEvents>;
	commands: GlobalEmitter<DocumentCommands>;
};

export type DocumentEvents = {
	// ...?
};

export type DocumentCommands = {
	/** history change group selected */
	selectChange: ChangeSelection;

	/** history change group hovered over */
	hoverChange: ChangeSelection;
};

// TODO: restore scroll position per document
// TODO: consider using a solidjs store for this state
export type DocumentState = {
	repoId: Accessor<string>;
	defaultBookmarkId: Accessor<string>;
	defaultDocumentId: Accessor<string>;
	bookmarkId: Accessor<string>;
	setBookmarkId: Setter<string>;
	selectedChange: Accessor<ChangeSelection | null>;
	setSelectedChange: Setter<ChangeSelection | null>;
	hoverChange: Accessor<ChangeSelection | null>;
	setHoverChange: Setter<ChangeSelection | null>;
	headings: Accessor<HeaderItem[]>;
	setHeadings: Setter<HeaderItem[]>;
	editor: Accessor<EditorView | null>;
	setEditor: Setter<EditorView | null>;

	controller: DocumentController;
	events: GlobalEmitter<DocumentEvents>;
	commands: GlobalEmitter<DocumentCommands>;
};

export const DocumentContext = createContext<DocumentState>();

export type DocumentProviderProps = ParentProps & {
	repoId: string;
	defaultBookmarkId: string;
	defaultDocumentId: string;
};

export const DocumentProvider = (props: DocumentProviderProps) => {
	const controller = createDocumentController();
	const [headings, setHeadings] = createSignal<HeaderItem[]>([]);
	const [bookmarkId, setBookmarkId] = createSignal(props.defaultBookmarkId);
	const [selectedChange, setSelectedChange] =
		createSignal<ChangeSelection | null>(null);
	const [hoverChange, setHoverChange] = createSignal<ChangeSelection | null>(
		null,
	);
	const [editor, setEditor] = createSignal<EditorView | null>(null);

	const state: DocumentState = {
		repoId: () => props.repoId,
		defaultBookmarkId: () => props.defaultBookmarkId,
		defaultDocumentId: () => props.defaultDocumentId,
		bookmarkId,
		setBookmarkId,
		selectedChange,
		setSelectedChange,
		hoverChange,
		setHoverChange,
		controller,
		commands: controller.commands,
		events: controller.events,
		headings,
		setHeadings,
		editor,
		setEditor,
	};

	// reset active bookmark and history selection when document changes
	let lastRepoId = props.repoId;
	let lastDefaultBookmarkId = props.defaultBookmarkId;
	createEffect(() => {
		const repoId = props.repoId;
		const defaultBookmarkId = props.defaultBookmarkId;
		if (repoId === lastRepoId && defaultBookmarkId === lastDefaultBookmarkId) {
			return;
		}
		lastRepoId = repoId;
		lastDefaultBookmarkId = defaultBookmarkId;
		setBookmarkId(defaultBookmarkId);
		setSelectedChange(null);
		setHoverChange(null);
	});

	// clear history diff selection whenever switching bookmarks
	createEffect(() => {
		bookmarkId();
		setSelectedChange(null);
		setHoverChange(null);
	});

	return (
		<DocumentContext.Provider value={state}>
			{props.children}
		</DocumentContext.Provider>
	);
};

export const useDocument = (): DocumentState => {
	const ctx = useContext(DocumentContext);
	if (!ctx) {
		throw new Error(
			"useDocument must be used within a DocumentContext.Provider",
		);
	}
	return ctx;
};

export const createDocumentController = (): DocumentController => {
	const events = createGlobalEmitter<DocumentEvents>();
	const commands = createGlobalEmitter<DocumentCommands>();

	return {
		events,
		commands,
	};
};
