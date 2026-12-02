import type { Pagination, Session } from "sdk";
import { BaseService } from "../core/Service";

export type SessionListParams = {
	puppetId?: string;
	from?: string;
	limit?: number;
	dir?: "f" | "b";
};

export type SessionWithToken = Session & { token: string };

export class SessionsService extends BaseService<Session> {
	protected cacheName = "session";

	getKey(item: Session): string {
		return item.id;
	}

	async fetch(_id: string): Promise<Session> {
		// No endpoint to fetch a single session by ID currently
		throw new Error("Method not implemented.");
	}

	async list(params: SessionListParams = {}): Promise<Pagination<Session>> {
		const { data, error } = await this.client.http.GET("/api/v1/session", {
			headers: params.puppetId ? { "x-puppet-id": params.puppetId } : undefined,
			params: {
				query: {
					from: params.from,
					limit: params.limit ?? 100,
					dir: params.dir ?? "b",
				},
			},
		});
		if (error) throw error;
		return data as Pagination<Session>;
	}

	async update(
		session_id: string,
		body: { name: string | null },
	): Promise<Session | undefined> {
		const { data, error } = await this.client.http.PATCH(
			"/api/v1/session/{session_id}",
			{
				params: { path: { session_id } },
				body,
			},
		);
		if (error) throw error;
		if (data) this.upsert(data);
		return data;
	}

	async createForApp(
		app_id: string,
		name?: string | null,
	): Promise<SessionWithToken> {
		const { data, error } = await this.client.http.POST(
			"/api/v1/app/{app_id}/session",
			{
				params: { path: { app_id } },
				body: name ? { name } : {},
			},
		);
		if (error || !data) throw error ?? new Error("Failed to create session");
		return data as SessionWithToken;
	}

	async deleteSession(session_id: string) {
		const { error } = await this.client.http.DELETE(
			"/api/v1/session/{session_id}",
			{
				params: {
					path: {
						session_id,
					},
				},
			},
		);
		if (error) throw error;
		// If we delete the current session, we should probably log out?
		// But that logic might be handled by event listener or UI.
		// For now just remove from cache if we had it.
		this.delete(session_id);
	}
}
