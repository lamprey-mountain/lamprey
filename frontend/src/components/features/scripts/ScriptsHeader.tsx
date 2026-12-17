import { useParams } from "@solidjs/router";
import type {
	Bookmark,
	Channel,
	MergeConflict,
	MergeFileResolution,
	Redex,
} from "sdk";
import { createSignal, For, Match, Show, Switch } from "solid-js";
import { useApi, useChannels } from "@/api";
import icInbox from "@/assets/inbox.png";
import { Icon } from "@/atoms/Icon";
import { Markdown } from "@/atoms/Markdown";
import { createTooltip } from "@/atoms/Tooltip";
import { BookmarkSwitcher } from "@/components/shared/BookmarkSwitcher";
import { ChannelIcon } from "@/components/shared/User";
import { useCurrentUser } from "@/contexts/currentUser";
import { useMenu } from "@/contexts/menu";
import { useModals } from "@/contexts/modal";
import { usePermissions } from "@/hooks/usePermissions";
import {
	channelDescription,
	channelDisplayName,
	isAutoDescription,
} from "@/utils/channel";
import { icFullscreen, icFullscreent } from "@/utils/icons";
import { useScript } from "./context";
import {
	extractMergeConflicts,
	MergeConflictModal,
} from "./MergeConflictModal";
import {
	REDEX_STATUS_LABELS,
	redexDisplayName,
	redexStatus,
} from "./redexFilter";

export type ScriptLayoutPreset = "edit" | "test" | "monitor";

const PRESET_OPTIONS: { id: ScriptLayoutPreset; label: string }[] = [
	{ id: "edit", label: "Edit" },
	{ id: "test", label: "Test" },
	{ id: "monitor", label: "Monitor" },
];

export type ScriptsHeaderProps = {
	channel: Channel;
	activeScript: Redex | undefined;
	activePreset: ScriptLayoutPreset | null;
	fullscreen: boolean;
	historyOpen: boolean;
	onBackToList: () => void;
	onSelectPreset: (preset: ScriptLayoutPreset) => void;
	onToggleHistory: () => void;
	onToggleFullscreen: () => void;
};

const REDEX_SUGGESTED_RENAMES = [
	"fix/bugfix",
	"feat/new-handler",
	"refactor/cleanup",
];

export const ScriptsHeader = (props: ScriptsHeaderProps) => {
	const api = useApi();
	const s = useScript();
	const channels2 = useChannels();
	const [conflictState, setConflictState] = createSignal<{
		action: "sync" | "merge";
		conflicts: MergeConflict[];
		sourceBookmarkId: string;
		targetBookmarkId: string;
		bookmark: Bookmark;
	} | null>(null);
	const params = useParams();
	const [, modalctl] = useModals();
	const { menu, setMenu } = useMenu();
	const currentUser = useCurrentUser();
	const [hovered, setHovered] = createSignal(false);
	const [editingName, setEditingName] = createSignal<string | undefined>();
	const [isSaving, setIsSaving] = createSignal(false);
	let inputRef!: HTMLInputElement;

	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id,
		() => props.channel.room_id ?? undefined,
		() => props.channel.id,
	);

	const canEditChannelName = () => hasPermission("ChannelManage");
	const channelName = () => channelDisplayName(props.channel);

	const listHref = () =>
		params.view_id
			? `/view/${params.view_id}/channel/${props.channel.id}`
			: `/channel/${props.channel.id}`;

	const topicTooltip = createTooltip({ tip: () => "Click to view topic" });
	const notifTooltip = createTooltip({ tip: () => "Notification settings" });
	const fullscreenTooltip = createTooltip({
		tip: () =>
			props.fullscreen
				? "Exit fullscreen (show sidebars)"
				: "Fullscreen (hide sidebars)",
	});

	const toggleNotifications = (
		e: MouseEvent & { currentTarget: HTMLButtonElement },
	) => {
		const current = menu();
		if (
			current?.type === "channel_notifications" &&
			current.channel_id === props.channel.id
		) {
			setMenu(null);
			return;
		}
		const rect = e.currentTarget.getBoundingClientRect();
		setTimeout(() => {
			setMenu({
				x: rect.left,
				y: rect.bottom,
				type: "channel_notifications",
				channel_id: props.channel.id,
			});
		});
	};

	const handleSync = async (
		bm: Bookmark,
		resolutions?: MergeFileResolution[],
	) => {
		const scr = props.activeScript;
		if (!scr || !bm.parent_id) return;
		try {
			await api.repos.syncBookmark(scr.repo_id, bm.id, { resolutions });
			await api.repos.listFiles(scr.repo_id, bm.id);
			setConflictState(null);
		} catch (e) {
			const conflicts = extractMergeConflicts(e);
			if (conflicts && conflicts.length > 0) {
				await Promise.all([
					api.repos.listFiles(scr.repo_id, bm.id),
					api.repos.listFiles(scr.repo_id, bm.parent_id),
				]);
				setConflictState({
					action: "sync",
					conflicts,
					sourceBookmarkId: bm.parent_id,
					targetBookmarkId: bm.id,
					bookmark: bm,
				});
			} else if (resolutions) {
				throw e;
			} else {
				console.error("Failed to sync bookmark:", e);
			}
		}
	};

	const handleMerge = async (
		bm: Bookmark,
		resolutions?: MergeFileResolution[],
	) => {
		const scr = props.activeScript;
		if (!scr || !bm.parent_id) return;
		try {
			const merged = await api.repos.mergeBookmark(scr.repo_id, bm.id, {
				resolutions,
			});
			setConflictState(null);
			const nextId = merged.parent_id ?? scr.default_bookmark_id;
			s.setActiveBookmarkId(nextId);
			s.setActiveFileId(undefined);
			await api.repos.listFiles(scr.repo_id, nextId);
		} catch (e) {
			const conflicts = extractMergeConflicts(e);
			if (conflicts && conflicts.length > 0) {
				await Promise.all([
					api.repos.listFiles(scr.repo_id, bm.id),
					api.repos.listFiles(scr.repo_id, bm.parent_id),
				]);
				setConflictState({
					action: "merge",
					conflicts,
					sourceBookmarkId: bm.id,
					targetBookmarkId: bm.parent_id,
					bookmark: bm,
				});
			} else if (resolutions) {
				throw e;
			} else {
				console.error("Failed to merge bookmark:", e);
			}
		}
	};

	const startEditingName = () => {
		if (editingName() !== undefined || !canEditChannelName()) return;
		setEditingName(channelName());
		setTimeout(() => inputRef?.focus());
	};

	const saveName = async () => {
		const next = editingName()?.trim();
		if (next && next !== channelName()) {
			setIsSaving(true);
			try {
				await channels2.update(props.channel.id, { name: next });
			} finally {
				queueMicrotask(() => {
					setIsSaving(false);
					setEditingName(undefined);
				});
			}
		} else {
			setEditingName(undefined);
		}
	};

	return (
		<header
			class="chat-header scripts-header"
			classList={{
				"in-editor": Boolean(props.activeScript),
				deleted: !!props.channel.deleted_at,
			}}
			onMouseEnter={[setHovered, true]}
			onMouseLeave={[setHovered, false]}
		>
			<div class="channel-icon">
				<ChannelIcon channel={props.channel} animate={hovered()} />
			</div>

			<Show
				when={props.activeScript}
				fallback={
					<>
						<div
							class="name"
							classList={{
								editable: canEditChannelName(),
								editing: editingName() !== undefined,
							}}
							tabIndex={0}
							onClick={startEditingName}
							onKeyDown={(e) => {
								if (e.key === "Enter") {
									e.preventDefault();
									startEditingName();
								}
							}}
						>
							<Switch>
								<Match when={isSaving()}>
									<h3 class="name-text local">{editingName()}</h3>
								</Match>
								<Match when={editingName() !== undefined}>
									<input
										ref={inputRef}
										placeholder="redexes"
										class="name-input"
										type="text"
										value={editingName()}
										onInput={(e) => setEditingName(e.currentTarget.value)}
										onBlur={saveName}
										onKeyDown={(e) => {
											if (e.key === "Enter") {
												e.preventDefault();
												e.stopPropagation();
												saveName();
											} else if (e.key === "Escape") {
												setEditingName(undefined);
											}
										}}
									/>
								</Match>
								<Match when={true}>
									<h3 class="name-text">{channelName()}</h3>
								</Match>
							</Switch>
						</div>

						<Show when={channelDescription(props.channel)}>
							<div>{"  -  "}</div>
							<div
								class="topic"
								onClick={() => {
									modalctl.open({
										type: "channel_topic",
										channel_id: props.channel.id,
									});
								}}
								ref={topicTooltip.content}
							>
								<Show when={channelDescription(props.channel)}>
									{(desc) => (
										<Markdown
											content={desc()}
											classList={{
												"description-automatic": isAutoDescription(
													props.channel,
												),
											}}
										/>
									)}
								</Show>
							</div>
						</Show>
						<div class="spacer" />
						<menu class="menu">
							<Show when={props.fullscreen}>
								<button
									type="button"
									class="button icon-button active"
									onClick={props.onToggleFullscreen}
									ref={fullscreenTooltip.content}
									aria-label="Exit fullscreen"
								>
									<Icon src={icFullscreent} color={null} />
								</button>
							</Show>
							<button
								type="button"
								class="button icon-button"
								onClick={toggleNotifications}
								ref={notifTooltip.content}
								aria-label="Notification settings"
							>
								<Icon src={icInbox} color={null} />
							</button>
						</menu>
					</>
				}
			>
				{(script) => (
					<>
						<div class="scripts-header-left">
							<nav class="scripts-breadcrumb" aria-label="Redex breadcrumb">
								<a
									class="scripts-breadcrumb-link"
									href={listHref()}
									onClick={(e) => {
										if (
											e.button ||
											e.ctrlKey ||
											e.metaKey ||
											e.shiftKey ||
											e.altKey
										) {
											return;
										}
										e.preventDefault();
										props.onBackToList();
									}}
								>
									{channelName()}
								</a>
								<span class="scripts-breadcrumb-sep" aria-hidden="true">
									/
								</span>
								<h3
									class="name-text scripts-breadcrumb-current"
									title={script().shortname}
								>
									{redexDisplayName(script())}
								</h3>
								<span
									class="scripts-header-status"
									data-status={redexStatus(script())}
									title={REDEX_STATUS_LABELS[redexStatus(script())]}
								/>
							</nav>
							<BookmarkSwitcher
								repoId={script().repo_id}
								bookmarkId={
									s.activeBookmarkId() ?? script().default_bookmark_id
								}
								defaultBookmarkId={script().default_bookmark_id}
								onSelectBookmark={(id) => {
									s.setSelectedHistoryChangeId(undefined);
									s.setActiveBookmarkId(id);
									s.setActiveFileId(undefined);
								}}
								suggestedRenames={REDEX_SUGGESTED_RENAMES}
								onSync={(bm) => handleSync(bm)}
								onMerge={(bm) => handleMerge(bm)}
								onViewHistory={props.onToggleHistory}
								isHistoryOpen={props.historyOpen}
								canEdit={s.canEdit()}
								canManage={s.canManage()}
							/>
						</div>

						<div class="scripts-header-center">
							<div
								class="scripts-layout-presets"
								role="group"
								aria-label="Workspace layout presets"
							>
								<For each={PRESET_OPTIONS}>
									{(preset) => (
										<button
											type="button"
											class="preset-btn"
											classList={{ active: props.activePreset === preset.id }}
											aria-pressed={props.activePreset === preset.id}
											onClick={() => props.onSelectPreset(preset.id)}
										>
											{preset.label}
										</button>
									)}
								</For>
							</div>
						</div>

						<menu class="menu">
							<button
								type="button"
								class="button icon-button"
								classList={{ active: props.fullscreen }}
								onClick={props.onToggleFullscreen}
								ref={fullscreenTooltip.content}
								aria-label={
									props.fullscreen ? "Exit fullscreen" : "Enter fullscreen"
								}
								aria-pressed={props.fullscreen}
							>
								<Icon
									src={props.fullscreen ? icFullscreent : icFullscreen}
									color={null}
								/>
							</button>
						</menu>
					</>
				)}
			</Show>
			<Show when={conflictState()}>
				{(state) => (
					<MergeConflictModal
						actionLabel={state().action === "sync" ? "Sync" : "Merge"}
						conflicts={state().conflicts}
						sourceFiles={api.repos.files.get(state().sourceBookmarkId) ?? []}
						targetFiles={api.repos.files.get(state().targetBookmarkId) ?? []}
						onResolve={async (resolutions) => {
							if (state().action === "sync") {
								await handleSync(state().bookmark, resolutions);
							} else {
								await handleMerge(state().bookmark, resolutions);
							}
						}}
						onCancel={() => setConflictState(null)}
					/>
				)}
			</Show>
		</header>
	);
};
