// TODO: deduplicate this code with DocumentEditor

import type { MentionData } from "@lamprey/markdown";
import { DOMParser } from "prosemirror-model";
import { EditorState } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import { createEffect, createMemo, createResource, onCleanup } from "solid-js";
import { useApi } from "@/api";
import { parser as markdownParser } from "@/lib/markdown";
import {
	createDiffPlugin,
	diffPluginKey,
} from "../features/editor/diff-plugin";
import { createMarkdownHighlightPlugin } from "../features/editor/markdown-highlight-plugin";
import {
	createPlaceholderPlugin,
	placeholderPluginKey,
} from "../features/editor/mod";
import { createEditorNodeViews } from "../features/editor/node-views";
import { schema } from "../features/editor/schema";
import { useDocument } from "./context";
import { computeDiffMarks, serdocToDoc } from "./diff";
import type { ChangeSelection } from "./types";

const domParser = DOMParser.fromSchema(schema);

export type DocumentDiffViewProps = {
	repoId: string;
	/** Diff range of changes (old = parent of startChangeId, new = endChangeId) */
	change?: ChangeSelection;
	/** Single read-only frozen change snapshot (no diff highlights) */
	snapshotChangeId?: string;
	placeholder?: string;
};

export const DocumentDiffView = (props: DocumentDiffViewProps) => {
	const api = useApi();
	const doc = useDocument();

	const targetChangeId = () =>
		props.change?.endChangeId ?? props.snapshotChangeId;

	const [newSerdoc] = createResource(
		() => {
			const changeId = targetChangeId();
			return changeId ? ([props.repoId, changeId] as const) : null;
		},
		async ([repoId, changeId]) =>
			api.repos.getChangeProseContent(repoId, changeId),
	);

	const [oldSerdoc] = createResource(
		() => {
			const startChangeId = props.change?.startChangeId;
			return startChangeId ? ([props.repoId, startChangeId] as const) : null;
		},
		async ([repoId, startChangeId]) => {
			try {
				const detail = await api.repos.getChange(repoId, startChangeId);
				const parentId = detail.parents[0];
				if (!parentId) {
					return { components: [] };
				}
				return (
					(await api.repos.getChangeProseContent(repoId, parentId)) ?? {
						components: [],
					}
				);
			} catch {
				return { components: [] };
			}
		},
	);

	const [parser] = createResource(() => markdownParser);

	const resolveMentionName = (mention: MentionData) => {
		switch (mention.type) {
			case "User": {
				const user = api.users.cache.get(mention.id);
				return user?.relationship?.petname || user?.name;
			}
			case "Role":
				return api.roles.cache.get(mention.id)?.name;
			case "Channel":
				return api.channels.cache.get(mention.id)?.name;
			case "Everyone":
				return null;
		}
	};

	const revisionDocs = createMemo(() => {
		const markdown = parser();
		const ns = newSerdoc();
		if (!markdown || !ns) return null;

		const newDoc = serdocToDoc(ns, markdown, resolveMentionName);

		if (!props.change) {
			return {
				oldDoc: newDoc,
				newDoc,
				marks: [],
			};
		}

		const os = oldSerdoc();
		if (!os) return null;

		const oldDoc = serdocToDoc(os, markdown, resolveMentionName);
		return {
			oldDoc,
			newDoc,
			marks: computeDiffMarks(oldDoc, newDoc),
		};
	});

	const diffMarks = createMemo(() => revisionDocs()?.marks ?? []);

	const createState = () => {
		const initialDoc =
			revisionDocs()?.newDoc ?? domParser.parse(document.createElement("div"));

		return EditorState.create({
			doc: initialDoc,
			schema,
			plugins: [
				createPlaceholderPlugin(),
				createDiffPlugin(diffMarks),
				createMarkdownHighlightPlugin(),
			],
		});
	};

	const init = (el: HTMLDivElement) => {
		const state = createState();
		const view = new EditorView(el, {
			state,
			domParser,
			nodeViews: createEditorNodeViews()(),
			editable: () => false,
			dispatchTransaction(tr) {
				const newState = view.state.apply(tr);
				view.updateState(newState);

				const markdown = parser();
				if (markdown) {
					// PERF: reuse parsed
					const parsed = markdown.parse(newState.doc.textContent);
					doc.setHeadings(parsed.headers());
				}
			},
		});

		doc.setEditor(view);
		onCleanup(() => {
			view.destroy();
			doc.setEditor(null);
		});

		// reactively update placeholder
		createEffect(() => {
			const tr = view.state.tr.setMeta(placeholderPluginKey, props.placeholder);
			view.dispatch(tr);
		});

		// reactively update doc and diff marks together
		createEffect(() => {
			const docs = revisionDocs();
			if (!docs) return;

			const tr = view.state.tr
				.replaceWith(0, view.state.doc.content.size, docs.newDoc.content)
				.setMeta(diffPluginKey, { marks: docs.marks });
			view.dispatch(tr);
		});
	};

	return (
		<div
			class="editor disabled diff-view"
			ref={init}
			role="textbox"
			aria-label="document diff view"
			aria-placeholder={props.placeholder}
			aria-multiline="true"
		></div>
	);
};
