/// <reference no-default-lib="true"/>
/// <reference lib="webworker" />

declare const self: SharedWorkerGlobalScope;

import type { IDBPDatabase } from "idb";
import {
	base64UrlDecode,
	type Client,
	type ClientState,
	createClient,
	type MessageClient,
	type MessageEnvelope,
	type MessageReady,
	type MessageSync,
	type PreferencesGlobal,
	type Stream,
} from "sdk";
import * as Y from "yjs";
import { type ApiDB, openApiDb } from "./db";
import {
	applyReadyToDb,
	applySyncToDb,
	getSyncMeta,
	idbDelete,
	readAmbientFromDb,
} from "./idb-sync";
import {
	HEARTBEAT_TIMEOUT,
	type StreamSubscribeOptions,
	type SyncConnectionOptions,
	type WorkerRequest,
	type WorkerResponse,
} from "./protocol";

type PortData = {
	port: MessagePort;
	live: boolean;
	pending: WorkerResponse[];
	heartbeat?: ReturnType<typeof setTimeout>;
};

type DocumentStreamState = {
	documentId: string;
	ydoc: Y.Doc;
	hasUpdate: boolean;
	presences: Map<string, { event: MessageSync; raw: MessageEnvelope }>;
	subscribed?: { event: MessageSync; raw: MessageEnvelope };
};

type StreamSubscription = {
	stream: Stream;
	subscribers: Map<MessagePort, Set<number>>;
	documentState?: DocumentStreamState;
};

const NIL_UUID = "00000000-0000-0000-0000-000000000000";

function base64UrlEncode(bytes: Uint8Array): string {
	let binary = "";
	for (let i = 0; i < bytes.byteLength; i++) {
		binary += String.fromCharCode(bytes[i]);
	}
	return btoa(binary)
		.replace(/\+/g, "-")
		.replace(/\//g, "_")
		.replace(/=+$/, "");
}

function decodeDocumentBytes(update: unknown): Uint8Array {
	if (update instanceof Uint8Array) return update;
	if (typeof update === "string") return base64UrlDecode(update);
	return new Uint8Array();
}

function currentUserId(): string {
	return (
		(ready?.session.status !== "Unauthorized"
			? ready?.session.user_id
			: undefined) ?? NIL_UUID
	);
}

const ports = new Map<MessagePort, PortData>();
const portStreams = new Map<MessagePort, Map<number, string>>();
const subscriptions = new Map<string, StreamSubscription>();

let client: Client | null = null;
let connection: SyncConnectionOptions | null = null;
let ready: MessageReady | null = null;
let webtransport = false;

type SyncDb = IDBPDatabase<ApiDB>;

let dbPromise: Promise<SyncDb> | null = null;
let queue = Promise.resolve();

function getDb(): Promise<SyncDb> {
	dbPromise ??= openApiDb();
	return dbPromise;
}

function enqueue(task: () => Promise<void> | void) {
	queue = queue.then(task).catch((error) => {
		console.error("sync worker database task failed", error);
	});
}

function post(port: MessagePort, message: WorkerResponse) {
	try {
		port.postMessage(message);
	} catch {
		closePort(port);
	}
}

function send(port: MessagePort, message: WorkerResponse) {
	const data = ports.get(port);
	if (!data) return;
	if (data.live) post(port, message);
	else data.pending.push(message);
}

function broadcast(message: WorkerResponse) {
	for (const [port, data] of ports) {
		if (data.live) post(port, message);
		else data.pending.push(message);
	}
}

function setState(state: ClientState) {
	broadcast({ type: "state", state });
	const next = client?.isWebtransport ?? false;
	if (next !== webtransport) {
		webtransport = next;
		broadcast({ type: "capabilities", webtransport });
	}
}

function resetConnectionState() {
	for (const [port, local] of portStreams) {
		for (const streamId of local.keys()) {
			send(port, { type: "stream-close", streamId });
		}
	}
	for (const subscription of subscriptions.values()) {
		subscription.stream.close();
		subscription.documentState?.ydoc.destroy();
	}
	subscriptions.clear();
	portStreams.clear();

	ready = null;
	webtransport = false;
	broadcast({ type: "capabilities", webtransport: false });
	enqueue(async () => {
		const db = await getDb();
		await idbDelete(db, "sync_meta", "ready");
		await idbDelete(db, "sync_meta", "config");
	});
}

function readReady(event: MessageReady) {
	ready = event;
	enqueue(async () => {
		const db = await getDb();
		await applyReadyToDb(db, event);
		broadcast({ type: "ready", event });
	});
}

function readSync(event: MessageSync, raw: MessageEnvelope) {
	enqueue(async () => {
		const db = await getDb();
		const user_id =
			ready?.session.status !== "Unauthorized"
				? ready?.session.user_id
				: undefined;
		await applySyncToDb(db, event, user_id);
		broadcast({ type: "sync", event, raw });
	});
}

async function replay(port: MessagePort) {
	const data = ports.get(port);
	if (!data) return;
	data.live = false;
	data.pending.length = 0;

	const messages: WorkerResponse[] = [
		{ type: "state", state: client?.state.get() ?? "stopped" },
		{ type: "capabilities", webtransport },
	];
	if (ready) messages.push({ type: "ready", event: ready });

	try {
		const db = await getDb();
		const config = await getSyncMeta<PreferencesGlobal>(db, "config");
		const user_id =
			ready?.session.status !== "Unauthorized"
				? ready?.session.user_id
				: undefined;
		if (user_id && config) {
			const ambient = await readAmbientFromDb(db, user_id, config);
			if (ambient) {
				messages.push({
					type: "sync",
					event: ambient,
					raw: { op: "Sync", data: ambient, seq: 0 },
				});
			}
		}
	} catch (error) {
		console.error("failed to read ambient from database", error);
	}

	data.live = true;
	for (const message of messages) post(data.port, message);
	for (const message of data.pending) post(data.port, message);
	data.pending.length = 0;
}

function streamKey(options: StreamSubscribeOptions): string {
	switch (options.kind) {
		case "document":
			return `document:${options.document_id}`;
		case "channel":
			return `channel:${options.channel_id}`;
		case "room":
			return `room:${options.room_id}`;
		case "repo":
			return `repo:${options.repo_id}`;
		case "redex":
			return `redex:${options.redex_id}`;
	}
}

function removeSubscriber(port: MessagePort, streamId: number) {
	const local = portStreams.get(port);
	const key = local?.get(streamId);
	if (!local || !key) return;

	local.delete(streamId);
	if (local.size === 0) portStreams.delete(port);

	const subscription = subscriptions.get(key);
	if (!subscription) return;

	const ids = subscription.subscribers.get(port);
	if (!ids) return;
	ids.delete(streamId);
	if (ids.size === 0) subscription.subscribers.delete(port);

	if (subscription.subscribers.size === 0) {
		subscription.stream.close();
		subscription.documentState?.ydoc.destroy();
		subscriptions.delete(key);
	}
}

function applyDocumentEvent(
	state: DocumentStreamState,
	event: MessageSync,
	raw: MessageEnvelope,
) {
	if (event.type === "DocumentEdit") {
		const bytes = decodeDocumentBytes(event.update);
		if (bytes.byteLength > 0) {
			try {
				Y.applyUpdate(state.ydoc, bytes);
				state.hasUpdate = true;
			} catch (err) {
				console.error("failed to merge document update in worker", err);
			}
		}
	} else if (event.type === "DocumentPresence") {
		state.presences.set(event.user_id, { event, raw });
	} else if (event.type === "DocumentPresenceRemove") {
		state.presences.delete(event.user_id);
	} else if (event.type === "DocumentSubscribed") {
		state.subscribed = { event, raw };
	}
}

function fanout(
	key: string,
	message:
		| { type: "stream-sync"; event: MessageSync; raw: MessageEnvelope }
		| { type: "stream-error"; error: string }
		| { type: "stream-close" },
	exclude?: { port: MessagePort; streamId: number },
) {
	const subscription = subscriptions.get(key);
	if (!subscription) return;
	if (message.type === "stream-sync" && subscription.documentState) {
		applyDocumentEvent(subscription.documentState, message.event, message.raw);
	}
	for (const [port, ids] of subscription.subscribers) {
		for (const streamId of ids) {
			if (exclude && exclude.port === port && exclude.streamId === streamId) {
				continue;
			}
			send(port, { ...message, streamId } as WorkerResponse);
		}
	}
}

function openStream(
	port: MessagePort,
	streamId: number,
	options: StreamSubscribeOptions,
) {
	if (!client?.isWebtransport) {
		send(port, {
			type: "stream-error",
			streamId,
			error: "WebTransport is not available",
		});
		return;
	}

	const key = streamKey(options);
	let subscription = subscriptions.get(key);
	const existed = subscription !== undefined;

	if (!subscription) {
		const onSync = (event: MessageSync, raw: MessageEnvelope) => {
			fanout(key, { type: "stream-sync", event, raw });
		};
		const onError = (error: Error) => {
			fanout(key, { type: "stream-error", error: error.message });
		};

		let stream: Stream;
		switch (options.kind) {
			case "document":
				stream = client.subscribeDocument!({
					document_id: options.document_id,
					state_vector: options.state_vector,
					onSync,
					onError,
				});
				break;
			case "channel":
				stream = client.subscribeChannel!({
					channel_id: options.channel_id,
					onSync,
					onError,
				});
				break;
			case "room":
				stream = client.subscribeRoom!({
					room_id: options.room_id,
					onSync,
					onError,
				});
				break;
			case "repo":
				stream = client.subscribeRepo!({
					repo_id: options.repo_id,
					onSync,
					onError,
				});
				break;
			case "redex":
				stream = client.subscribeRedex!({
					redex_id: options.redex_id,
					onSync,
					onError,
				});
				break;
		}

		subscription = {
			stream,
			subscribers: new Map(),
			documentState:
				options.kind === "document"
					? {
							documentId: options.document_id,
							ydoc: new Y.Doc(),
							hasUpdate: false,
							presences: new Map(),
						}
					: undefined,
		};
		subscriptions.set(key, subscription);
	}

	let ids = subscription.subscribers.get(port);
	if (!ids) {
		ids = new Set();
		subscription.subscribers.set(port, ids);
	}
	ids.add(streamId);

	let local = portStreams.get(port);
	if (!local) {
		local = new Map();
		portStreams.set(port, local);
	}
	local.set(streamId, key);

	if (existed && subscription.documentState) {
		const docState = subscription.documentState;
		if (docState.hasUpdate) {
			let diff: Uint8Array;
			if (options.kind === "document" && options.state_vector) {
				try {
					diff = Y.encodeStateAsUpdate(
						docState.ydoc,
						base64UrlDecode(options.state_vector),
					);
				} catch {
					diff = Y.encodeStateAsUpdate(docState.ydoc);
				}
			} else {
				diff = Y.encodeStateAsUpdate(docState.ydoc);
			}
			const event: MessageSync = {
				type: "DocumentEdit",
				document_id: docState.documentId,
				user_id: currentUserId(),
				update: base64UrlEncode(diff),
			};
			send(port, {
				type: "stream-sync",
				streamId,
				event,
				raw: { op: "Sync", data: event, seq: 0 },
			});
		}
		for (const presence of docState.presences.values()) {
			send(port, {
				type: "stream-sync",
				streamId,
				event: presence.event,
				raw: presence.raw,
			});
		}
		if (docState.subscribed) {
			send(port, {
				type: "stream-sync",
				streamId,
				event: docState.subscribed.event,
				raw: docState.subscribed.raw,
			});
		}
	}
}

function closePort(port: MessagePort) {
	const data = ports.get(port);
	if (!data) return;
	if (data.heartbeat) clearTimeout(data.heartbeat);
	ports.delete(port);

	const local = portStreams.get(port);
	if (local) {
		for (const streamId of local.keys()) removeSubscriber(port, streamId);
		portStreams.delete(port);
	}
	port.close();
}

function resetHeartbeat(port: MessagePort) {
	const data = ports.get(port);
	if (!data) return;
	if (data.heartbeat) clearTimeout(data.heartbeat);
	data.heartbeat = setTimeout(() => closePort(port), HEARTBEAT_TIMEOUT);
}

function ensureClient(options: SyncConnectionOptions) {
	if (client && connection) {
		const current = JSON.stringify(connection);
		const next = JSON.stringify(options);
		if (current === next) return;
	}

	if (client) {
		client.stopAggressive();
		client = null;
		connection = null;
		resetConnectionState();
	}

	connection = options;
	const next = createClient({
		apiUrl: options.apiUrl,
		token: options.token,
		format: options.format,
		compress: options.compress,
		preferWebtransport: options.preferWebtransport,
		onReady: readReady,
		onSync: readSync,
		onError(error) {
			broadcast({ type: "error", error: error.message });
		},
	});

	client = next;
	next.state.subscribe((state) => setState(state));
	next.start(options.token);
	webtransport = next.isWebtransport;
	broadcast({ type: "capabilities", webtransport });
}

self.addEventListener("connect", (event) => {
	const port = event.ports[0] as MessagePort;
	ports.set(port, { port, live: false, pending: [] });
	resetHeartbeat(port);

	port.addEventListener("message", (event: MessageEvent<WorkerRequest>) => {
		const message = event.data;
		resetHeartbeat(port);

		switch (message.type) {
			case "connect":
				ensureClient(message.options);
				enqueue(() => replay(port));
				break;
			case "send": {
				client?.send(message.message);
				// Fan out local document edits to other tabs sharing this connection
				if (message.message.type === "DocumentEdit") {
					const event: MessageSync = {
						type: "DocumentEdit",
						document_id: message.message.document_id,
						user_id: currentUserId(),
						update: message.message.update,
					};
					const raw: MessageEnvelope = { op: "Sync", data: event, seq: 0 };
					for (const otherPort of ports.keys()) {
						if (otherPort !== port) {
							send(otherPort, { type: "sync", event, raw });
						}
					}
				}
				break;
			}
			case "stream-open":
				openStream(port, message.streamId, message.options);
				break;
			case "stream-send": {
				const key = portStreams.get(port)?.get(message.streamId);
				if (!key) break;
				const subscription = subscriptions.get(key);
				if (!subscription) break;
				subscription.stream.send(message.message);
				// Keep worker state current and sync other tabs subscribed to this document
				if (
					message.message.type === "DocumentEdit" &&
					subscription.documentState
				) {
					const event: MessageSync = {
						type: "DocumentEdit",
						document_id: message.message.document_id,
						user_id: currentUserId(),
						update: message.message.update,
					};
					const raw: MessageEnvelope = { op: "Sync", data: event, seq: 0 };
					fanout(
						key,
						{ type: "stream-sync", event, raw },
						{ port, streamId: message.streamId },
					);
				}
				break;
			}
			case "stream-close":
				removeSubscriber(port, message.streamId);
				break;
			case "stop":
				closePort(port);
				break;
			case "stop-aggressive":
				client?.stopAggressive();
				client = null;
				connection = null;
				resetConnectionState();
				for (const other of ports.keys()) {
					send(other, { type: "state", state: "stopped" });
				}
				break;
			case "heartbeat":
				break;
		}
	});

	port.start();
});

// keep the worker alive while tabs are connected
setInterval(() => {
	if (ports.size === 0 && client) {
		client.stop();
		client = null;
		connection = null;
		resetConnectionState();
	}
}, 30_000);
