import { type Room } from "sdk";
import type { VoidProps } from "solid-js";
import { AuditLogList } from "@/components/features/audit_log/AuditLogList";

export function AuditLog(props: VoidProps<{ room: Room }>) {
	return <AuditLogList scope="room" id={props.room.id} />;
}
