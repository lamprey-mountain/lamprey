import { ReactiveSet } from "@solid-primitives/set";
import { createMemo, createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { Dropdown } from "@/atoms/Dropdown";
import { Time } from "@/atoms/Time";
import { groupAuditEntries, summarizeChanges } from "@/lib/audit-history";
import {
	formatAuditLogEntry,
	formatChanges,
	useAuditLogOptions,
} from "@/lib/audit-log-util";
import { iconMask } from "@/lib/sprites";
import { getDate } from "@/utils/general";
import { icChevron } from "@/utils/icons";
import { AuditLogSkeleton } from "./AuditLogSkeleton";

type AuditSource = { id: string } & (
	| { scope: "user" | "server" | "room" | "application" }
	| { scope: "channel"; channelId: string }
);

export function AuditLogList(props: AuditSource) {
	const api = useApi();
	const { t } = useCtx();
	const options = useAuditLogOptions();
	const [user, setUser] = createSignal("");
	const [action, setAction] = createSignal("");
	const filters = () => ({
		user_id: user() || undefined,
		type: action() || undefined,
	});
	const personal = props.scope === "user" || props.scope === "application";
	const log = personal
		? api.auditLog.useUserList(() => props.id, filters)
		: api.auditLog.useList(
				() => props.id,
				props.scope === "channel"
					? () => (props.scope === "channel" ? props.channelId : undefined)
					: undefined,
				filters,
			);
	const users = createMemo(() => {
		const choices =
			props.scope === "server"
				? [...api.users.cache.values()].map((u) => ({
						item: u.id,
						label: u.name,
					}))
				: [...api.roomMembers.cache.values()]
						.filter((m) => m.room_id === props.id)
						.map((m) => ({
							item: m.user_id,
							label:
								m.override_name ??
								api.users.cache.get(m.user_id)?.name ??
								m.user_id,
						}));
		return [
			{ item: "", label: t("audit_log.all_users") },
			...choices.sort((a, b) => a.label.localeCompare(b.label)),
		];
	});
	const groups = createMemo(() =>
		groupAuditEntries(
			(log()?.state.ids ?? []).flatMap((id) => {
				const entry = api.auditLog.cache.get(id);
				return entry ? [entry] : [];
			}),
		),
	);
	const expanded = new ReactiveSet<string>();
	const rows = createMemo(() =>
		groups().map(({ first, entries }) => {
			const changes = formatChanges(props.id, first, summarizeChanges(entries));
			return {
				first,
				entries,
				changes,
				expandable: Boolean(
					first.reason || changes.length || entries.length > 1,
				),
			};
		}),
	);
	const expandable = () => rows().filter((row) => row.expandable);
	const allOpen = () => expandable().every((row) => expanded.has(row.first.id));
	const toggleAll = () => {
		if (allOpen()) expanded.clear();
		else for (const row of expandable()) expanded.add(row.first.id);
	};
	return (
		<>
			<h2>{t("audit_log.title")}</h2>
			<div class="audit-filters">
				<Show when={!personal}>
					<div>
						<h3 class="dim">{t("audit_log.user")}</h3>
						<Dropdown
							selected={user()}
							onSelect={(item) => setUser(item ?? "")}
							options={users()}
						/>
					</div>
				</Show>
				<div>
					<h3 class="dim">{t("audit_log.action")}</h3>
					<Dropdown
						selected={action()}
						onSelect={(item) => setAction(item ?? "")}
						options={options()}
					/>
				</div>
				<Show when={expandable().length > 0}>
					<button type="button" class="button" onClick={toggleAll}>
						{allOpen() ? t("audit_log.collapse") : t("audit_log.expand")}
					</button>
				</Show>
			</div>
			<Show when={log()} fallback={<AuditLogSkeleton controls={false} />}>
				<ul class="room-settings-audit-log">
					<For
						each={rows()}
						fallback={<li class="dim">{t("audit_log.empty")}</li>}
					>
						{({ first, entries, changes, expandable }) => {
							const open = () => expanded.has(first.id);
							return (
								<li data-id={first.id}>
									<button
										type="button"
										class="info"
										disabled={!expandable}
										aria-expanded={expandable ? open() : undefined}
										onClick={() =>
											open()
												? expanded.delete(first.id)
												: expanded.add(first.id)
										}
									>
										<Show when={expandable}>
											<span
												class="disclosure"
												aria-hidden="true"
												style={iconMask(icChevron)}
											/>
										</Show>
										<span class="action">
											<Show when={first.status !== "Success"}>
												<strong class="failed">
													{first.status === "Failed"
														? t("audit_log.failed")
														: t("audit_log.unauthorized")}{" "}
												</strong>
											</Show>
											{formatAuditLogEntry(props.id, first)}
										</span>
										<Time date={getDate(first.started_at)} />
									</button>
									<Show when={open()}>
										<ul class="metadata">
											<Show when={first.reason}>
												{(reason) => (
													<li>{t("audit_log.reason", { reason: reason() })}</li>
												)}
											</Show>
											{changes}
											<Show when={entries.length > 1}>
												<Show when={!changes.length}>
													<li>{t("audit_log.no_net_change")}</li>
												</Show>
												<li class="history">
													<details>
														<summary>
															{t("audit_log.history", {
																count: entries.length,
															})}
														</summary>
														<For each={entries}>
															{(entry) => (
																<div data-id={entry.id}>
																	<Time
																		date={getDate(entry.started_at)}
																		format="full"
																	/>
																	<ul>{formatChanges(props.id, entry)}</ul>
																</div>
															)}
														</For>
													</details>
												</li>
											</Show>
										</ul>
									</Show>
								</li>
							);
						}}
					</For>
				</ul>
			</Show>
		</>
	);
}
