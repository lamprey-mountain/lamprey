import { execSync, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { parse } from "smol-toml";
import { defineConfig, searchForWorkspaceRoot } from "vite";
import solid from "vite-plugin-solid";
import pkg from "./package.json";
import { cellSize, cells, columns, rows } from "./src/assets/icons";

function checkIconSheet(pathname: string) {
	// The PNG IHDR starts with two big-endian u32 dimensions.
	const png = readFileSync(pathname);
	const width = png.readUInt32BE(16);
	const height = png.readUInt32BE(20);
	if (
		cells.some((row) => row.length !== columns) ||
		width !== columns * cellSize ||
		height !== rows * cellSize
	) {
		throw new Error(
			`icons.png (${width}x${height}) must match the ${columns}x${rows} grid of ${cellSize}px cells in icons.ts`,
		);
	}
}

const readEnv = (v: string) => {
	const val = process.env[v];
	if (val) {
		return val;
	} else {
		console.error(
			`Error: ${v} environment variable is required (are you using \`nix develop\`?)`,
		);
		process.exit(1);
	}
};

function getGitCommit() {
	if (process.env.VITE_GIT_SHA) {
		return process.env.VITE_GIT_SHA;
	}
	try {
		return execSync("git rev-parse HEAD").toString().trim();
	} catch {
		return "unknown";
	}
}

function getCargoDependencies() {
	const toml = readFileSync(path.resolve(__dirname, "../Cargo.toml"), "utf8");
	const parsed = parse(toml) as {
		workspace?: {
			dependencies?: Record<
				string,
				string | { version?: string; path?: string }
			>;
		};
	};

	const deps: Record<string, string> = {};
	for (const [name, value] of Object.entries(
		parsed.workspace?.dependencies ?? {},
	)) {
		deps[name] = typeof value === "string" ? value : (value.version ?? "");
	}

	return deps;
}

function getContributors() {
	try {
		return execSync("git shortlog -sn HEAD")
			.toString()
			.split("\n")
			.map((line) => line.trim())
			.filter(Boolean)
			.flatMap((line) => {
				const match = line.match(/^(\d+)\s+(.+)$/);
				return match
					? [{ name: match[2], contributions: Number(match[1]) }]
					: [];
			});
	} catch {
		return [];
	}
}

function isGitDirty() {
	if (process.env.VITE_GIT_DIRTY !== undefined) {
		return process.env.VITE_GIT_DIRTY === "true";
	}
	try {
		return spawnSync("git diff-index --quiet HEAD --").status !== 0;
	} catch {
		return false;
	}
}

// https://vite.dev/config/
export default defineConfig({
	resolve: {
		alias: {
			"@": path.resolve(__dirname, "./src"),
		},
	},
	define: {
		__VITE_PACKAGE_JSON__: pkg,
		__VITE_CARGO_DEPENDENCIES__: getCargoDependencies(),
		__VITE_GIT_COMMIT__: JSON.stringify(getGitCommit()),
		__VITE_GIT_CONTRIBUTORS__: getContributors(),
		__VITE_GIT_DIRTY__: isGitDirty(),
	},
	plugins: [
		solid(),
		{
			name: "check-icon-sheet",
			buildStart() {
				checkIconSheet(path.resolve(__dirname, "src/assets/icons.png"));
			},
			handleHotUpdate({ file }) {
				if (file.endsWith("/src/assets/icons.png")) checkIconSheet(file);
			},
		},
		{
			name: "sw-manifest",
			generateBundle(_, bundle) {
				const assets = Object.values(bundle)
					.filter((chunk) => chunk.type === "chunk" || chunk.type === "asset")
					.filter((chunk) => !chunk.fileName.endsWith(".map"))
					.map((chunk) => "/" + chunk.fileName);

				for (const chunk of Object.values(bundle)) {
					if (chunk.type === "chunk" && chunk.facadeModuleId?.includes("sw.")) {
						chunk.code = chunk.code.replace(
							"__PRECACHE_MANIFEST__",
							JSON.stringify(assets),
						);
					}
				}
			},
		},
	],
	server: {
		watch: {
			// watching seems broken on my machine unfortunately
			usePolling: true,
		},
		fs: {
			allow: [searchForWorkspaceRoot(process.cwd())],
		},
	},
	build: {
		sourcemap: true,
		rollupOptions: {
			input: {
				app: "./index.html",
				sw: "./sw.ts",
			},
			output: {
				entryFileNames: (info) => {
					if (info.name === "sw") return "[name].js";
					return "assets/js/[name]-[hash].js";
				},
			},
		},
	},
	css: {
		preprocessorOptions: {
			scss: {
				api: "modern-compiler",
			},
		},
	},
	optimizeDeps: {
		exclude: ["@lamprey/emoji", "@lamprey/markdown"],
		// imported from a worker, which the dep scanner doesn't crawl
		include: ["zxcvbn"],
	},
});
