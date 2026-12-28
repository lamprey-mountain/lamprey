import type { SerializedInline } from "@lamprey/markdown";
import { expect, test } from "@playwright/test";
import { serializeToEditorHTML } from "../src/components/features/editor/editor-html";

const text = (content: string): SerializedInline => ({ type: "Text", content });
const link = (href: string, ...children: SerializedInline[]): SerializedInline => ({
	type: "Link",
	href,
	children,
});
const paragraph = (...children: SerializedInline[]) =>
	serializeToEditorHTML({ blocks: [{ type: "Paragraph", children }] });

test("preserves adjacent citation labels after parsing pasted HTML", () => {
	expect(
		paragraph(
			text("[plain]"),
			link("https://a.org/1", text("["), text("1"), text("]")),
			link("https://a.org/2", text("[2]")),
		),
	).toBe(String.raw`<p>[plain][\[1\]](https://a.org/1)[\[2\]](https://a.org/2)</p>`);
});

test("escapes formatted label text but leaves code and URLs alone", () => {
	const href = "https://a.org/?q=[foo]";
	expect(
		paragraph(
			link(
				href,
				{ type: "Strong", children: [text("a\\[b]")] },
				{ type: "Code", children: [text("[c]")] },
			),
			link(href, text(href)),
		),
	).toBe(`<p>[**a\\\\\\[b\\]**\`[c]\`](${href})${href}</p>`);
});
