import { type User } from "sdk";
import type { VoidProps } from "solid-js";
import { AuditLogList } from "@/components/features/audit_log/AuditLogList";

export function AuditLog(props: VoidProps<{ user: User }>) {
	return <AuditLogList scope="user" id={props.user.id} />;
}
