import type { Deploy, Redex, RedexStatus } from "sdk";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
import { Time } from "@/atoms/Time";
import { getDate } from "@/utils/general";
import { useScript } from "./context";

const statusLabel = (status: RedexStatus | undefined): string => {
	if (!status) return "Not deployed";
	if (status.type === "Processing") return "Processing";
	if (status.type === "Valid") return "Valid";
	return `Invalid (${status.code})`;
};

export const DeployPanel = (props: { script: Redex | undefined }) => {
	const api = useApi();
	const s = useScript();

	const [deploying, setDeploying] = createSignal(false);
	const [error, setError] = createSignal<string | null>(null);
	const [showHistory, setShowHistory] = createSignal(false);

	const latestDeploy = () => props.script?.latest_deploy ?? undefined;
	const deploys = createMemo<Deploy[]>(() => {
		const scr = props.script;
		if (!scr) return [];
		return api.scripts.getDeploysForRedex(scr.id);
	});

	const handleDeploy = async () => {
		const scr = props.script;
		if (!scr) return;
		const bmId = s.activeBookmarkId() ?? scr.default_bookmark_id;

		setDeploying(true);
		setError(null);
		try {
			await api.scripts.deploy(scr.id, {
				source: { type: "Bookmark", bookmark_id: bmId },
			});
		} catch (e) {
			setError(e instanceof Error ? e.message : "Deploy failed");
		} finally {
			setDeploying(false);
		}
	};

	const handleRollback = async (deploy: Deploy) => {
		const scr = props.script;
		if (!scr) return;
		if (
			!window.confirm(
				`Rollback by redeploying change ${deploy.change_id.slice(0, 8)}?`,
			)
		) {
			return;
		}

		setDeploying(true);
		setError(null);
		try {
			await api.scripts.deploy(scr.id, {
				source: { type: "Change", change_id: deploy.change_id },
			});
		} catch (e) {
			setError(e instanceof Error ? e.message : "Rollback failed");
		} finally {
			setDeploying(false);
		}
	};

	const handleDeleteDeploy = async (deploy: Deploy) => {
		const scr = props.script;
		if (!scr) return;
		if (!window.confirm("Delete this deploy?")) return;

		setError(null);
		try {
			await api.scripts.deleteDeploy(scr.id, deploy.id);
		} catch (e) {
			setError(e instanceof Error ? e.message : "Delete deploy failed");
		}
	};

	return (
		<section class="script-deploy-panel">
			<div class="deploy-header">
				<h3>Deploy</h3>
				<div class="deploy-header-actions">
					<Show when={s.canManage()}>
						<button
							type="button"
							class="button small primary"
							onClick={handleDeploy}
							disabled={deploying() || !props.script}
						>
							{deploying() ? "Deploying..." : "Deploy"}
						</button>
					</Show>
				</div>
			</div>

			<div class="deploy-current">
				<span
					class="deploy-status-badge"
					data-status={latestDeploy()?.status.type ?? "None"}
				>
					{statusLabel(latestDeploy()?.status)}
				</span>
				<Show when={latestDeploy()}>
					{(d) => (
						<span class="dim deploy-meta">
							{d().change_id.slice(0, 8)} ·{" "}
							<Time date={getDate(d().created_at)} />
						</span>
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
								const isLatest = () => latestDeploy()?.id === deploy.id;
								return (
									<li class="deploy-history-item">
										<div class="deploy-history-info">
											<span
												class="deploy-status-badge"
												data-status={deploy.status.type}
											>
												{deploy.status.type}
											</span>
											<span class="deploy-change-id">
												{deploy.change_id.slice(0, 8)}
											</span>
											<span class="dim">
												<Time date={getDate(deploy.created_at)} />
											</span>
										</div>
										<Show when={s.canManage()}>
											<div class="deploy-history-actions">
												<Show when={!isLatest()}>
													<button
														type="button"
														class="button small"
														onClick={() => handleRollback(deploy)}
														disabled={deploying()}
													>
														Rollback
													</button>
												</Show>
												<button
													type="button"
													class="button small danger"
													onClick={() => handleDeleteDeploy(deploy)}
													disabled={deploying()}
												>
													Delete
												</button>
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
