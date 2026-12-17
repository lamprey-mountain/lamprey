import type { Bookmark, ChangeDetail, Deploy, Redex } from "sdk";
import {
	type Accessor,
	createContext,
	createEffect,
	createMemo,
	createSignal,
	on,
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
	| { type: "script_evals"; script_id: string }
	| { type: "run_logs"; script_id: string; run_id?: string }
	| { type: "script_history"; script_id: string };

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
	selectedRunId: Accessor<string | undefined>;
	setSelectedRunId: (id: string | undefined) => void;
	canManage: Accessor<boolean>;
	canEdit: Accessor<boolean>;
	canDeploy: Accessor<boolean>;
	canInspect: Accessor<boolean>;
	deploying: Accessor<boolean>;
	deployError: Accessor<string | null>;
	setDeployError: (err: string | null) => void;
	previewReloadSeq: Accessor<number>;
	reloadPreviews: () => void;
	deployActive: (options?: {
		reloadPreviews?: boolean;
	}) => Promise<Deploy | undefined>;
	selectedHistoryChangeId: Accessor<string | undefined>;
	setSelectedHistoryChangeId: (id: string | undefined) => void;
	isViewingHistory: Accessor<boolean>;
	historyChange: Accessor<ChangeDetail | undefined>;
	historyLoading: Accessor<boolean>;
	openHistoryAt: (changeId?: string) => void;
	setOpenHistoryHandler: (handler: (changeId?: string) => void) => void;
	toggleHistoryPane: () => void;
	setToggleHistoryHandler: (handler: () => void) => void;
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
	const [liveFileId, setActiveFileId] = createSignal<string | undefined>(
		undefined,
	);
	const [selectedRunId, setSelectedRunId] = createSignal<string | undefined>(
		undefined,
	);
	const [deploying, setDeploying] = createSignal(false);
	const [deployError, setDeployError] = createSignal<string | null>(null);
	const [previewReloadSeq, setPreviewReloadSeq] = createSignal(0);
	const [pendingReloadDeployId, setPendingReloadDeployId] = createSignal<
		string | null
	>(null);
	const [selectedHistoryChangeId, setSelectedHistoryChangeId] = createSignal<
		string | undefined
	>(undefined);
	const [historyChange, setHistoryChange] = createSignal<
		ChangeDetail | undefined
	>(undefined);
	const [historyLoading, setHistoryLoading] = createSignal(false);
	const isViewingHistory = createMemo(() => Boolean(selectedHistoryChangeId()));

	const [historyFileId, setHistoryFileId] = createSignal<string>();
	const activeFileId = () =>
		isViewingHistory() ? (historyFileId() ?? liveFileId()) : liveFileId();
	createEffect(() => {
		if (!isViewingHistory()) setHistoryFileId(undefined);
	});

	const reloadPreviews = () => {
		setPreviewReloadSeq((n) => n + 1);
	};

	let openFileHandler: ((fileId: string, bookmarkId?: string) => void) | null =
		null;
	let openHistoryHandler: ((changeId?: string) => void) | null = null;
	let toggleHistoryHandler: (() => void) | null = null;

	const activeScript = createMemo(() => {
		const id = activeScriptId();
		return id ? api.redexes.cache.get(id) : undefined;
	});

	const activeBookmark = createMemo(() => {
		const id = activeBookmarkId();
		return id ? api.repos.bookmarks.get(id) : undefined;
	});

	const canManage = createMemo(() => perms.has("RedexManage"));
	const canEdit = createMemo(() => perms.has("RedexEdit"));
	const canDeploy = createMemo(() => perms.has("RedexDeploy"));
	const canInspect = createMemo(() => perms.has("RedexInspect"));

	// Clear redex-scoped eval selection whenever switching redexes
	createEffect(
		on(
			activeScriptId,
			() => {
				setSelectedRunId(undefined);
				setSelectedHistoryChangeId(undefined);
				setDeployError(null);
				setPendingReloadDeployId(null);
			},
			{ defer: true },
		),
	);

	// Reload all preview panes once an async deploy finishes validating
	createEffect(() => {
		const targetDeployId = pendingReloadDeployId();
		if (!targetDeployId) return;
		const deploy =
			api.redexes.deploys.get(targetDeployId) ??
			(activeScript()?.latest_deploy?.id === targetDeployId
				? activeScript()?.latest_deploy
				: undefined);
		if (!deploy) return;
		if (deploy.status.type === "Valid") {
			setPendingReloadDeployId(null);
			reloadPreviews();
		} else if (deploy.status.type === "Invalid") {
			setPendingReloadDeployId(null);
		}
	});

	// Keep activeBookmarkId synced to activeScript.default_bookmark_id when script changes
	createEffect(() => {
		const script = activeScript();
		if (!script) {
			setActiveBookmarkId(undefined);
			setActiveFileId(undefined);
			setSelectedRunId(undefined);
			return;
		}

		const currentBmId = activeBookmarkId();
		const currentBm = currentBmId
			? api.repos.bookmarks.get(currentBmId)
			: undefined;
		if (!currentBmId || (currentBm && currentBm.repo_id !== script.repo_id)) {
			setActiveBookmarkId(script.default_bookmark_id);
			setActiveFileId(undefined);
			setSelectedRunId(undefined);
		}
	});

	// Load bookmarks and deploys for the active redex via REST
	createEffect(() => {
		const script = activeScript();
		if (!script) return;

		api.repos.listBookmarks(script.repo_id).catch((err) => {
			console.error("Failed to list bookmarks:", err);
		});
		api.redexes.listDeploys(script.id).catch((err) => {
			console.error("Failed to list deploys:", err);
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

	// Load frozen ChangeDetail snapshot whenever viewing a historical revision
	let historyDetailSeq = 0;
	createEffect(
		on(
			() => ({
				repoId: activeScript()?.repo_id,
				changeId: selectedHistoryChangeId(),
			}),
			async ({ repoId, changeId }) => {
				const seq = ++historyDetailSeq;
				setHistoryChange(undefined);
				if (!repoId || !changeId) {
					setHistoryLoading(false);
					return;
				}
				setHistoryLoading(true);
				try {
					const detail = await api.repos.getChange(repoId, changeId);
					if (seq !== historyDetailSeq) return;
					setHistoryChange(detail);
				} catch (err) {
					if (seq !== historyDetailSeq) return;
					console.error("Failed to load historical change:", err);
				} finally {
					if (seq === historyDetailSeq) setHistoryLoading(false);
				}
			},
		),
	);

	const deployActive = async (options?: {
		reloadPreviews?: boolean;
	}): Promise<Deploy | undefined> => {
		const scr = activeScript();
		if (!scr || !canDeploy() || deploying() || isViewingHistory())
			return undefined;
		const bmId = activeBookmarkId() ?? scr.default_bookmark_id;

		setDeploying(true);
		setDeployError(null);
		try {
			// Bookmark deploys flush live edits server-side as ChangeSource::Deploy.
			const created = await api.redexes.deploy(scr.id, {
				source: { type: "Bookmark", bookmark_id: bmId },
			});
			if (options?.reloadPreviews && activeScriptId() === scr.id) {
				if (created.status.type === "Valid") {
					setPendingReloadDeployId(null);
					reloadPreviews();
				} else if (created.status.type === "Processing") {
					setPendingReloadDeployId(created.id);
				}
			}
			return created;
		} catch (e) {
			if (activeScriptId() === scr.id)
				setDeployError(e instanceof Error ? e.message : "Deploy failed");
			return undefined;
		} finally {
			setDeploying(false);
		}
	};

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
		selectedRunId,
		setSelectedRunId,
		canManage,
		canEdit,
		canDeploy,
		canInspect,
		deploying,
		deployError,
		setDeployError,
		previewReloadSeq,
		reloadPreviews,
		deployActive,
		selectedHistoryChangeId,
		setSelectedHistoryChangeId,
		isViewingHistory,
		historyChange,
		historyLoading,
		openHistoryAt(changeId?: string) {
			if (openHistoryHandler) {
				openHistoryHandler(changeId);
			} else if (changeId !== undefined) {
				setSelectedHistoryChangeId(changeId);
			}
		},
		setOpenHistoryHandler(handler) {
			openHistoryHandler = handler;
		},
		toggleHistoryPane() {
			toggleHistoryHandler?.();
		},
		setToggleHistoryHandler(handler) {
			toggleHistoryHandler = handler;
		},
		openFile(fileId: string, bookmarkId?: string) {
			if (isViewingHistory()) {
				setHistoryFileId(fileId);
				openFileHandler?.(fileId);
				return;
			}
			if (bookmarkId && bookmarkId !== activeBookmarkId()) {
				setActiveBookmarkId(bookmarkId);
			}
			setActiveFileId(fileId);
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
