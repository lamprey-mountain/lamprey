import { ReactiveMap } from "@solid-primitives/map";
import type {
	Deploy,
	DeployCreate,
	PaginationResponse,
	Redex,
	RedexCreate,
	RedexUpdate,
} from "sdk";
import { BaseService } from "../core/Service";

export class RedexesService extends BaseService<Redex> {
	protected cacheName = "script";
	deploys: ReactiveMap<string, Deploy> = new ReactiveMap();

	getKey(item: Redex): string {
		return item.id;
	}

	protected override getCacheKey(id: string): string {
		return id.split(":")[1] ?? id;
	}

	protected override afterUpsert(item: Redex): void {
		const latest = item.latest_deploy;
		if (latest) {
			this.deploys.set(latest.id, latest);
			for (const [deployId, deploy] of this.deploys.entries()) {
				if (deploy.redex_id !== item.id || deployId === latest.id) continue;
				const cmp = deploy.created_at.localeCompare(latest.created_at);
				if (cmp > 0 || (cmp === 0 && deployId > latest.id)) {
					this.deploys.delete(deployId);
				}
			}
		} else {
			for (const [deployId, deploy] of this.deploys.entries()) {
				if (deploy.redex_id === item.id) {
					this.deploys.delete(deployId);
				}
			}
		}
	}

	upsertDeploy(deploy: Deploy) {
		this.deploys.set(deploy.id, deploy);
	}

	removeDeploy(deploy_id: string, redex_id?: string) {
		const targetRedexId = redex_id ?? this.deploys.get(deploy_id)?.redex_id;
		this.deploys.delete(deploy_id);
		if (!targetRedexId) return;
		const existing = this.cache.get(targetRedexId);
		if (existing?.latest_deploy?.id === deploy_id) {
			const remaining = this.getDeploysForRedex(targetRedexId);
			this.upsert({ ...existing, latest_deploy: remaining[0] ?? null });
		}
	}

	getDeploysForRedex(redex_id: string): Deploy[] {
		const list: Deploy[] = [];
		for (const deploy of this.deploys.values()) {
			if (deploy.redex_id === redex_id && !deploy.deleted_at) {
				list.push(deploy);
			}
		}
		return list.sort(
			(a, b) =>
				b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id),
		);
	}

	getLatestValidDeploy(redex_id: string): Deploy | undefined {
		return this.getDeploysForRedex(redex_id).find(
			(d) => d.status.type === "Valid",
		);
	}

	async fetch(id: string): Promise<Redex> {
		const redex_id = id.includes(":") ? id.split(":")[1]! : id;
		return await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}", {
				params: { path: { redex_id } },
			}),
		);
	}

	async list(channel_id: string): Promise<PaginationResponse<Redex>> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/channel/{channel_id}/redex", {
				params: { path: { channel_id }, query: { limit: 1024 } },
			}),
		);
		this.upsertBulk(data.items);
		return data;
	}

	async create(channel_id: string, script: RedexCreate): Promise<Redex> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.POST("/api/v1/channel/{channel_id}/redex", {
				params: { path: { channel_id } },
				body: script,
			}),
		);
		this.upsert(data);
		return data;
	}

	async update(redex_id: string, body: RedexUpdate): Promise<Redex> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.PATCH("/api/v1/redex/{redex_id}", {
				params: { path: { redex_id } },
				body,
			}),
		);
		this.upsert(data);
		return data;
	}

	async delete(redex_id: string): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.DELETE("/api/v1/redex/{redex_id}", {
				params: { path: { redex_id } },
			}),
		);
		this.cache.delete(redex_id);
	}

	async deploy(redex_id: string, body: DeployCreate = {}): Promise<Deploy> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.POST("/api/v1/redex/{redex_id}/deploy", {
				params: { path: { redex_id } },
				body,
			}),
		);
		this.upsertDeploy(data);
		const existing = this.cache.get(redex_id);
		if (existing) {
			this.upsert({ ...existing, latest_deploy: data });
		}
		return data;
	}

	async listDeploys(redex_id: string): Promise<PaginationResponse<Deploy>> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}/deploy", {
				params: { path: { redex_id }, query: { limit: 100, dir: "b" } },
			}),
		);
		for (const item of data.items) {
			this.upsertDeploy(item);
		}
		return data;
	}

	async getDeploy(redex_id: string, deploy_id: string): Promise<Deploy> {
		const data = await this.retryWithBackoff(() =>
			this.client.http.GET("/api/v1/redex/{redex_id}/deploy/{deploy_id}", {
				params: { path: { redex_id, deploy_id } },
			}),
		);
		this.upsertDeploy(data);
		return data;
	}

	async deleteDeploy(
		redex_id: string,
		deploy_id: string,
		force?: boolean,
	): Promise<void> {
		await this.retryWithBackoff(() =>
			this.client.http.DELETE("/api/v1/redex/{redex_id}/deploy/{deploy_id}", {
				params: {
					path: { redex_id, deploy_id },
					...(force !== undefined ? { query: { force } } : {}),
				},
			}),
		);
		this.removeDeploy(deploy_id, redex_id);
	}

	override clear() {
		super.clear();
		this.deploys.clear();
	}
}
