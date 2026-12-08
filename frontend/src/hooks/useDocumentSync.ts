import type {
	MessageEnvelope,
	MessageSync,
	Stream,
	WebtransportClient,
} from "sdk";
import { type Accessor, createEffect, createSignal, onCleanup } from "solid-js";
import * as Y from "yjs";
import { type Api, useApi } from "@/api";
import {
	base64UrlDecode,
	base64UrlEncode,
} from "@/components/features/editor/editor-utils";

export type DocumentPresenceEvent = Extract<
	MessageSync,
	{ type: "DocumentPresence" | "DocumentPresenceRemove" }
>;

export type DocumentSyncOptions = {
	documentId: () => string | undefined;
	ydoc: Y.Doc;
	onPresence?: (event: DocumentPresenceEvent) => void;
	onSubscribed?: () => void;
};

export type DocumentSyncHandle = {
	isSubscribed: Accessor<boolean>;
	stream: () => Stream | null;
	sendPresence: (cursorHead: string, cursorTail?: string | null) => void;
};

type WsDocEntry = {
	docs: Set<Y.Doc>;
	subscribed: boolean;
};

// Track active non-WebTransport subscriptions per Api store so unmounting one
// document never wipes out other open documents on the same connection.
const activeWsDocs = new WeakMap<Api, Map<string, WsDocEntry>>();

function getWsRegistry(api: Api): Map<string, WsDocEntry> {
	let reg = activeWsDocs.get(api);
	if (!reg) {
		reg = new Map();
		activeWsDocs.set(api, reg);
	}
	return reg;
}

function sendWsSubscriptions(api: Api, registry: Map<string, WsDocEntry>) {
	const documents = Array.from(registry.entries()).map(
		([document_id, entry]) => {
			const primary = entry.docs.values().next().value as Y.Doc | undefined;
			return {
				document_id,
				state_vector: primary
					? base64UrlEncode(Y.encodeStateVector(primary))
					: undefined,
			};
		},
	);

	api.client.send({
		type: "Subscribe",
		documents,
	});
}

function decodeUpdate(update: unknown): Uint8Array {
	if (update instanceof Uint8Array) return update;
	if (typeof update === "string") return base64UrlDecode(update);
	return new Uint8Array();
}

export function useDocumentSync(opts: DocumentSyncOptions): DocumentSyncHandle {
	const api = useApi();
	const [isSubscribed, setIsSubscribed] = createSignal(false);
	let stream: Stream | null = null;

	// Forward local Yjs edits to server (and peer Y.Docs in the same tab over WS)
	createEffect(() => {
		const documentId = opts.documentId();
		if (!documentId) return;

		const handler = (update: Uint8Array, origin: { key?: string } | null) => {
			if (origin && origin.key === "server") return;

			const data = {
				type: "DocumentEdit" as const,
				document_id: documentId,
				update: base64UrlEncode(update),
			};

			if (stream) {
				stream.send(data);
			} else {
				const entry = getWsRegistry(api).get(documentId);
				if (entry) {
					for (const peerDoc of entry.docs) {
						if (peerDoc !== opts.ydoc) {
							Y.applyUpdate(peerDoc, update, { key: "server" });
						}
					}
				}
				api.client.send(data);
			}
		};

		opts.ydoc.on("update", handler);
		onCleanup(() => opts.ydoc.off("update", handler));
	});

	// Manage subscription lifecycle
	createEffect(() => {
		const documentId = opts.documentId();
		setIsSubscribed(false);
		if (!documentId) return;

		const onSync = (sync: MessageSync, _raw: MessageEnvelope) => {
			if (sync.type === "DocumentEdit") {
				if (sync.document_id !== documentId) return;
				const bytes = decodeUpdate(sync.update);
				if (bytes.byteLength > 0) {
					Y.applyUpdate(opts.ydoc, bytes, { key: "server" });
				}
			} else if (
				sync.type === "DocumentPresence" ||
				sync.type === "DocumentPresenceRemove"
			) {
				if (sync.document_id !== documentId) return;
				opts.onPresence?.(sync);
			} else if (sync.type === "DocumentSubscribed") {
				if (sync.document_id !== documentId) return;
				const entry = getWsRegistry(api).get(documentId);
				if (entry) entry.subscribed = true;
				setIsSubscribed(true);
				opts.onSubscribed?.();
			}
		};

		const stateVector = base64UrlEncode(Y.encodeStateVector(opts.ydoc));

		if (api.client.isWebtransport) {
			const wt = api.client as WebtransportClient;
			const newStream = wt.subscribeDocument({
				document_id: documentId,
				state_vector: stateVector,
				onSync,
			});
			stream = newStream;
			onCleanup(() => {
				newStream.close();
				stream = null;
			});
		} else {
			const registry = getWsRegistry(api);
			let entry = registry.get(documentId);
			const alreadySubscribed = entry !== undefined;
			if (!entry) {
				entry = { docs: new Set(), subscribed: false };
				registry.set(documentId, entry);
			}

			// Copy existing in-tab state when joining an already-subscribed WS doc
			const existingDoc = entry.docs.values().next().value as Y.Doc | undefined;
			if (existingDoc && existingDoc !== opts.ydoc) {
				const snapshot = Y.encodeStateAsUpdate(existingDoc);
				if (snapshot.byteLength > 0) {
					Y.applyUpdate(opts.ydoc, snapshot, { key: "server" });
				}
			}
			entry.docs.add(opts.ydoc);

			const listener = (data: [MessageSync, MessageEnvelope]) =>
				onSync(data[0], data[1]);
			const unsubscribe = api.events.on("sync", listener);

			if (!alreadySubscribed) {
				sendWsSubscriptions(api, registry);
			} else if (entry.subscribed) {
				setIsSubscribed(true);
				opts.onSubscribed?.();
			}

			onCleanup(() => {
				unsubscribe();
				const current = registry.get(documentId);
				if (!current) return;
				current.docs.delete(opts.ydoc);
				if (current.docs.size === 0) {
					registry.delete(documentId);
					sendWsSubscriptions(api, registry);
				}
			});
		}
	});

	const sendPresence = (cursorHead: string, cursorTail?: string | null) => {
		const documentId = opts.documentId();
		if (!documentId || !isSubscribed()) return;

		const data = {
			type: "DocumentPresence" as const,
			document_id: documentId,
			cursor_head: cursorHead,
			cursor_tail: cursorTail ?? null,
		};

		if (stream) {
			stream.send(data);
		} else {
			api.client.send(data);
		}
	};

	return {
		isSubscribed,
		stream: () => stream,
		sendPresence,
	};
}
