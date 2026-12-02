import type { User } from "sdk";
import type { VoidProps } from "solid-js";
import { useApi } from "@/api";
import { SessionsList } from "../sessions/SessionsList";

export function Sessions(props: VoidProps<{ user: User }>) {
	const api = useApi();

	return (
		<div class="user-settings-sessions">
			<SessionsList
				userId={props.user.id}
				heading="h2"
				currentSessionId={api.session()?.id}
			/>
		</div>
	);
}
