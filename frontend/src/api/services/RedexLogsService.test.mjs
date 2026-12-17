import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import { createServer } from "vite";

const entry = (id, content) => ({
	id,
	created_at: "2026-01-01T00:00:00Z",
	level: "Info",
	source: "Script",
	content,
	attributes: {},
});

describe("RedexLogsService", () => {
	let server;
	let RedexLogsService;
	let makeLogCacheKey;

	before(async () => {
		server = await createServer({
			root: new URL("../../..", import.meta.url).pathname,
			server: { middlewareMode: true },
			appType: "custom",
			logLevel: "silent",
			plugins: [
				{
					name: "mock-sdk",
					enforce: "pre",
					resolveId(id) {
						if (id === "sdk") return "\0mock-sdk";
					},
					load(id) {
						if (id === "\0mock-sdk") {
							return "export async function retryWithBackoff(fn) { const res = await fn(); if (res.error) throw res.error; return res.data; }";
						}
					},
				},
			],
		});
		const mod = await server.ssrLoadModule(
			"/src/api/services/RedexLogsService.ts",
		);
		RedexLogsService = mod.RedexLogsService;
		makeLogCacheKey = mod.makeLogCacheKey;
	});

	after(async () => {
		await server?.close();
	});

	it("isolates cache entries across runs with identical line ids", async () => {
		const responses = {
			runA: [entry(1, "from A")],
			runB: [entry(1, "from B")],
		};
		const store = {
			client: {
				http: {
					GET: async (_url, { params }) => ({
						data: {
							items: responses[params.path.eval_id],
							has_more: false,
							total: responses[params.path.eval_id].length,
						},
						response: new Response(),
					}),
				},
			},
		};

		const svc = new RedexLogsService(store);
		await svc.list("redex1", "runA");
		await svc.list("redex1", "runB");

		assert.deepEqual(
			svc.getLogsForEval("runA").map((l) => l.content),
			["from A"],
		);
		assert.deepEqual(
			svc.getLogsForEval("runB").map((l) => l.content),
			["from B"],
		);

		// Switching A -> B -> refreshing A again with an appended line keeps both runs intact
		responses.runA = [entry(1, "from A"), entry(2, "from A line 2")];
		await svc.list("redex1", "runA");
		assert.deepEqual(
			svc.getLogsForEval("runA").map((l) => l.content),
			["from A", "from A line 2"],
		);
		assert.deepEqual(
			svc.getLogsForEval("runB").map((l) => l.content),
			["from B"],
		);

		// Live appendLog with colliding line id does not overwrite the other run
		svc.appendLog("runB", entry(2, "from B line 2"));
		assert.deepEqual(
			svc.getLogsForEval("runA").map((l) => l.content),
			["from A", "from A line 2"],
		);
		assert.deepEqual(
			svc.getLogsForEval("runB").map((l) => l.content),
			["from B", "from B line 2"],
		);

		// Stored entries carry eval_id and composite cache keys
		assert.equal(svc.cache.get(makeLogCacheKey("runA", 1))?.eval_id, "runA");
		assert.equal(svc.cache.get(makeLogCacheKey("runB", 1))?.eval_id, "runB");
	});

	it("orders multi-digit line ids numerically rather than lexicographically", () => {
		const svc = new RedexLogsService({ client: { http: {} } });
		svc.appendLog("runA", entry(10, "line 10"));
		svc.appendLog("runA", entry(2, "line 2"));
		svc.appendLog("runA", entry(1, "line 1"));
		svc.appendLog("runA", entry(0, "line 0"));
		svc.appendLog("runA", entry(11, "line 11"));

		assert.deepEqual(
			svc.getLogsForEval("runA").map((l) => l.id),
			[0, 1, 2, 10, 11],
		);
	});

	it("writes eval_id and id fields matching IndexedDB keyPath [eval_id, id]", async () => {
		const written = [];
		const fakeDb = {
			objectStoreNames: { contains: (name) => name === "script_log" },
			transaction: () => ({
				store: { put: (val) => written.push(val) },
				done: Promise.resolve(),
			}),
		};
		const svc = new RedexLogsService(
			{ client: { http: {} } },
			() => fakeDb,
		);
		svc.appendLog("runA", entry(1, "from A"));
		svc.appendLog("runB", entry(1, "from B"));
		await Promise.resolve();

		assert.deepEqual(
			written.map((w) => [w.eval_id, w.id, w.content]),
			[
				["runA", 1, "from A"],
				["runB", 1, "from B"],
			],
		);
	});
});
