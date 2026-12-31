import { DOMParser, Slice } from "prosemirror-model";
import {
	AllSelection,
	Plugin,
	PluginKey,
	TextSelection,
} from "prosemirror-state";
import { parserResource } from "@/lib/markdown";
import { initTurndownService } from "@/lib/markdown/turndown";
import { serializeToEditorHTML } from "./editor-html.ts";
import { schema } from "./schema.ts";

export const pastePluginKey = new PluginKey("paste");

const turndown = initTurndownService();

export function createPastePlugin() {
	return new Plugin({
		key: pastePluginKey,
		state: {
			init() {
				return { onUpload: null };
			},
			apply(tr, value) {
				const meta = tr.getMeta(pastePluginKey);
				if (meta) return { ...value, ...meta };
				return value;
			},
		},
		props: {
			handlePaste(view, event, slice) {
				const { onUpload } = pastePluginKey.getState(view.state) || {};
				const files = Array.from(event.clipboardData?.files ?? []);

				if (files.length) {
					for (const file of files) onUpload?.(file);
					return true;
				}

				const html = event.clipboardData?.getData("text/html");
				const plainText = event.clipboardData?.getData("text/plain");

				// ProseMirror already decoded the slice (including open edges and
				// context). It also knows to insert literal text inside a code block.
				const { selection } = view.state;
				if (
					selection.$from.parent.type.spec.code ||
					html?.includes("data-pm-slice=")
				) {
					return false;
				}

				// Code editors often put highlighted spans alongside the source on
				// the clipboard. Turndown would escape the backticks in those spans.
				const fenced = plainText && /^`{3,}[^\r\n]*\r?\n/.test(plainText);
				const str =
					html && !fenced
						? turndown.turndown(html)
						: (plainText ??
							slice.content.textBetween(0, slice.content.size, "\n"));

				const tr = view.state.tr;
				if (
					selection instanceof TextSelection &&
					!selection.empty &&
					selection.$from.sameParent(selection.$to) &&
					/^(https?:\/\/|mailto:)\S+$/i.test(str.trim())
				) {
					const url = str.trim();
					const { from, to } = tr.selection;
					tr.insertText(`](${url})`, to);
					tr.insertText("[", from);
					tr.setSelection(TextSelection.create(tr.doc, tr.mapping.map(to)));
					view.dispatch(
						tr
							.scrollIntoView()
							.setMeta("paste", true)
							.setMeta("uiEvent", "paste"),
					);
					return true;
				}

				const parser = parserResource();
				if (!parser || !str) return false;
				const parsed = parser.parse(str.replace(/\r\n?/g, "\n"));
				const div = document.createElement("div");
				try {
					div.innerHTML = serializeToEditorHTML(parsed.ast());
				} finally {
					parsed.free();
				}
				if (!div.hasChildNodes()) return false;

				// parseSlice opens *every* wrapper at either end, so the first
				// quote can disappear into the paragraph at the cursor. Only
				// ordinary paragraph edges should merge into surrounding text.
				const { content } = DOMParser.fromSchema(schema).parse(div, {
					preserveWhitespace: "full",
				});
				const merge = !(selection instanceof AllSelection);
				const parsedSlice = new Slice(
					content,
					merge && content.firstChild?.type === schema.nodes.paragraph ? 1 : 0,
					merge && content.lastChild?.type === schema.nodes.paragraph ? 1 : 0,
				);

				view.dispatch(
					tr
						.replaceSelection(parsedSlice)
						.scrollIntoView()
						.setMeta("paste", true)
						.setMeta("uiEvent", "paste"),
				);
				return true;
			},
		},
	});
}
