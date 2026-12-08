import { ReactiveMap } from "@solid-primitives/map";
import type {
	Bookmark,
	BookmarkCreate,
	BookmarkFlush,
	BookmarkMerge,
	BookmarkPatch,
	BookmarkState,
	BookmarkSync,
	Change,
	ChangeDetail,
	ChangeListParams,
	DispatchRepo,
	DocumentContent,
	FileCreate,
	FilePatch,
	HistoryPagination,
	HistoryParams,
	Pagination,
	Repo,
	RepoFile,
	RepoPatch,
	Serdoc,
	UserWithRelationship,
} from "sdk";
import { batch, createResource, type Resource } from "solid-js";
import { PaginatedList } from "../core/PaginatedList";
import { BaseService } from "../core/Service";

export class RepoService extends BaseService<Repo> {
	protected cacheName = "";

	bookmarks = new ReactiveMap<string, Bookmark>();
	files = new ReactiveMap<string, RepoFile[]>();

	private bookmarkLists = new Map<string, PaginatedList>();
	private changeDetailCache = new Map<string, ChangeDetail>();
	private changeContentCache = new Map<string, DocumentContent>();

	getKey(item: Repo): string {
		return item.id;
	}

	async fetch(repo_id: string): Promise<Repo> {
		return await this.retryWithBackoff<Repo>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}", {
				params: {
					path: { repo_id },
				},
			}),
		);
	}

	async update(repo_id: string, patch: RepoPatch): Promise<Repo> {
		const data = await this.retryWithBackoff<Repo>(() =>
			this.client.http.PATCH("/api/v1/repo/{repo_id}", {
				params: {
					path: { repo_id },
				},
				body: patch,
			}),
		);
		this.upsert(data);
		return data;
	}

	private upsertBookmark(bookmark: Bookmark): void {
		this.bookmarks.set(bookmark.id, bookmark);
		const list = this.bookmarkLists.get(bookmark.repo_id);
		if (list) {
			list.prependId(bookmark.id);
		}
	}

	private removeBookmark(repo_id: string, bookmark_id: string): void {
		this.bookmarks.delete(bookmark_id);
		this.files.delete(bookmark_id);
		const list = this.bookmarkLists.get(repo_id);
		if (list) {
			list.removeId(bookmark_id);
		}
	}

	private async fetchBookmarkPage(
		repo_id: string,
		list: PaginatedList,
		cursor?: string,
	): Promise<void> {
		if (list.state.isLoading || !list.state.has_more) return;
		list.setLoading(true);

		try {
			const data = await this.retryWithBackoff<Pagination<Bookmark>>(() =>
				this.client.http.GET("/api/v1/repo/{repo_id}/bookmark", {
					params: {
						path: { repo_id },
						query: {
							state: ["Active", "Pinned"],
							dir: "f",
							limit: 100,
							from: cursor,
						},
					},
				}),
			);

			batch(() => {
				for (const bookmark of data.items) {
					this.bookmarks.set(bookmark.id, bookmark);
				}
			});

			const newIds = data.items.map((b) => b.id);
			list.appendPage(newIds, data.has_more, data.items.at(-1)?.id);
		} catch (e) {
			list.setError(e);
			throw e;
		}
	}

	useBookmarks(
		repo_id: () => string | undefined,
	): Resource<PaginatedList | undefined> {
		const [resource] = createResource(repo_id, async (id) => {
			if (!id) return undefined;

			let list = this.bookmarkLists.get(id);
			if (!list) {
				list = new PaginatedList();
				this.bookmarkLists.set(id, list);
			}

			if (list.state.ids.length === 0 && !list.state.isLoading) {
				await this.fetchBookmarkPage(id, list);
			}

			return list;
		});

		return resource;
	}

	async refreshBookmarks(repo_id: string): Promise<void> {
		let list = this.bookmarkLists.get(repo_id);
		if (!list) {
			list = new PaginatedList();
			this.bookmarkLists.set(repo_id, list);
		} else {
			list.clear();
		}
		await this.fetchBookmarkPage(repo_id, list);
	}

	async listBookmarks(
		repo_id: string,
		params?: {
			state?: BookmarkState[];
			from?: string;
			to?: string;
			dir?: "b" | "f";
			limit?: number;
		},
	): Promise<Pagination<Bookmark>> {
		const data = await this.retryWithBackoff<Pagination<Bookmark>>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}/bookmark", {
				params: {
					path: { repo_id },
					query: params,
				},
			}),
		);

		batch(() => {
			for (const bookmark of data.items) {
				this.bookmarks.set(bookmark.id, bookmark);
			}
		});

		return data;
	}

	async getBookmark(repo_id: string, bookmark_id: string): Promise<Bookmark> {
		const data = await this.retryWithBackoff<Bookmark>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}/bookmark/{bookmark_id}", {
				params: {
					path: { repo_id, bookmark_id },
				},
			}),
		);

		this.upsertBookmark(data);
		return data;
	}

	async createBookmark(
		repo_id: string,
		body: BookmarkCreate,
	): Promise<Bookmark> {
		const data = await this.retryWithBackoff<Bookmark>(() =>
			this.client.http.POST("/api/v1/repo/{repo_id}/bookmark", {
				params: {
					path: { repo_id },
				},
				body,
			}),
		);

		this.upsertBookmark(data);
		return data;
	}

	async updateBookmark(
		repo_id: string,
		bookmark_id: string,
		patch: BookmarkPatch,
	): Promise<Bookmark> {
		const data = await this.retryWithBackoff<Bookmark>(() =>
			this.client.http.PATCH("/api/v1/repo/{repo_id}/bookmark/{bookmark_id}", {
				params: {
					path: { repo_id, bookmark_id },
				},
				body: patch,
			}),
		);

		this.upsertBookmark(data);
		return data;
	}

	async deleteBookmark(repo_id: string, bookmark_id: string): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.DELETE("/api/v1/repo/{repo_id}/bookmark/{bookmark_id}", {
				params: {
					path: { repo_id, bookmark_id },
				},
			}),
		);

		this.removeBookmark(repo_id, bookmark_id);
	}

	async syncBookmark(
		repo_id: string,
		bookmark_id: string,
		body: BookmarkSync = {},
	): Promise<Change> {
		const change = await this.retryWithBackoff<Change>(() =>
			this.client.http.POST(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/sync",
				{
					params: {
						path: { repo_id, bookmark_id },
					},
					body,
				},
			),
		);

		const existing = this.bookmarks.get(bookmark_id);
		if (existing) {
			this.bookmarks.set(bookmark_id, { ...existing, head_id: change.id });
		}
		return change;
	}

	async mergeBookmark(
		repo_id: string,
		bookmark_id: string,
		body: BookmarkMerge = {},
	): Promise<Bookmark> {
		const data = await this.retryWithBackoff<Bookmark>(() =>
			this.client.http.POST(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/merge",
				{
					params: {
						path: { repo_id, bookmark_id },
					},
					body,
				},
			),
		);

		this.upsertBookmark(data);
		const targetId = body.target_bookmark_id ?? data.parent_id;
		if (targetId) {
			this.getBookmark(repo_id, targetId).catch(() => {});
		}
		return data;
	}

	async flushBookmark(
		repo_id: string,
		bookmark_id: string,
		body: BookmarkFlush = {},
	): Promise<Change> {
		const change = await this.retryWithBackoff<Change>(() =>
			this.client.http.POST(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/flush",
				{
					params: {
						path: { repo_id, bookmark_id },
					},
					body,
				},
			),
		);

		const existing = this.bookmarks.get(bookmark_id);
		if (existing) {
			this.bookmarks.set(bookmark_id, { ...existing, head_id: change.id });
		}
		return change;
	}

	async listFiles(repo_id: string, bookmark_id: string): Promise<RepoFile[]> {
		const data = await this.retryWithBackoff<RepoFile[]>(() =>
			this.client.http.GET(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/file",
				{
					params: {
						path: { repo_id, bookmark_id },
					},
				},
			),
		);

		this.files.set(bookmark_id, data);
		return data;
	}

	async createFile(
		repo_id: string,
		bookmark_id: string,
		body: FileCreate,
	): Promise<RepoFile> {
		const data = await this.retryWithBackoff<RepoFile>(() =>
			this.client.http.POST(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/file",
				{
					params: {
						path: { repo_id, bookmark_id },
					},
					body,
				},
			),
		);

		const existing = this.files.get(bookmark_id);
		if (existing) {
			this.files.set(bookmark_id, [...existing, data]);
		}
		return data;
	}

	async updateFile(
		repo_id: string,
		bookmark_id: string,
		file_id: string,
		patch: FilePatch,
	): Promise<RepoFile> {
		const data = await this.retryWithBackoff<RepoFile>(() =>
			this.client.http.PATCH(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/file/{file_id}",
				{
					params: {
						path: { repo_id, bookmark_id, file_id },
					},
					body: patch,
				},
			),
		);

		const existing = this.files.get(bookmark_id);
		if (existing) {
			this.files.set(
				bookmark_id,
				existing.map((f) => (f.id === data.id ? data : f)),
			);
		}
		return data;
	}

	async deleteFile(
		repo_id: string,
		bookmark_id: string,
		file_id: string,
	): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.DELETE(
				"/api/v1/repo/{repo_id}/bookmark/{bookmark_id}/file/{file_id}",
				{
					params: {
						path: { repo_id, bookmark_id, file_id },
					},
				},
			),
		);

		const existing = this.files.get(bookmark_id);
		if (existing) {
			this.files.set(
				bookmark_id,
				existing.filter((f) => f.id !== file_id),
			);
		}
	}

	async listChanges(
		repo_id: string,
		params?: ChangeListParams & {
			from?: string;
			to?: string;
			dir?: "b" | "f";
			limit?: number;
		},
	): Promise<Pagination<Change>> {
		return await this.retryWithBackoff<Pagination<Change>>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}/change", {
				params: {
					path: { repo_id },
					query: params,
				},
			}),
		);
	}

	async history(
		repo_id: string,
		params?: HistoryParams,
	): Promise<HistoryPagination> {
		const data = await this.retryWithBackoff<HistoryPagination>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}/history", {
				params: {
					path: { repo_id },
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

	async getChange(repo_id: string, change_id: string): Promise<ChangeDetail> {
		const cacheKey = `${repo_id}@${change_id}`;
		const cached = this.changeDetailCache.get(cacheKey);
		if (cached) return cached;

		const data = await this.retryWithBackoff<ChangeDetail>(() =>
			this.client.http.GET("/api/v1/repo/{repo_id}/change/{change_id}", {
				params: {
					path: { repo_id, change_id },
				},
			}),
		);

		this.changeDetailCache.set(cacheKey, data);
		return data;
	}

	async getChangeFileContent(
		repo_id: string,
		change_id: string,
		file_id: string,
	): Promise<DocumentContent | null> {
		const cacheKey = `${repo_id}@${change_id}@${file_id}`;
		const cached = this.changeContentCache.get(cacheKey);
		if (cached) return cached;

		try {
			const data = await this.retryWithBackoff<DocumentContent>(() =>
				this.client.http.GET(
					"/api/v1/repo/{repo_id}/change/{change_id}/file/{file_id}/content",
					{
						params: {
							path: { repo_id, change_id, file_id },
						},
					},
				),
			);
			this.changeContentCache.set(cacheKey, data);
			return data;
		} catch {
			return null;
		}
	}

	async getChangeProseContent(
		repo_id: string,
		change_id: string,
	): Promise<Serdoc | null> {
		try {
			const detail = await this.getChange(repo_id, change_id);
			const docFile = detail.files.find((f) => f.content.type === "Document");
			if (!docFile) {
				return { components: [] };
			}
			const content = await this.getChangeFileContent(
				repo_id,
				change_id,
				docFile.id,
			);
			if (!content) return null;
			if (content.type === "Prose") {
				return { components: content.components };
			}
			return { components: [] };
		} catch {
			return null;
		}
	}

	applyDispatch(dispatch: DispatchRepo): void {
		switch (dispatch.type) {
			case "RepoUpdate":
				this.upsert(dispatch.repo);
				break;
			case "BookmarkCreate":
			case "BookmarkUpdate":
				this.upsertBookmark(dispatch.bookmark);
				break;
			case "BookmarkDelete":
				this.removeBookmark(dispatch.repo_id, dispatch.bookmark_id);
				break;
			case "FileCreate": {
				const existing = this.files.get(dispatch.file.bookmark_id);
				if (existing) {
					this.files.set(dispatch.file.bookmark_id, [
						...existing.filter((f) => f.id !== dispatch.file.id),
						dispatch.file,
					]);
				}
				break;
			}
			case "FileUpdate": {
				const existing = this.files.get(dispatch.file.bookmark_id);
				if (existing) {
					this.files.set(
						dispatch.file.bookmark_id,
						existing.map((f) =>
							f.id === dispatch.file.id ? dispatch.file : f,
						),
					);
				}
				break;
			}
			case "FileDelete": {
				const existing = this.files.get(dispatch.bookmark_id);
				if (existing) {
					this.files.set(
						dispatch.bookmark_id,
						existing.filter((f) => f.id !== dispatch.file_id),
					);
				}
				break;
			}
			case "ChangeCreate":
				break;
		}
	}

	clear() {
		super.clear();
		this.bookmarks.clear();
		this.files.clear();
		for (const list of this.bookmarkLists.values()) {
			list.clear();
		}
		this.bookmarkLists.clear();
		this.changeDetailCache.clear();
		this.changeContentCache.clear();
	}
}
