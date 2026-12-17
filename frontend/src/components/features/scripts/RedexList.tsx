import { useParams } from "@solidjs/router";
import type { Redex } from "sdk";
import {
	createMemo,
	createSignal,
	For,
	type ParentProps,
	Show,
} from "solid-js";
import { useApi } from "@/api";
import icRedex from "@/assets/channel-scripts-1.png";
import icPlay from "@/assets/play.png";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { useNavigate } from "@/contexts/router";
import { getDate } from "@/utils/general";
import { icExternal1 } from "@/utils/icons";
import { RedexSearchInput } from "./RedexSearchInput";
import {
	filterAndSortRedexes,
	parseRedexFilter,
	REDEX_STATUS_LABELS,
	type RedexSortKey,
	redexDisplayName,
	redexStatus,
} from "./redexFilter";
import { useHttpUrl } from "./useHttpUrl";

export function RedexList(
	props: ParentProps<{
		channelId: string;
		loading: boolean;
		failed: boolean;
		retry: () => void;
	}>,
) {
	const api = useApi();
	const [query, setQuery] = createSignal("");

	const items = createMemo(() =>
		Array.from(api.redexes.cache.values()).filter(
			(r) => r.channel_id === props.channelId,
		),
	);

	const parsed = createMemo(() => parseRedexFilter(query()));
	const results = createMemo(() => filterAndSortRedexes(items(), parsed()));

	return (
		<div class="script-list">
			<div class="redex-index">
				<header class="redex-filters">
					<RedexSearchInput value={query} onChange={setQuery} />
					{props.children}
				</header>
				<Show when={props.failed}>
					<p role="alert">
						Couldn't load redexes.{" "}
						<button class="link" type="button" onClick={props.retry}>
							Try again
						</button>
					</p>
				</Show>
				<ul aria-busy={props.loading}>
					<For each={results()}>
						{(r) => (
							<li>
								<RedexRow redex={r} sort={parsed().sort} />
							</li>
						)}
					</For>
				</ul>
				<Show when={!props.failed && !results().length}>
					<div class="redex-empty" role="status">
						<Icon src={icRedex} alt="" color="currentColor" />
						<Show when={!props.loading} fallback="Loading redexes…">
							<Show
								when={items().length}
								fallback={
									<>
										<strong>No redexes yet</strong>Create a JavaScript redex to
										get started.
									</>
								}
							>
								<strong>No matching redexes</strong>
								<button class="link" type="button" onClick={() => setQuery("")}>
									Clear filter
								</button>
							</Show>
						</Show>
					</div>
				</Show>
			</div>
		</div>
	);
}

function RedexRow(props: { redex: Redex; sort: RedexSortKey }) {
	const nav = useNavigate();
	const params = useParams();
	const r = () => props.redex;
	const deploy = () => r().latest_deploy;
	const status = () => redexStatus(r());
	const href = () =>
		params.view_id
			? `/view/${params.view_id}/channel/${r().channel_id}/script/${r().id}`
			: `/channel/${r().channel_id}/script/${r().id}`;

	const showCreatedTime = () => props.sort === "created" || !deploy();
	const shownTimestamp = () =>
		showCreatedTime() ? r().created_at : deploy()!.created_at;
	const timeTitle = () => {
		const created = getDate(r().created_at).toLocaleString();
		const deployed = deploy()
			? getDate(deploy()!.created_at).toLocaleString()
			: undefined;
		return deployed
			? `Last deployed: ${deployed}\nCreated: ${created}`
			: `Created: ${created}`;
	};
	const httpCount = () => r().handlers.filter((h) => h.type === "Http").length;

	return (
		<div
			class="redex-row menu-redex"
			data-redex-id={r().id}
			data-channel-id={r().channel_id}
			data-view-id={params.view_id}
		>
			<div class="redex-info">
				<a
					class="redex-name nav"
					href={href()}
					onClick={(e) => {
						if (e.button || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey)
							return;
						e.preventDefault();
						nav(href());
					}}
				>
					{redexDisplayName(r())}
				</a>
				<Show when={deploy()?.metadata.description}>
					{(d) => (
						<span class="redex-desc" title={d()}>
							{d()}
						</span>
					)}
				</Show>
			</div>
			<div class="redex-meta">
				<Show when={r().handlers.length > 0}>
					<div class="redex-inputs">
						<For each={r().handlers}>
							{(input) => (
								<InputBadge redex={r()} input={input} httpCount={httpCount()} />
							)}
						</For>
					</div>
				</Show>
				<span class="redex-status" data-status={status()} title={timeTitle()}>
					<span class="redex-status-label">
						{REDEX_STATUS_LABELS[status()]}
					</span>
					<span class="redex-timestamp">
						{showCreatedTime() ? "created " : ""}
						<Time date={getDate(shownTimestamp())} />
					</span>
				</span>
			</div>
		</div>
	);
}

function InputBadge(props: {
	redex: Redex;
	input: Redex["handlers"][number];
	httpCount: number;
}) {
	const input = props.input;
	const label = () => input.label || input.id;
	if (input.type === "Http") {
		const url = useHttpUrl(() => props.redex.shortname);
		const customLabel = () => {
			const trimmed = label().trim();
			return trimmed && trimmed.toLowerCase() !== "http" ? trimmed : undefined;
		};
		const badgeText = () =>
			props.httpCount > 1 && customLabel()
				? `Open site · ${customLabel()}`
				: "Open site";
		const tooltip = (target?: string) =>
			target ? `${target} (${input.id})` : `Handler: ${input.id}`;

		return (
			<Show
				when={url()}
				fallback={
					<span class="redex-input" title={tooltip()}>
						<Icon src={icExternal1} color="currentColor" alt="" /> {badgeText()}
					</span>
				}
			>
				{(target) => (
					<a
						class="redex-input http"
						href={target()}
						target="_blank"
						rel="noreferrer"
						title={tooltip(target())}
					>
						<Icon src={icExternal1} color="currentColor" alt="" /> {badgeText()}
					</a>
				)}
			</Show>
		);
	}
	if (input.type !== "Manual")
		return <span class="redex-input">Event · {label()}</span>;
	const api = useApi();
	const [state, setState] = createSignal<
		"idle" | "sending" | "sent" | "failed"
	>("idle");
	const trigger = async () => {
		if (state() === "sending") return;
		setState("sending");
		try {
			await api.redexEvals.trigger(props.redex.id, {
				async: true,
				trigger_id: input.id,
			});
			setState("sent");
		} catch {
			setState("failed");
		}
	};
	return (
		<button
			class="redex-input manual"
			type="button"
			title={`Run ${input.id}`}
			onClick={trigger}
			disabled={state() === "sending"}
		>
			<Icon src={icPlay} color="currentColor" alt="Run" /> {label()}
			<span aria-live="polite">
				{
					{ idle: "", sending: "…", sent: " · Sent", failed: " · Failed" }[
						state()
					]
				}
			</span>
		</button>
	);
}
