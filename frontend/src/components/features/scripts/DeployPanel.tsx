import { debounce } from "@solid-primitives/scheduled";
import type { Deploy, Redex } from "sdk";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { formatTime } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { useMenu } from "@/contexts/menu";
import { useUserPopout } from "@/contexts/mod";
import { useModals2 } from "@/contexts/modal";
import { tick } from "@/hooks/tick";
import { getDate } from "@/utils/general";
import { icCheck, icChevron, icCopy } from "@/utils/icons";
import { useScript } from "./context";

function DeployAuthor(props: {
	userId: string;
	roomId?: string;
	channelId?: string;
}) {
	const api = useApi();
	const { userView, setUserView } = useUserPopout();
	const user = api.users.use(() => props.userId);
	const roomMember = createMemo(() => {
		if (!props.roomId) return null;
		return api.roomMembers.cache.get(`${props.roomId}:${props.userId}`);
	});

	const name = () =>
		roomMember()?.override_name ?? user()?.name ?? props.userId.slice(0, 8);

	return (
		<button
			type="button"
			class="deploy-author menu-user"
			data-user-id={props.userId}
			data-room-id={props.roomId}
			data-channel-id={props.channelId}
			onClick={(e) => {
				e.stopPropagation();
				e.preventDefault();
				const currentTarget = e.currentTarget;
				if (userView()?.ref === currentTarget) {
					setUserView(null);
				} else {
					setUserView({
						user_id: props.userId,
						room_id: props.roomId,
						channel_id: props.channelId,
						ref: currentTarget,
						source: "message",
					});
				}
			}}
		>
			{name()}
		</button>
	);
}

function DeployTimestamp(props: { deploy: Deploy }) {
	const date = () => getDate(props.deploy.created_at);
	const tip = createTooltip({
		tip: () => (
			<div class="deploy-id-tooltip">
				<div>{formatTime(date(), "full")}</div>
				<div class="dim">ID: {props.deploy.id}</div>
			</div>
		),
	});

	return (
		<time
			class="deploy-time dim"
			datetime={date().toISOString()}
			ref={tip.content}
		>
			{(tick(), formatTime(date(), "relative"))}
		</time>
	);
}

function CopyIdButton(props: { label: string; value: string }) {
	const [copied, setCopied] = createSignal(false);
	const clearCopied = debounce(() => setCopied(false), 1600);
	const tip = createTooltip({
		tip: () => (copied() ? `Copied ${props.label}` : `Copy ${props.label}`),
	});
	return (
		<button
			type="button"
			class="deploy-copy-id-btn"
			ref={tip.content}
			onClick={async (e) => {
				e.stopPropagation();
				const value = props.value;
				try {
					await navigator.clipboard.writeText(value);
				} catch (err) {
					console.error("Failed to copy deploy ID:", err);
					return;
				}
				if (value !== props.value) return;
				setCopied(true);
				clearCopied();
			}}
		>
			<span class="dim">{props.label}:</span>{" "}
			<code>{props.value.slice(0, 8)}</code>
			<Icon src={copied() ? icCheck : icCopy} alt="" color="currentColor" />
		</button>
	);
}

export const DeployPanel = (props: { script: Redex | undefined }) => {
	const api = useApi();
	const s = useScript();
	const modals = useModals2();
	const { setMenu } = useMenu();

	const [busy, setBusy] = createSignal(false);
	const [localError, setLocalError] = createSignal<string | null>(null);
	const [showHistory, setShowHistory] = createSignal(false);
	const [expandedId, setExpandedId] = createSignal<string | null>(null);

	const deploying = () => s.deploying() || busy();
	const error = () => localError() ?? s.deployError();

	const deploys = createMemo<Deploy[]>(() => {
		const scr = props.script;
		if (!scr) return [];
		return api.redexes.getDeploysForRedex(scr.id);
	});
	const latestDeploy = () => props.script?.latest_deploy ?? deploys()[0];
	const liveDeploy = createMemo<Deploy | undefined>(() => {
		const scr = props.script;
		if (!scr) return undefined;
		return (
			api.redexes.getLatestValidDeploy(scr.id) ??
			(scr.latest_deploy?.status.type === "Valid"
				? scr.latest_deploy
				: undefined)
		);
	});

	const handleDeploy = async () => {
		setLocalError(null);
		await s.deployActive({ reloadPreviews: true });
	};

	const handleRollback = async (deploy: Deploy) => {
		const scr = props.script;
		if (!scr) return;
		if (
			!(await modals.confirm(
				`Rollback to deploy from ${formatTime(getDate(deploy.created_at), "full")}?`,
			))
		) {
			return;
		}

		setBusy(true);
		setLocalError(null);
		s.setDeployError(null);
		try {
			await api.redexes.deploy(scr.id, {
				source: { type: "Deploy", deploy_id: deploy.id },
			});
			s.reloadPreviews();
		} catch (e) {
			setLocalError(e instanceof Error ? e.message : "Rollback failed");
		} finally {
			setBusy(false);
		}
	};

	const handleDeleteDeploy = async (deploy: Deploy) => {
		const scr = props.script;
		if (!scr) return;
		if (!(await modals.confirm("Delete this deploy?"))) return;

		setLocalError(null);
		s.setDeployError(null);
		try {
			await api.redexes.deleteDeploy(scr.id, deploy.id);
			if (expandedId() === deploy.id) setExpandedId(null);
		} catch (e) {
			setLocalError(e instanceof Error ? e.message : "Delete deploy failed");
		}
	};

	const activeBadge = () => {
		const d = latestDeploy();
		if (!d) return { label: "Not deployed", status: "None" };
		if (d.status.type === "Valid") return { label: "Live", status: "Valid" };
		if (d.status.type === "Processing")
			return { label: "Validating", status: "Processing" };
		return { label: "Failed", status: "Invalid" };
	};

	const historyBadge = (deploy: Deploy, isLive: boolean) => {
		if (deploy.status.type === "Valid") {
			return isLive ? { label: "Live", status: "Valid" } : null;
		}
		if (deploy.status.type === "Processing") {
			return { label: "Validating", status: "Processing" };
		}
		return { label: "Failed", status: "Invalid" };
	};

	const openDeployMenu = (e: MouseEvent, deploy: Deploy, isLive: boolean) => {
		e.preventDefault();
		e.stopPropagation();
		setMenu({
			type: "script_deploy",
			x: e.clientX,
			y: e.clientY,
			deploy,
			is_live: isLive,
			can_deploy: s.canDeploy(),
			can_manage: s.canManage(),
			onViewSource: () => s.openHistoryAt(deploy.change_id),
			onRollback: () => {
				queueMicrotask(() => {
					void handleRollback(deploy);
				});
			},
			onDelete: () => {
				queueMicrotask(() => {
					void handleDeleteDeploy(deploy);
				});
			},
		});
	};

	const expandedStatusText = (deploy: Deploy, isLive: boolean): string => {
		if (deploy.status.type === "Valid") {
			return isLive ? "Live (active deployment)" : "Valid (inactive)";
		}
		if (deploy.status.type === "Processing") return "Validating";
		return `Failed (${deploy.status.code}): ${deploy.status.message}`;
	};

	return (
		<section class="script-deploy-panel">
			<div class="deploy-header">
				<h3>Deploy</h3>
				<div class="deploy-header-actions">
					<Show when={s.canDeploy()}>
						<button
							type="button"
							class="button small primary"
							title={
								s.isViewingHistory()
									? "Exit history view to deploy"
									: "Deploy (Ctrl+Enter)"
							}
							onClick={handleDeploy}
							disabled={deploying() || !props.script || s.isViewingHistory()}
						>
							{deploying() ? "Deploying..." : "Deploy"}
						</button>
					</Show>
				</div>
			</div>

			<div
				class="deploy-current"
				onContextMenu={(e) => {
					const d = latestDeploy();
					if (d) openDeployMenu(e, d, liveDeploy()?.id === d.id);
				}}
			>
				<span class="deploy-status-badge" data-status={activeBadge().status}>
					{activeBadge().label}
				</span>
				<Show when={latestDeploy()}>
					{(d) => (
						<div class="deploy-meta">
							<DeployAuthor
								userId={d().creator_id}
								roomId={s.room_id}
								channelId={s.channel_id}
							/>
							<DeployTimestamp deploy={d()} />
						</div>
					)}
				</Show>
			</div>

			<Show
				when={(() => {
					const st = latestDeploy()?.status;
					return st?.type === "Invalid" ? st : undefined;
				})()}
			>
				{(status) => (
					<div class="deploy-invalid-details">
						<strong>{status().code}:</strong> {status().message}
					</div>
				)}
			</Show>

			<Show
				when={(() => {
					const live = liveDeploy();
					return live && live.id !== latestDeploy()?.id ? live : undefined;
				})()}
			>
				{(live) => (
					<div
						class="deploy-current"
						onContextMenu={(e) => openDeployMenu(e, live(), true)}
					>
						<span class="deploy-status-badge" data-status="Valid">
							Live
						</span>
						<div class="deploy-meta">
							<DeployAuthor
								userId={live().creator_id}
								roomId={s.room_id}
								channelId={s.channel_id}
							/>
							<DeployTimestamp deploy={live()} />
						</div>
					</div>
				)}
			</Show>

			<Show when={error()}>
				{(msg) => <div class="deploy-error">{msg()}</div>}
			</Show>

			<Show when={deploys().length > 0}>
				<button
					type="button"
					class="deploy-history-toggle dim"
					onClick={() => setShowHistory((v) => !v)}
				>
					{showHistory() ? "▾" : "▸"} Deploy history ({deploys().length})
				</button>
				<Show when={showHistory()}>
					<ul class="deploy-history-list">
						<For each={deploys()}>
							{(deploy) => {
								const isLive = () => liveDeploy()?.id === deploy.id;
								const badge = () => historyBadge(deploy, isLive());
								const isExpanded = () => expandedId() === deploy.id;
								const toggleExpand = () =>
									setExpandedId((prev) =>
										prev === deploy.id ? null : deploy.id,
									);
								return (
									<li
										class="deploy-history-item"
										classList={{ expanded: isExpanded() }}
										onContextMenu={(e) => openDeployMenu(e, deploy, isLive())}
									>
										<div
											class="deploy-history-summary"
											role="button"
											tabindex="0"
											aria-expanded={isExpanded()}
											onClick={toggleExpand}
											onKeyDown={(e) => {
												if (e.key === "Enter" || e.key === " ") {
													e.preventDefault();
													toggleExpand();
												}
											}}
										>
											<Icon
												class="deploy-expand-chevron"
												src={icChevron}
												alt=""
												color="currentColor"
											/>
											<DeployAuthor
												userId={deploy.creator_id}
												roomId={s.room_id}
												channelId={s.channel_id}
											/>
											<DeployTimestamp deploy={deploy} />
											<Show when={badge()}>
												{(b) => (
													<span
														class="deploy-status-badge"
														data-status={b().status}
													>
														{b().label}
													</span>
												)}
											</Show>
										</div>
										<Show when={isExpanded()}>
											<div class="deploy-history-details">
												<div
													class="deploy-detail-status"
													data-status={deploy.status.type}
												>
													{expandedStatusText(deploy, isLive())}
												</div>
												<div class="deploy-detail-ids">
													<CopyIdButton label="Deploy" value={deploy.id} />
													<CopyIdButton
														label="Change"
														value={deploy.change_id}
													/>
												</div>
												<div class="deploy-detail-actions">
													<button
														type="button"
														class="button small"
														onClick={() => s.openHistoryAt(deploy.change_id)}
													>
														View source
													</button>
													<Show
														when={
															s.canDeploy() &&
															!isLive() &&
															deploy.status.type === "Valid"
														}
													>
														<button
															type="button"
															class="button small"
															disabled={deploying()}
															onClick={() => handleRollback(deploy)}
														>
															Rollback
														</button>
													</Show>
													<Show when={s.canManage()}>
														<button
															type="button"
															class="button small danger"
															disabled={deploying()}
															onClick={() => handleDeleteDeploy(deploy)}
														>
															Delete
														</button>
													</Show>
												</div>
											</div>
										</Show>
									</li>
								);
							}}
						</For>
					</ul>
				</Show>
			</Show>
		</section>
	);
};
