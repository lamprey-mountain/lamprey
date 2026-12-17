import { ReactiveMap } from "@solid-primitives/map";
import type { EvalId, EvalLogEntry, PaginationResponse, RedexId } from "sdk";
import { BaseService } from "../core/Service";

export type StoredEvalLogEntry = EvalLogEntry & { eval_id: string };

export function makeLogCacheKey(evalId: string, lineId: number): string {
	return `${evalId}:${lineId}`;
}

export class RedexLogsService extends BaseService<StoredEvalLogEntry> {
	protected cacheName = "script_log";

	getKey(item: StoredEvalLogEntry): string {
		return makeLogCacheKey(item.eval_id, item.id);
	}

	protected override getDbKey(id: string): IDBValidKey {
		const sep = id.lastIndexOf(":");
		if (sep === -1) return id;
		return [id.slice(0, sep), Number(id.slice(sep + 1))];
	}

	private logsByEval = new ReactiveMap<string, number[]>();
	private _listed = new Set<string>();
	private _listPromises = new Map<string, Promise<void>>();

	private processLogs(evalId: string, items: EvalLogEntry[]) {
		const stored: StoredEvalLogEntry[] = items.map((item) => ({
			...item,
			eval_id: evalId,
		}));
		const lineIds = stored.map((item) => item.id);

		const existing = this.logsByEval.get(evalId) ?? [];
		const merged = Array.from(new Set([...existing, ...lineIds])).sort(
			(a, b) => a - b,
		);

		this.logsByEval.set(evalId, merged);
		this.upsertBulk(stored);
	}

	appendLog(eval_id: string, entry: EvalLogEntry) {
		this.processLogs(eval_id, [entry]);
	}

	async fetch(_id: string): Promise<StoredEvalLogEntry> {
		throw new Error("Use list() to fetch logs");
	}

	async list(
		redex_id: RedexId,
		eval_id: EvalId,
	): Promise<PaginationResponse<EvalLogEntry>> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}/eval/{eval_id}/log", {
				params: { path: { redex_id, eval_id } },
			}),
		);
		this.processLogs(eval_id, data.items);
		return data;
	}

	async ensureListed(redex_id: RedexId, eval_id: EvalId): Promise<void> {
		const key = `${redex_id}:${eval_id}`;
		if (this._listed.has(key)) return;

		const pending = this._listPromises.get(key);
		if (pending) return pending;

		const promise = this.list(redex_id, eval_id)
			.then(() => {
				this._listed.add(key);
			})
			.finally(() => {
				this._listPromises.delete(key);
			});
		this._listPromises.set(key, promise);
		return promise;
	}

	getLogsForEval(eval_id: string): EvalLogEntry[] {
		const lineIds = this.logsByEval.get(eval_id);
		if (!lineIds) return [];
		return lineIds
			.map((lineId) => this.cache.get(makeLogCacheKey(eval_id, lineId)))
			.filter((l): l is StoredEvalLogEntry => l != null);
	}

	override clear() {
		super.clear();
		this.logsByEval.clear();
		this._listed.clear();
		this._listPromises.clear();
	}
}
