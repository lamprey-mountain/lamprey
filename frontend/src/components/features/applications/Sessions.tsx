import { ReactiveMap } from "@solid-primitives/map";
import { createEffect, createSignal, Show } from "solid-js";
import { useApi } from "@/api";
import { useModals2 } from "@/contexts/modal";
import {
	SessionsList,
	type SessionsListControls,
} from "../sessions/SessionsList";
import type { ApplicationDraft } from "./context";

export const Sessions = (props: { draft: ApplicationDraft }) => {
	const api = useApi();
	const modals = useModals2();

	const isCreate = () => props.draft.state === "create";
	const appId = () =>
		props.draft.state === "create" ? undefined : props.draft.data.id;

	const [creating, setCreating] = createSignal(false);
	const createdTokens = new ReactiveMap<string, string>();
	let listControls: SessionsListControls | undefined;

	createEffect(() => {
		appId();
		createdTokens.clear();
	});

	const createSession = async () => {
		const id = appId();
		if (!id || creating()) return;
		setCreating(true);
		try {
			const { token, ...session } = await api.sessions.createForApp(id);
			createdTokens.set(session.id, token);
			listControls?.upsertSession(session);
		} catch (err) {
			console.error("failed to create session", err);
			modals.alert("failed to create session");
		} finally {
			setCreating(false);
		}
	};

	return (
		<div class="application-sessions">
			<SessionsList
				userId={appId()}
				puppetId={appId()}
				heading="h3"
				unavailableText="save the application to manage its sessions"
				onReady={(controls) => {
					listControls = controls;
				}}
				getToken={(id) => createdTokens.get(id)}
				onDismissToken={(id) => createdTokens.delete(id)}
				headerAction={
					<Show when={!isCreate()}>
						<button
							type="button"
							class="button primary"
							disabled={creating()}
							onClick={createSession}
						>
							create session
						</button>
					</Show>
				}
			/>
		</div>
	);
};
