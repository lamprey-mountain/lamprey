import {
	createResource,
	createSignal,
	onCleanup,
	onMount,
} from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import {
	buildCreditsDiagnostics,
	Credits,
	type CreditsServerInfo,
} from "@/components/shared/Credits";
import { Title } from "@/components/shared/Title";
import { useModals } from "@/contexts/modal";
import { colors } from "@/lib/colors";
import { useConfig } from "@/lib/config";
import { icCheck, icCopy, icX as icClose } from "@/utils/icons";
import { Modal } from "./mod";

const AUTO_SCROLL_SPEED = 60;

const scrollKeys = new Set([
	"ArrowUp",
	"ArrowDown",
	"PageUp",
	"PageDown",
	"Home",
	"End",
	" ",
]);

export const ModalCredits = () => {
	const { t } = useCtx();
	const api = useApi();
	const config = useConfig();
	const [, modalCtl] = useModals();
	const [serverInfo] = createResource(async () => {
		try {
			const { data, error } = await api.client.http.GET(
				"/api/v1/server/@self",
			);
			if (error) return null;
			return (data as unknown as CreditsServerInfo | null) ?? null;
		} catch {
			return null;
		}
	});
	const [copied, setCopied] = createSignal(false);
	let copyButton: HTMLButtonElement | undefined;
	let copyTimer: number | undefined;

	onCleanup(() => {
		if (copyTimer !== undefined) clearTimeout(copyTimer);
	});

	const queryPermission = async (name: string) => {
		if (!navigator.permissions?.query) return "unknown";
		try {
			const status = await navigator.permissions.query({
				name,
			} as PermissionDescriptor);
			return status.state;
		} catch {
			if (name === "notifications" && typeof Notification !== "undefined") {
				return Notification.permission;
			}
			return "unknown";
		}
	};

	const copyDiagnostics = async () => {
		const [microphone, camera, notifications] = await Promise.all([
			queryPermission("microphone"),
			queryPermission("camera"),
			queryPermission("notifications"),
		]);
		const text = buildCreditsDiagnostics({
			serverInfo: serverInfo(),
			sessionId: api.session()?.id,
			config,
			permissions: { microphone, camera, notifications },
		});
		try {
			await navigator.clipboard.writeText(text);
			setCopied(true);
			if (copyTimer !== undefined) clearTimeout(copyTimer);
			copyTimer = window.setTimeout(() => setCopied(false), 2000);
		} catch (err) {
			console.error("Failed to copy diagnostics", err);
		}
	};

	onMount(() => {
		const container = copyButton?.parentElement?.querySelector<HTMLElement>(
			".inner",
		);
		if (!container) return;

		container.scrollTop = 0;

		let paused = false;
		let raf = 0;
		let last = performance.now();

		const pause = () => {
			if (paused) return;
			paused = true;
			cancelAnimationFrame(raf);
		};

		const onKeyDown = (e: KeyboardEvent) => {
			if (scrollKeys.has(e.key)) pause();
		};

		const onManualScroll = () => pause();

		container.addEventListener("wheel", onManualScroll, { passive: true });
		container.addEventListener("touchmove", onManualScroll, { passive: true });
		container.addEventListener("pointerdown", onManualScroll, {
			passive: true,
		});
		window.addEventListener("keydown", onKeyDown);

		const tick = (now: number) => {
			if (paused) return;
			const dt = now - last;
			last = now;

			const max = container.scrollHeight - container.clientHeight;
			if (container.scrollTop >= max) {
				pause();
				return;
			}

			container.scrollTop = Math.min(
				max,
				container.scrollTop + (AUTO_SCROLL_SPEED * dt) / 1000,
			);
			raf = requestAnimationFrame(tick);
		};

		raf = requestAnimationFrame(tick);

		onCleanup(() => {
			cancelAnimationFrame(raf);
			container.removeEventListener("wheel", onManualScroll);
			container.removeEventListener("touchmove", onManualScroll);
			container.removeEventListener("pointerdown", onManualScroll);
			window.removeEventListener("keydown", onKeyDown);
		});
	});

	return (
		<Modal
			class="modal-credits"
			overlay={
				<>
					<button
						type="button"
						class="button credits-action credits-back"
						title="back"
						aria-label="back"
						onClick={modalCtl.close}
					>
						<Icon src={icClose} color={colors.fg500} />
						<span class="dim">close</span>
					</button>
					<button
						ref={copyButton}
						type="button"
						class="button credits-action credits-copy"
						onClick={copyDiagnostics}
					>
						<Icon
							src={copied() ? icCheck : icCopy}
							color={colors.fg500}
						/>
						<span class="dim">
							{copied() ? "copied!" : "copy diagnostics"}
						</span>
					</button>
				</>
			}
		>
			<Title title={t("page.credits")} />
			<Credits
				backendRev={serverInfo()?.version?.rev}
				backendLoading={serverInfo.loading}
			/>
		</Modal>
	);
};
