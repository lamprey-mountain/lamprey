import type {
	Bookmark,
	DispatchRepo,
	Redex,
	RedexStreamEvent,
} from "sdk";
import {
	type Accessor,
	createContext,
	createEffect,
	createMemo,
	createSignal,
	onCleanup,
	useContext,
} from "solid-js";
import { useApi } from "@/api";
import type { PaneNode } from "@/components/panes/context";
import { useCurrentUser } from "@/contexts/currentUser";
import { usePermissions } from "@/hooks/usePermissions";

export type ScriptPane = PaneNode<ScriptPaneType>;

export type ScriptPaneType =
	| { type: "script_files"; script_id: string }
	| {
			type: "script_code";
			script_id: string;
			bookmark_id?: string;
			file_id?: string;
	  }
	| { type: "script_inputs"; script_id: string }
	| { type: "script_preview"; script_id: string }
	| { type: "run_logs"; script_id: string; run_id: string };

type ScriptContextT = {
	channel_id: string;
	room_id: string | undefined;
	activeScriptId: Accessor<string | undefined>;
	setActiveScriptId: (id: string | undefined) => void;
	activeScript: Accessor<Redex | undefined>;
	activeBookmarkId: Accessor<string | undefined>;
	setActiveBookmarkId: (id: string | undefined) => void;
	activeBookmark: Accessor<Bookmark | undefined>;
	activeFileId: Accessor<string | undefined>;
	setActiveFileId: (id: string | undefined) => void;
	canManage: Accessor<boolean>;
	openFile: (fileId: string, bookmarkId?: string) => void;
	setOpenFileHandler: (
		handler: (fileId: string, bookmarkId?: string) => void,
	) => void;
};

export const ScriptContext = createContext<ScriptContextT>();

export const createScriptContext = (
	channel_id: string,
	room_id: string | undefined,
): ScriptContextT => {
	const api = useApi();
	const currentUser = useCurrentUser();
	const perms = usePermissions(
		() => currentUser()?.id,
		() => room_id,
		() => channel_id,
	);

	const [activeScriptId, setActiveScriptId] = createSignal<string | undefined>(
		undefined,
	);
	const [activeBookmarkId, setActiveBookmarkId] = createSignal<
		string | undefined
	>(undefined);
	const [activeFileId, setActiveFileId] = createSignal<string | undefined>(
		undefined,
	);

	let openFileHandler: ((fileId: string, bookmarkId?: string) => void) | null =
		null;

	const activeScript = createMemo(() => {
		const id = activeScriptId();
		return id ? api.scripts.cache.get(id) : undefined;
	});

	const activeBookmark = createMemo(() => {
		const id = activeBookmarkId();
		return id ? api.repos.bookmarks.get(id) : undefined;
	});

	const canManage = createMemo(() => perms.has("ScriptManage"));

	// Keep activeBookmarkId synced to activeScript.default_bookmark_id when script changes
	createEffect(() => {
		const script = activeScript();
		if (!script) {
			setActiveBookmarkId(undefined);
			setActiveFileId(undefined);
			return;
		}

		const currentBmId = activeBookmarkId();
		const currentBm = currentBmId
			? api.repos.bookmarks.get(currentBmId)
			: undefined;
		if (!currentBmId || (currentBm && currentBm.repo_id !== script.repo_id)) {
			setActiveBookmarkId(script.default_bookmark_id);
			setActiveFileId(undefined);
		}
	});

	// Load bookmarks, deploys, and open StreamHeader::Repo + StreamHeader::Redex
	createEffect(() => {
		const script = activeScript();
		if (!script) return;

		api.repos.listBookmarks(script.repo_id).catch((err) => {
			console.error("Failed to list bookmarks:", err);
		});
		api.scripts.listDeploys(script.id).catch((err) => {
			console.error("Failed to list deploys:", err);
		});

		const repoStream = api.streams?.subscribeRepo(script.repo_id, (event) => {
			if (event && typeof event === "object" && "type" in event) {
				api.repos.applyDispatch(event as DispatchRepo);
			}
		});

		const redexStream = api.streams?.subscribeRedex(script.id, (event) => {
			const e = event as RedexStreamEvent | undefined;
			if (!e || typeof e !== "object") return;
			if (e.op === "EvalCreate" || e.op === "EvalUpdate") {
				api.scriptRuns.upsert(e.eval);
			} else if (e.op === "LogCreate") {
				api.scriptLogs.appendLog(e.eval_id, e.entry);
			}
		});

		onCleanup(() => {
			repoStream?.close();
			redexStream?.close();
		});
	});

	// Load files for the active bookmark
	createEffect(() => {
		const script = activeScript();
		const bookmarkId = activeBookmarkId();
		if (!script || !bookmarkId) return;

		api.repos.listFiles(script.repo_id, bookmarkId).catch((err) => {
			console.error("Failed to list files:", err);
		});
	});

	return {
		channel_id,
		room_id,
		activeScriptId,
		setActiveScriptId,
		activeScript,
		activeBookmarkId,
		setActiveBookmarkId,
		activeBookmark,
		activeFileId,
		setActiveFileId,
		canManage,
		openFile(fileId: string, bookmarkId?: string) {
			setActiveFileId(fileId);
			if (bookmarkId) setActiveBookmarkId(bookmarkId);
			openFileHandler?.(fileId, bookmarkId ?? activeBookmarkId());
		},
		setOpenFileHandler(handler) {
			openFileHandler = handler;
		},
	};
};

export const useScript = () => {
	const ctx = useContext(ScriptContext);
	if (!ctx) {
		throw new Error("useScript must be used within a ScriptContext.Provider");
	}
	return ctx;
};
