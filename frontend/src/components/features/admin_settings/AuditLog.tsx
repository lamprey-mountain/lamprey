import { SERVER_ROOM_ID, type Room } from "sdk";
import type { VoidProps } from "solid-js";
import { AuditLogList } from "@/components/features/audit_log/AuditLogList";

export function AuditLog(_props: VoidProps<{ room: Room }>) {
	return <AuditLogList scope="server" id={SERVER_ROOM_ID} />;
}
