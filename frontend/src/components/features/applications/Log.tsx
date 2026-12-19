import { Show } from "solid-js";
import { useCtx } from "@/app/context";
import { AuditLogList } from "@/components/features/audit_log/AuditLogList";
import type { ApplicationDraft } from "./context";

export const Log = (props: { draft: ApplicationDraft }) => {
	const { t } = useCtx();
	const appId = () =>
		props.draft.state === "create" ? undefined : props.draft.data.id;
	return (
		<Show
			when={appId()}
			fallback={<p class="dim">{t("audit_log.save_first")}</p>}
		>
			{(id) => <AuditLogList scope="application" id={id()} />}
		</Show>
	);
};
