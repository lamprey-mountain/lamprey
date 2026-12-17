import type {
	Eval,
	EvalCreateManual,
	EvalId,
	PaginationResponse,
	RedexId,
} from "sdk";
import { BaseService } from "../core/Service";

export class RedexEvalsService extends BaseService<Eval> {
	protected cacheName = "script_run";
	private _listed = new Set<string>();
	private _listPromises = new Map<string, Promise<void>>();

	getKey(item: Eval): string {
		return item.id;
	}

	protected override getCacheKey(id: string): string {
		const parts = id.split(":");
		return parts[1] ?? id;
	}

	async fetch(id: string): Promise<Eval> {
		// id is expected to be "redex_id:eval_id"
		const [redex_id, eval_id] = id.split(":");
		if (!redex_id || !eval_id) {
			throw new Error("Invalid run fetch ID, expected redex_id:eval_id");
		}

		return await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}/eval/{eval_id}", {
				params: { path: { redex_id, eval_id } },
			}),
		);
	}

	// PERF: don't refetch if we already have a list
	async list(redex_id: RedexId): Promise<PaginationResponse<Eval>> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}/eval", {
				params: {
					path: { redex_id },
					query: { limit: 32, dir: "b" },
				},
			}),
		);
		this.upsertBulk(data.items);
		return data;
	}

	async ensureListed(redex_id: RedexId): Promise<void> {
		if (this._listed.has(redex_id)) return;

		const pending = this._listPromises.get(redex_id);
		if (pending) return pending;

		const promise = this.list(redex_id)
			.then(() => {
				this._listed.add(redex_id);
			})
			.finally(() => {
				this._listPromises.delete(redex_id);
			});
		this._listPromises.set(redex_id, promise);
		return promise;
	}

	async trigger(redex_id: RedexId, create: EvalCreateManual): Promise<Eval> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.POST("/api/v1/redex/{redex_id}/trigger", {
				params: { path: { redex_id } },
				body: create,
			}),
		);

		// the eval may start or finish before the trigger request resolves,
		// so don't regress a newer snapshot back to the creation-time snapshot
		const existing = this.cache.get(data.id);
		const isRegressing =
			existing &&
			(existing.result != null ||
				(existing.started_at != null &&
					data.started_at == null &&
					data.result == null));
		if (!isRegressing) {
			this.upsert(data);
		}

		return data;
	}

	override clear() {
		super.clear();
		this._listed.clear();
		this._listPromises.clear();
	}

	async stop(redex_id: RedexId, eval_id: EvalId): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.POST("/api/v1/redex/{redex_id}/eval/{eval_id}/stop", {
				params: { path: { redex_id, eval_id } },
			}),
		);
	}
}
