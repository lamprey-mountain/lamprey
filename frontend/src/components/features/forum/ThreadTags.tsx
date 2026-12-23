import type { Tag } from "sdk";
import { For, Show } from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { Markdown } from "@/atoms/Markdown";
import { createTooltip } from "@/atoms/Tooltip";
import type { ChannelT } from "@/types";

export type ThreadTagsProps = {
	thread: ChannelT;
};

export const ThreadTags = (props: ThreadTagsProps) => {
	return <TagList channelId={props.thread.id} tags={props.thread.tags ?? []} />;
};

export function TagTooltip(props: { tag: Tag }) {
	return (
		<div class="tag-tooltip">
			<div>{props.tag.name}</div>
			<Show when={props.tag.description}>
				{(desc) => <Markdown class="dim" content={desc()} />}
			</Show>
		</div>
	);
}

export function TagList(props: { channelId: string; tags: string[] }) {
	const api = useApi();
	const { t } = useCtx();

	return (
		<ul class="thread-tags">
			<For each={props.tags}>
				{(tagId) => {
					const resource = api.tags.useTag(
						() => props.channelId,
						() => tagId,
					);
					const tag = () => (resource.error ? undefined : resource());
					const tip = createTooltip({
						tip: () => (
							<div>
								<Show
									when={tag()}
									fallback={
										resource.error ? t("thread_tags.deleted") : t("loading")
									}
								>
									{(tag) => <TagTooltip tag={tag()} />}
								</Show>
							</div>
						),
					});

					return (
						<li
							class="thread-tag"
							classList={{ colored: !!tag()?.color }}
							style={{ "--color": tag()?.color ?? undefined }}
							data-tag-id={tagId}
							ref={tip.content}
							onClick={(e) => {
								e.stopPropagation();
								// TODO: do something here, probably filter threads by tag
							}}
						>
							{tag()?.name ??
								(resource.error
									? t("thread_tags.deleted")
									: t("thread_tags.loading"))}
						</li>
					);
				}}
			</For>
		</ul>
	);
}
