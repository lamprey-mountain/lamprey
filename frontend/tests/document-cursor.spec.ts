import { expect, test } from "@playwright/test";
import { pack, unpack } from "msgpackr";
import * as Y from "yjs";
import {
	base64UrlEncode,
	decodeCursor,
} from "../src/components/features/editor/editor-utils";

test("document cursors preserve head and anchor over JSON and MessagePack", () => {
	const doc = new Y.Doc();
	const text = doc.getText("doc");
	text.insert(0, "hello");
	const bytes = [1, 4].map((index) =>
		Y.encodeRelativePosition(Y.createRelativePositionFromTypeIndex(text, index)),
	);
	const indexOf = (position: ReturnType<typeof Y.relativePositionToJSON>) =>
		Y.createAbsolutePositionFromRelativePosition(
			Y.createRelativePositionFromJSON(position),
			doc,
		)?.index;

	const [head, tail] = unpack(pack(bytes));
	const cursor = decodeCursor(head, tail);
	expect(indexOf(cursor.head)).toBe(1);
	expect(indexOf(cursor.anchor)).toBe(4);
	const [h, t] = bytes.map(base64UrlEncode);
	expect(decodeCursor(h, t)).toEqual(cursor);
	expect(decodeCursor(head, null).anchor).toEqual(cursor.head);
	doc.destroy();
});
