import { For, Show } from "solid-js";
import { AnimatedText } from "@/atoms/AnimatedText";
import { useRovingTabindex } from "@/hooks/useRovingTabindex";
import { flags } from "@/lib/flags";

type Dependency = {
	name: string;
	version: string;
	url: string;
};

type Contributor = {
	name: string;
	contributions: number;
};

type CreditsProps = {
	backendRev?: string;
	backendLoading?: boolean;
};

export type CreditsServerInfo = {
	api_url?: string;
	cdn_url?: string;
	sync_url?: string;
	features?: {
		webtransport?: { sync_url?: string } | null;
	} | null;
	version?: {
		implementation?: string;
		version?: string;
		rev?: string;
	} | null;
};

type DiagnosticsInfo = {
	serverInfo?: CreditsServerInfo | null;
	sessionId?: string;
	config?: {
		api_url: string;
		cdn_url: string;
		myIspSucks?: boolean;
	};
	permissions?: {
		microphone: string;
		camera: string;
		notifications: string;
	};
};

// @ts-expect-error
const packageJson = __VITE_PACKAGE_JSON__;

// @ts-expect-error
const cargoDependencies = __VITE_CARGO_DEPENDENCIES__;

// @ts-expect-error
const gitCommit = __VITE_GIT_COMMIT__;

// @ts-expect-error
const contributors: Contributor[] = __VITE_GIT_CONTRIBUTORS__;

// @ts-expect-error
const gitDirty = __VITE_GIT_DIRTY__;

const shortCommit = gitCommit.slice(0, 7);

const jsDependencies: Dependency[] = Object.entries(
	packageJson.dependencies ?? {},
)
	.sort(([a], [b]) => a.localeCompare(b))
	.map(([name, version]) => ({
		name,
		version: String(version),
		url: `https://www.npmjs.com/package/${name}`,
	}));

const cargoDeps: Dependency[] = Object.entries(cargoDependencies ?? {})
	.sort(([a], [b]) => a.localeCompare(b))
	.map(([name, version]) => ({
		name,
		version: String(version),
		url: `https://crates.io/crates/${name}`,
	}));

const otherDependencies: Dependency[] = [
	{ name: "postgres", version: "16", url: "https://www.postgresql.org/" },
	{
		name: "twemoji (emoji-data)",
		version: "16.0.0",
		url: "https://github.com/iamcal/emoji-data",
	},
	{
		name: "nixpkgs",
		version: "26.11",
		url: "https://github.com/NixOS/nixpkgs",
	},
	{
		name: "microvm.nix",
		version: "unstable",
		url: "https://github.com/astro/microvm.nix",
	},
	{
		name: "crane",
		version: "master",
		url: "https://github.com/ipetkov/crane",
	},
	{
		name: "flake-utils",
		version: "main",
		url: "https://github.com/numtide/flake-utils",
	},
	{
		name: "onnxruntime",
		version: "1.27.1",
		url: "https://onnxruntime.ai/",
	},
	{
		name: "clamav",
		version: "1.5.4",
		url: "https://www.clamav.net/",
	},
	{
		name: "ffmpeg",
		version: "9.0.2",
		url: "https://ffmpeg.org/",
	},
	{
		name: "nodejs",
		version: "24.22.2",
		url: "https://nodejs.org/",
	},
	{ name: "pnpm", version: "12.9.0", url: "https://pnpm.io/" },
	{ name: "deno", version: "2.9.8", url: "https://deno.com/" },
];

const DependencySection = (props: {
	title: string;
	dependencies: Dependency[];
}) => {
	const roving = useRovingTabindex({
		ids: () => props.dependencies.map((dep) => dep.name),
	});

	return (
		<section class="credits-section">
			<h2>{props.title}</h2>
			<ul {...roving.containerProps}>
				<For each={props.dependencies}>
					{(dep) => (
						<li>
							<a
								href={dep.url}
								target="_blank"
								rel="noreferrer"
								data-roving-id={dep.name}
								tabIndex={roving.tabIndex(dep.name)}
							>
								<span>{dep.name}</span>
								<span class="dim">{dep.version}</span>
							</a>
						</li>
					)}
				</For>
			</ul>
		</section>
	);
};

export const buildCreditsDiagnostics = (info: DiagnosticsInfo) => {
	const server = info.serverInfo;
	const version = server?.version;
	const backend = [
		version?.implementation,
		version?.version,
		version?.rev,
	]
		.filter(Boolean)
		.join(" ");

	const apiUrl = server?.api_url ?? info.config?.api_url ?? "unknown";
	const cdnUrl = server?.cdn_url ?? info.config?.cdn_url ?? "unknown";
	const webtransportUrl = server?.features?.webtransport?.sync_url;
	const useWebtransport =
		flags.has("sync_webtransport") &&
		"WebTransport" in globalThis &&
		!info.config?.myIspSucks &&
		!!webtransportUrl;
	const compression =
		flags.has("sync_deflate") && "CompressionStream" in globalThis
			? "deflate"
			: undefined;
	const encoding = flags.has("msgpack") ? "msgpack" : "json";
	const syncUrl = useWebtransport
		? webtransportUrl!
		: (server?.sync_url ??
			`${apiUrl.replace(/\/$/, "")}/api/v1/sync`);
	const syncMeta = `${useWebtransport ? "webtransport" : "websocket"}; version=1${compression ? ` compression=${compression}` : ""} encoding=${encoding}`;

	const features = [
		["wasm", typeof WebAssembly !== "undefined"],
		["serviceworker", "serviceWorker" in navigator],
		["sharedworker", "SharedWorker" in globalThis],
		["webrtc", typeof RTCPeerConnection !== "undefined"],
		["indexeddb", typeof indexedDB !== "undefined"],
		["webtransport", "WebTransport" in globalThis],
		["compression", "CompressionStream" in globalThis],
		["webcrypto", typeof globalThis.crypto?.subtle !== "undefined"],
		["webauthn", typeof PublicKeyCredential !== "undefined"],
		["clipboard", !!navigator.clipboard],
		["notifications", typeof Notification !== "undefined"],
		["push", "PushManager" in globalThis],
		["mediadevices", !!navigator.mediaDevices?.getUserMedia],
		["screencapture", !!navigator.mediaDevices?.getDisplayMedia],
		["webaudio", typeof AudioContext !== "undefined"],
		["audioworklet", typeof AudioWorkletNode !== "undefined"],
		["speechsynthesis", typeof window.speechSynthesis !== "undefined"],
		["offscreencanvas", typeof OffscreenCanvas !== "undefined"],
		["webgl", typeof WebGLRenderingContext !== "undefined"],
		["intlsegmenter", typeof Intl.Segmenter !== "undefined"],
		["mediasession", "mediaSession" in navigator],
	]
		.filter(([, enabled]) => enabled)
		.map(([name]) => name)
		.join(" ");

	const permissions = info.permissions ?? {
		microphone: "unknown",
		camera: "unknown",
		notifications: "unknown",
	};

	return [
		`Orrey: ${packageJson.version} ${gitCommit}${gitDirty ? " (dirty)" : ""}`,
		`Kerosene: ${backend || "unknown"}`,
		`User Agent: ${navigator.userAgent}`,
		`Api Url: ${apiUrl} (api v1)`,
		`Cdn Url: ${cdnUrl}`,
		`Sync Url: ${syncUrl} (${syncMeta})`,
		`Features: ${features}`,
		`Permissions: microphone=${permissions.microphone} camera=${permissions.camera} notifications=${permissions.notifications}`,
		`Context: isSecureContext=${window.isSecureContext} crossOriginIsolated=${window.crossOriginIsolated}`,
		`Flags: ${[...flags].join(" ") || "(none)"}`,
		`Session: ${info.sessionId ?? "(no session!)"}`,
	].join("\n");
};

export const Credits = (props: CreditsProps) => {
	return (
		<>
			<header class="header chat-header">
				<h1>
					<AnimatedText>Credits</AnimatedText>
				</h1>
				<div class="credits-meta dim">
					{/* NOTE: version number may desync between ui and server
					 Version {packageJson.version} &bull; */}
					Orrey {" "}
					<a
						href={`https://git.celery.eu.org/lamprey/lamprey/commit/${gitCommit}`}
						target="_blank"
						rel="noreferrer"
					>
						{shortCommit}
						{gitDirty && "*"}
					</a>{" "}
					&bull; Kerosene {" "}
					<Show
						when={props.backendRev}
						fallback={props.backendLoading ? "..." : "unknown"}
					>
						{(rev) => (
							<a
								href={`https://git.celery.eu.org/lamprey/lamprey/commit/${rev()}`}
								target="_blank"
								rel="noreferrer"
							>
								{rev().slice(0, 7)}
							</a>
						)}
					</Show>
				</div>
				{gitDirty && <div class="dim">*dirty</div>}
			</header>
			<div class="credits-page">
				<DependencySection
					title="dependencies"
					dependencies={jsDependencies}
				/>
				<DependencySection
					title="cargo dependencies"
					dependencies={cargoDeps}
				/>
				<DependencySection
					title="other dependencies"
					dependencies={otherDependencies}
				/>
				<section class="credits-section">
					<h2>contributors</h2>
					<ul>
						<For each={contributors}>
							{(contributor) => (
								<li class="credits-contributor">
									<span>{contributor.name}</span>
									<span class="dim">{contributor.contributions}</span>
								</li>
							)}
						</For>
					</ul>
				</section>
				<div style="background:red;padding:8px">section</div>
				<div style="background:red;padding:8px">section</div>
				<div style="background:red;padding:8px">section</div>
			</div>
			<footer>Thank you for using Lamprey Mountain!</footer>
		</>
	);
};
