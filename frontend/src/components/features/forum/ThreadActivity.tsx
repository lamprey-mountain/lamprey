import { createResource, For, Match, Switch } from "solid-js";
import { useMessages } from "@/api";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { renderTemplate } from "@/lib/render-template";
import { getDate } from "@/utils/general";
import { icQuestion, icX } from "@/utils/icons";
import { ChannelEvent, channelEventIcons } from "../chat/ChannelEvent";

export function ThreadActivity(props: { channel_id: string }) {
	const messages = useMessages();
	const ctx = useCtx();
	const { t } = ctx;
	const [activity, { refetch }] = createResource(
		() => props.channel_id,
		async (id) => (await messages.fetchActivity(id)).messages.slice().reverse(),
	);

	return (
		<aside
			class="forum2-activity modal-channel-topic"
			aria-label={t("thread_activity.title")}
		>
			<header class="header">
				<h3 class="channel-name">{t("thread_activity.title")}</h3>
				<div class="spacer" />
				<button
					type="button"
					class="icon-button"
					aria-label={t("thread_activity.close")}
					onClick={() => ctx.setActivityLogView(null)}
				>
					<Icon src={icX} color={null} />
				</button>
			</header>
			<Switch>
				<Match when={activity.loading}>
					<p class="dim">{t("loading")}</p>
				</Match>
				<Match when={activity.error}>
					<p>
						{renderTemplate(t("thread_activity.error"), {
							retry: (
								<button class="link" type="button" onClick={() => refetch()}>
									{t("thread_activity.retry")}
								</button>
							),
						})}
					</p>
				</Match>
				<Match when={activity()}>
					{(entries) => (
						<ul>
							<For
								each={entries()}
								fallback={<li class="dim">{t("thread_activity.empty")}</li>}
							>
								{(item) => (
									<li class="item">
										<Icon
											src={
												channelEventIcons[item.latest_version.type] ??
												icQuestion
											}
										/>
										<ChannelEvent
											message={item}
											room_id={item.room_id ?? undefined}
										/>
										<Time date={getDate(item.created_at)} format="short" />
									</li>
								)}
							</For>
						</ul>
					)}
				</Match>
			</Switch>
		</aside>
	);
}
