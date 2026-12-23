import type { Message, MessageVersion } from "sdk";
import { Show } from "solid-js";
import { useCtx } from "@/app/context";
import { ChannelMention } from "@/atoms/Markdown";
import { useMessageTabbable } from "@/contexts/message-focus";
import { useNavigate } from "@/contexts/router";
import { renderTemplate } from "@/lib/render-template";
import type { Sprite } from "@/lib/sprites";
import {
	icChannelMove,
	icEdit,
	icInbox,
	icMemberAdd,
	icMemberRemove,
	icMergeFull,
	icPin,
	icThread,
} from "@/utils/icons";
import { UserDisplayName } from "../../shared/User";
import { TagList } from "../forum/ThreadTags";

export const channelEventIcons: Partial<
	Record<MessageVersion["type"], Sprite>
> = {
	MemberAdd: icMemberAdd,
	MemberRemove: icMemberRemove,
	MessagePinned: icPin,
	ChannelRename: icEdit,
	ChannelIcon: icEdit,
	ChannelMoved: icChannelMove,
	ChannelPingback: icInbox,
	ChannelTagged: icEdit,
	ThreadCreated: icThread,
	DocumentTag: icPin,
	DocumentMerged: icMergeFull,
};

// Keep event content independent of the chat toolbar and message layout.
export function ChannelEvent(props: {
	message: Message;
	room_id?: string;
	inChat?: boolean;
}) {
	const ctx = useCtx();
	const { t } = ctx;
	const navigate = useNavigate();
	const tabbable = useMessageTabbable();
	const user = (id: string) => (
		<span class="author">
			<UserDisplayName
				user_id={id}
				room_id={props.room_id}
				onClick
				tabIndex={tabbable() ? 0 : -1}
			/>
		</span>
	);
	const channel = (id?: string | null) =>
		id ? (
			<ChannelMention id={id} />
		) : (
			<em class="dim">{t("message_content.no_parent")}</em>
		);
	const tags = (ids: string[]) => (
		<TagList channelId={props.message.channel_id} tags={ids} />
	);
	const content = () => {
		const v = props.message.latest_version;
		const author = user(props.message.author_id);
		switch (v.type) {
			case "MemberAdd":
			case "MemberRemove":
				return renderTemplate(
					t(
						v.type === "MemberAdd"
							? "message_content.member_add"
							: "message_content.member_remove",
					),
					{ author, target: user(v.target_user_id) },
				);
			case "MessagePinned":
				return renderTemplate(t("message_content.message_pinned"), {
					author,
					link: (
						<button
							type="button"
							class="link"
							tabIndex={tabbable() ? 0 : -1}
							onClick={(e) => {
								e.stopPropagation();
								ctx.setActivityLogView(null);
								navigate(
									`/channel/${props.message.channel_id}/message/${v.pinned_message_id}`,
								);
							}}
						>
							{t("message_content.a_message")}
						</button>
					),
				});
			case "ChannelRename":
				return renderTemplate(t("message_content.channel_rename"), {
					author,
					name_new: <b>{v.name_new ?? t("message_content.automatic_name")}</b>,
				});
			case "ChannelIcon":
				return renderTemplate(t("message_content.channel_icon"), { author });
			case "ChannelPingback":
				return renderTemplate(t("message_content.channel_pingback"), {
					author,
					origin: channel(v.source_channel_id),
				});
			case "ChannelMoved":
				return renderTemplate(t("message_content.channel_moved"), {
					author,
					move: (
						<span class="channel-move">
							{renderTemplate(t("message_content.channel_move"), {
								origin: channel(v.parent_id_old),
								destination: channel(v.parent_id_new),
							})}
						</span>
					),
				});
			case "ChannelTagged":
				return (
					<>
						{renderTemplate(t("message_content.channel_tagged"), { author })}
						<Show when={v.tags_added.length}>
							<div class="channel-tag-change">
								{renderTemplate(t("message_content.tags_added"), {
									tags: tags(v.tags_added),
								})}
							</div>
						</Show>
						<Show when={v.tags_removed.length}>
							<div class="channel-tag-change removed">
								{renderTemplate(t("message_content.tags_removed"), {
									tags: tags(v.tags_removed),
								})}
							</div>
						</Show>
					</>
				);
			case "ThreadCreated":
				return renderTemplate(t("message_content.thread_created"), {
					author,
					link: v.thread_id ? (
						channel(v.thread_id)
					) : (
						<em>{t("message_content.unknown_thread")}</em>
					),
					view_all: props.inChat && (
						<button
							type="button"
							class="link"
							tabIndex={tabbable() ? 0 : -1}
							onClick={(e) => {
								if (ctx.threadsView()) return;
								e.stopPropagation();
								const ref = ctx.headerThreadsButtonRef() ?? e.currentTarget;
								ctx.setThreadsView({
									channel_id: props.message.channel_id,
									ref,
								});
							}}
						>
							{t("message_content.view_all_threads")}
						</button>
					),
				});
			case "DocumentTag":
				return renderTemplate(t("message_content.document_tag"), {
					author,
					name: (
						<b>{v.bookmark.name ?? v.bookmark.auto_name ?? v.bookmark.id}</b>
					),
				});
			case "DocumentMerged":
				return renderTemplate(t("message_content.document_merged"), { author });
			default:
				return t("message_content.unknown_event", { type: v.type });
		}
	};
	return (
		<div
			class="body markdown channel-event"
			classList={{ local: props.message.is_local }}
		>
			{content()}
		</div>
	);
}
