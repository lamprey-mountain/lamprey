import type { Channel } from "sdk";
import { Show, type VoidProps } from "solid-js";
import { useCtx } from "@/app/context";
import { AuditLogList } from "@/components/features/audit_log/AuditLogList";

export function AuditLog(props: VoidProps<{ channel: Channel }>) {
	const { t } = useCtx();
	return (
		<Show
			when={props.channel.room_id}
			fallback={<p class="dim">{t("audit_log.channel_unavailable")}</p>}
		>
			{(id) => (
				<AuditLogList scope="channel" id={id()} channelId={props.channel.id} />
			)}
		</Show>
	);
}
