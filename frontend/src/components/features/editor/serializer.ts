import type { Fragment, Node } from "prosemirror-model";

/**
 * Serializes a ProseMirror document to markdown format,
 * converting mention nodes back to their <@uuid> syntax.
 */
export function serializeToMarkdown(doc: Node | Fragment): string {
	return serializeMarkdownFragment(doc).trim();
}

// A clipboard selection can deliberately start or end with whitespace.
export function serializeMarkdownFragment(content: Node | Fragment): string {
	const blocks: string[] = [];
	content.forEach((node) => {
		if (node.type.name === "blockquote") {
			const body = serializeMarkdownFragment(node.content);
			blocks.push(body.replace(/^/gm, "> "));
		} else {
			const prefix =
				node.type.name === "heading" ? `${"#".repeat(node.attrs.level)} ` : "";
			blocks.push(prefix + node.children.map(serializeInline).join(""));
		}
	});
	return blocks.join("\n");
}

function serializeInline(node: Node): string {
	if (node.isText) {
		return node.text || "";
	}

	switch (node.type.name) {
		case "mention": {
			const userId = node.attrs.user;
			return `<@${userId}>`;
		}
		case "mentionChannel": {
			const channelId = node.attrs.channel;
			return `<#${channelId}>`;
		}
		case "mentionRole": {
			const roleId = node.attrs.role;
			return `<&${roleId}>`;
		}
		case "mentionEveryone": {
			return "@everyone";
		}
		case "emojiCustom": {
			const emojiId = node.attrs.id;
			const name = node.attrs.name;
			const animated = node.attrs.animated;
			if (animated) {
				return `<a:${name}:${emojiId}>`;
			}
			return `<:${name}:${emojiId}>`;
		}
		case "emojiUnicode": {
			return node.attrs.char;
		}
		default: {
			// For any other node types, try to get text content
			return node.textContent;
		}
	}
}
