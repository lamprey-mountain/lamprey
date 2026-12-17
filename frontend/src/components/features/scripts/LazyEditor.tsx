import { createResource, Show } from "solid-js";
import type { CodeEditorProps, ReadOnlyCodeViewerProps } from "./Editor";

// wrapper to lazy load the actual code editor
export const LazyCodeEditor = (props: CodeEditorProps) => {
	const [real] = createResource(async () => {
		const { CodeEditor } = await import("./Editor");
		return CodeEditor;
	});

	return <Show when={real()}>{(component) => component()(props)}</Show>;
};

export const LazyReadOnlyCodeViewer = (props: ReadOnlyCodeViewerProps) => {
	const [real] = createResource(async () => {
		const { ReadOnlyCodeViewer } = await import("./Editor");
		return ReadOnlyCodeViewer;
	});

	return <Show when={real()}>{(component) => component()(props)}</Show>;
};
