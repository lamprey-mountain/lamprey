import type {
	Document as ApiDocument,
	DocumentContent,
	DocumentContentPut,
	HistoryPagination,
	HistoryParams,
	Serdoc,
	UserWithRelationship,
	WikiGraph,
	WikiGraphQuery,
} from "sdk";
import { BaseService } from "../core/Service";

export type RevisionContent = Serdoc;

export class DocumentsService extends BaseService<ApiDocument> {
	protected cacheName = "";

	getKey(item: ApiDocument): string {
		return item.id;
	}

	async fetch(document_id: string): Promise<ApiDocument> {
		return await this.retryWithBackoff<ApiDocument>(() =>
			this.client.http.GET("/api/v1/document/{document_id}", {
				params: {
					path: { document_id },
				},
			}),
		);
	}

	async getCrdt(document_id: string, sv?: string): Promise<ArrayBuffer> {
		return await this.retryWithBackoff<ArrayBuffer>(() =>
			this.client.http.GET("/api/v1/document/{document_id}/crdt", {
				params: {
					path: { document_id },
					query: sv ? { sv } : undefined,
				},
				parseAs: "arrayBuffer",
			}),
		);
	}

	async applyCrdt(
		document_id: string,
		update: Uint8Array | ArrayBuffer,
	): Promise<void> {
		const body =
			update instanceof Uint8Array
				? (update.buffer.slice(
						update.byteOffset,
						update.byteOffset + update.byteLength,
					) as ArrayBuffer)
				: update;
		await this.retryWithBackoff(() =>
			this.client.http.PATCH("/api/v1/document/{document_id}/crdt", {
				params: {
					path: { document_id },
				},
				// biome-ignore lint/suspicious/noExplicitAny: binary body for openapi-fetch
				body: body as any,
				bodySerializer: (b) => b as BodyInit,
				headers: {
					"content-type": "application/octet-stream",
				},
			}),
		);
	}

	async getContent(document_id: string): Promise<DocumentContent> {
		return await this.retryWithBackoff<DocumentContent>(() =>
			this.client.http.GET("/api/v1/document/{document_id}/content", {
				params: {
					path: { document_id },
				},
			}),
		);
	}

	async putContent(
		document_id: string,
		content: DocumentContentPut,
	): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.PUT("/api/v1/document/{document_id}/content", {
				params: {
					path: { document_id },
				},
				body: content,
			}),
		);
	}

	async attachMedia(document_id: string, media_id: string): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.POST("/api/v1/document/{document_id}/media", {
				params: {
					path: { document_id },
				},
				body: { media_id },
			}),
		);
	}

	async wikiHistory(
		channel_id: string,
		params?: HistoryParams,
	): Promise<HistoryPagination> {
		const data = await this.retryWithBackoff<HistoryPagination>(() =>
			this.client.http.GET("/api/v1/wiki/{channel_id}/history", {
				params: {
					path: { channel_id },
					query: params,
				},
			}),
		);

		for (const user of data.users) {
			const userWithRelationship: UserWithRelationship = {
				...user,
				relationship: {
					note: null,
					relation: null,
					petname: null,
					until: null,
				},
			};
			this.store.users.cache.set(user.id, userWithRelationship);
		}

		for (const member of data.room_members) {
			this.store.roomMembers.upsert(member);
		}

		for (const member of data.thread_members) {
			this.store.threadMembers.upsert(member);
		}

		return data;
	}

	async wikiGraph(
		channel_id: string,
		params: WikiGraphQuery = { limit: 100 },
	): Promise<WikiGraph> {
		return await this.retryWithBackoff<WikiGraph>(() =>
			this.client.http.GET("/api/v1/wiki/{channel_id}/graph", {
				params: {
					path: { channel_id },
					query: params,
				},
			}),
		);
	}
}
