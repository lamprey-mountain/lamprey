import {
	type DBSchema,
	deleteDB,
	type IDBPDatabase,
	type IDBPTransaction,
	openDB,
	type StoreNames,
} from "idb";
import type {
	AuditLogEntry,
	EmojiCustom,
	Eval,
	EvalLogEntry,
	Invite,
	Notification,
	PushInfo,
	Redex,
	RoomBan,
	Tag,
	ThreadMember,
	Webhook,
} from "sdk";
import type { RevisionContent } from "@/api/services/DocumentsService.ts";
import type {
	ChannelT,
	MediaT,
	MemberT,
	MessageT,
	RoleT,
	RoomT,
	SessionT,
	UserT,
} from "@/types";

export interface ApiDB extends DBSchema {
	user: {
		value: UserT;
		key: string;
	};
	room: {
		value: RoomT;
		key: string;
	};
	channel: {
		value: ChannelT;
		key: string;
	};
	message: {
		value: MessageT;
		key: string;
		indexes: { channel_id: string };
	};
	role: {
		value: RoleT;
		key: string;
	};
	room_member: {
		value: MemberT;
		key: [string, string];
	};
	media: {
		value: MediaT;
		key: string;
	};
	session: {
		value: SessionT;
		key: string;
	};
	document: {
		value: RevisionContent;
		key: string;
	};
	thread_member: {
		value: ThreadMember;
		key: [string, string];
	};
	message_ranges: {
		value: IDBMessageRange;
		key: string;
		indexes: { channel_id: string };
	};
	dm: {
		value: ChannelT;
		key: string;
	};
	invite: {
		value: Invite;
		key: string;
	};
	webhook: {
		value: Webhook;
		key: string;
	};
	emoji: {
		value: EmojiCustom;
		key: string;
	};
	notification: {
		value: Notification;
		key: string;
	};
	push: {
		value: PushInfo;
		key: string;
	};
	room_ban: {
		value: RoomBan;
		key: [string, string];
	};
	tag: {
		value: Tag;
		key: string;
	};
	audit_log: {
		value: AuditLogEntry;
		key: string;
	};
	script: {
		value: Redex;
		key: string;
		indexes: { channel_id: string };
	};
	script_run: {
		value: Eval;
		key: string;
		indexes: { redex_id: string };
	};
	script_log: {
		value: EvalLogEntry & { eval_id: string };
		key: [string, number];
		indexes: { eval_id: string };
	};
	sync_meta: {
		value: SyncMeta;
		key: string;
	};
}

export type SyncMeta = {
	key: string;
	value: unknown;
};

interface IDBMessageRange {
	/** random uuid for this range */
	id: string;
	channel_id: string;

	/** id of the first message in this range */
	start_id: string;

	/** id of the last message in this range */
	end_id: string;

	has_backwards: boolean;
	has_forward: boolean;
}

export type Migration = {
	description: string;
	migrate(
		db: IDBPDatabase<ApiDB>,
		tx: IDBPTransaction<ApiDB, StoreNames<ApiDB>[], "versionchange">,
	): void;
};

export const migrations: Array<Migration> = [
	{
		description: "stores for various resources",
		migrate(db) {
			db.createObjectStore("user", { keyPath: "id" });
			db.createObjectStore("room", { keyPath: "id" });
			db.createObjectStore("channel", { keyPath: "id" });
			db.createObjectStore("message", { keyPath: "id" });
			db.createObjectStore("role", { keyPath: "id" });
			db.createObjectStore("room_member", {
				keyPath: ["room_id", "user_id"],
			});
			db.createObjectStore("media", { keyPath: "id" });
			db.createObjectStore("session", { keyPath: "id" });
			db.createObjectStore("document", { keyPath: "id" });
			db.createObjectStore("thread_member", {
				keyPath: ["thread_id", "user_id"],
			});
		},
	},
	{
		description: "channel id index for messages",
		migrate(_db, txn) {
			txn.objectStore("message").createIndex("channel_id", "channel_id");
		},
	},
	{
		description: "stores for message ranges",
		migrate(db) {
			const ranges = db.createObjectStore("message_ranges", { keyPath: "id" });
			ranges.createIndex("channel_id", "channel_id");
		},
	},
	{
		description:
			"add stores for DMs, invites, webhooks, emoji, and other resources",
		migrate(db) {
			db.createObjectStore("dm", { keyPath: "id" });
			db.createObjectStore("invite", { keyPath: "code" });
			db.createObjectStore("webhook", { keyPath: "id" });
			db.createObjectStore("emoji", { keyPath: "id" });
			db.createObjectStore("notification", { keyPath: "id" });
			db.createObjectStore("push", { keyPath: "id" });
			db.createObjectStore("room_ban", {
				keyPath: ["room_id", "user_id"],
			});
			db.createObjectStore("tag", { keyPath: "id" });
			db.createObjectStore("audit_log", { keyPath: "id" });
		},
	},
	{
		description: "store for shared sync worker metadata",
		migrate(db) {
			db.createObjectStore("sync_meta", { keyPath: "key" });
		},
	},
	{
		description: "stores for scripts, runs, and logs",
		migrate(db) {
			const script = db.createObjectStore("script", { keyPath: "id" });
			script.createIndex("channel_id", "channel_id");

			const run = db.createObjectStore("script_run", { keyPath: "id" });
			run.createIndex("script_id" as never, "script_id");

			const log = db.createObjectStore("script_log", {
				keyPath: ["run_id", "seq"],
			});
			log.createIndex("run_id" as never, "run_id");
		},
	},
	{
		description: "align script_log keyPath with eval_id and id",
		migrate(db) {
			if (db.objectStoreNames.contains("script_log")) {
				db.deleteObjectStore("script_log");
			}
			const log = db.createObjectStore("script_log", {
				keyPath: ["eval_id", "id"],
			});
			log.createIndex("eval_id", "eval_id");
		},
	},
	{
		description: "clear stale script_run rows and align index with redex_id",
		migrate(db) {
			if (db.objectStoreNames.contains("script_run")) {
				db.deleteObjectStore("script_run");
			}
			const run = db.createObjectStore("script_run", { keyPath: "id" });
			run.createIndex("redex_id", "redex_id");
		},
	},
];

export async function openApiDb() {
	try {
		return await openApiDbInner();
	} catch (error) {
		console.error("failed to open api database, resetting", error);
		await deleteDB("api", {
			blocked() {
				console.warn("api database reset blocked by open connections");
			},
		});
		return openApiDbInner();
	}
}

function openApiDbInner() {
	return openDB<ApiDB>("api", migrations.length, {
		upgrade(db, oldVersion, _newVersion, txn) {
			for (let i = oldVersion; i < migrations.length; i++) {
				migrations[i].migrate(db, txn);
			}
		},
	});
}

/** Clears all data from all object stores in the database */
export async function clearApiDatabase(db: IDBPDatabase<ApiDB>) {
	const storeNames = Array.from(db.objectStoreNames) as StoreNames<ApiDB>[];
	const tx = db.transaction(storeNames, "readwrite");

	await Promise.all(
		storeNames.map((name) => {
			const store = tx.objectStore(name);
			return store.clear();
		}),
	);

	return tx.done;
}
