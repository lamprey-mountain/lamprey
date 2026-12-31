import type {
	SerializedBlock,
	SerializedDocument,
	SerializedInline,
} from "@lamprey/markdown";

export function serializeToEditorHTML(ast: SerializedDocument): string {
	return serializeBlocks(ast.blocks);
}

function serializeBlocks(blocks: SerializedBlock[]): string {
	return blocks
		.map((block, index) => {
			// The parser leaves the newline after a closing fence as an
			// empty paragraph. The block boundary already supplies that newline.
			if (
				block.type === "Paragraph" &&
				!block.children.length &&
				blocks[index - 1]?.type === "Codeblock"
			) {
				return "";
			}
			return serializeBlockToEditorHTML(block);
		})
		.join("");
}

function serializeBlockToEditorHTML(block: SerializedBlock): string {
	switch (block.type) {
		case "Header":
			return `<p>${"#".repeat(block.level)} ${serializeInlines(block.children)}</p>`;
		case "Paragraph":
			return `<p>${serializeInlines(block.children)}</p>`;
		case "Blockquote":
			return `<blockquote>${serializeBlocks(block.children)}</blockquote>`;
		case "Codeblock": {
			// Like the typing rule, keep the fences editable inside <code>.
			let length = 3;
			for (const [run] of block.content.matchAll(/`{3,}/g)) {
				length = Math.max(length, run.length + 1);
			}
			const fence = "`".repeat(length);
			const language = block.language ?? "";
			const attr = escapeHTML(language).replace(/"/g, "&quot;");
			const text = `${fence}${language}\n${block.content}\n${fence}`;
			return `<pre><code data-language="${attr}">${escapeHTML(text)}</code></pre>`;
		}
		case "ListOrdered":
			return block.items
				.map(
					(item, i) =>
						`<p>${item.number ?? i + 1}. ${serializeInlines(item.children)}</p>`,
				)
				.join("");
		case "ListUnordered":
			return block.items
				.map((item) => `<p>- ${serializeInlines(item.children)}</p>`)
				.join("");
		case "ListTasks":
			return block.items
				.map(
					(item) =>
						`<p>- [${
							(item.mark as unknown as string) === "Complete" ? "x" : " "
						}] ${serializeInlines(item.children)}</p>`,
				)
				.join("");
		case "Table":
			// FIXME: table editing
			return "";
	}
}

function serializeInlines(children: SerializedInline[], inLabel = false): string {
	return children
		.map((child) => serializeInlineToEditorHTML(child, inLabel))
		.join("");
}

function serializeInlineToEditorHTML(
	inline: SerializedInline,
	inLabel: boolean,
): string {
	switch (inline.type) {
		case "Strong":
			return `**${serializeInlines(inline.children, inLabel)}**`;
		case "Emphasis":
			return `*${serializeInlines(inline.children, inLabel)}*`;
		case "Strikethrough":
			return `~~${serializeInlines(inline.children, inLabel)}~~`;
		case "Spoiler":
			return `||${serializeInlines(inline.children, inLabel)}||`;
		case "Code":
			return `\`${serializeInlines(inline.children)}\``;
		case "Link": {
			const href = escapeHTML(inline.href);
			const [first] = inline.children;
			if (
				!first ||
				(inline.children.length === 1 &&
					first.type === "Text" &&
					first.content === inline.href)
			) {
				return href;
			}
			return `[${serializeInlines(inline.children, true)}](${href})`;
		}
		case "Text": {
			// The parser consumed Turndown's escapes. Restore them only in label
			// text, not in code spans, destinations or generated HTML.
			const text = inLabel
				? inline.content.replace(/[\\[\]]/g, "\\$&")
				: inline.content;
			return escapeHTML(text);
		}
		case "Mention": {
			const m = inline.mention;
			if (m.type === "User") {
				return `<span data-user-id="${m.id}" class="mention">&lt;@${m.id}&gt;</span>`;
			}
			if (m.type === "Role") {
				return `<span data-role-id="${m.id}" class="mention">&lt;&amp;${m.id}&gt;</span>`;
			}
			if (m.type === "Channel") {
				return `<span data-channel-id="${m.id}" class="mention">&lt;#${m.id}&gt;</span>`;
			}
			if (m.type === "Everyone") {
				return `<span data-mention="everyone" class="mention mention-everyone">@everyone</span>`;
			}
			return "";
		}
		case "CustomEmoji":
			return `<span data-emoji-id="${inline.id}" data-emoji-name="${
				inline.name
			}" data-emoji-animated="${
				inline.animated ? "true" : "false"
			}" class="mention">:${inline.name}:</span>`;
		case "UnicodeEmoji":
			return `<span data-emoji-unicode="${inline.content}" class="emoji-unicode">${inline.content}</span>`;
		case "Timestamp":
			// NOTE: is this correct?
			return `&lt;t:${inline.timestamp}:${inline.style}&gt;`;
	}
}

// TODO: deduplicate this code, move to a utils file
function escapeHTML(str: string): string {
	return str.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}
