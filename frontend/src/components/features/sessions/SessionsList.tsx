import { ReactiveMap } from "@solid-primitives/map";
import { debounce } from "@solid-primitives/scheduled";
import { getTimestampFromUUID, type Session } from "sdk";
import {
	batch,
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSXElement,
	Match,
	onCleanup,
	Show,
	Switch,
} from "solid-js";
import { Dynamic } from "solid-js/web";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time";
import { createTooltip } from "@/atoms/Tooltip";
import { useModals2 } from "@/contexts/modal";
import { Copyable2, getDate } from "@/utils/general";
import { icCheck, icCopy, icDelete, icX } from "@/utils/icons";

export type SessionsListControls = {
	upsertSession: (session: Session) => void;
	removeSession: (sessionId: string) => void;
	refetch: () => Promise<void>;
};

export type SessionsListProps = {
	userId?: string;
	puppetId?: string;
	heading?: "h2" | "h3";
	currentSessionId?: string;
	headerAction?: JSXElement;
	getToken?: (sessionId: string) => string | undefined;
	onDismissToken?: (sessionId: string) => void;
	unavailableText?: string;
	onReady?: (controls: SessionsListControls) => void;
};

type SessionItemProps = {
	session: Session;
	isCurrent: boolean;
	token?: string;
	onDismissToken?: (sessionId: string) => void;
	onRename: (sessionId: string, name: string | null) => Promise<void>;
	onRevoke: (session: Session) => void;
};

export function SessionsList(props: SessionsListProps) {
	const api = useApi();
	const modals = useModals2();

	const sessionMap = new ReactiveMap<string, Session>();
	const [total, setTotal] = createSignal<number | undefined>(undefined);
	const [cursor, setCursor] = createSignal<string | undefined>(undefined);
	const [hasMore, setHasMore] = createSignal(false);
	const [loading, setLoading] = createSignal(false);
	const [loadingMore, setLoadingMore] = createSignal(false);
	const [error, setError] = createSignal<unknown>(undefined);

	let requestSeq = 0;

	const upsertSession = (session: Session) => {
		const existed = sessionMap.has(session.id);
		batch(() => {
			sessionMap.set(session.id, session);
			if (!existed) {
				setTotal((t) => (t !== undefined ? t + 1 : 1));
			}
		});
	};

	const removeSession = (sessionId: string) => {
		if (!sessionMap.has(sessionId)) return;
		batch(() => {
			sessionMap.delete(sessionId);
			setTotal((t) => (t !== undefined ? Math.max(0, t - 1) : 0));
		});
		props.onDismissToken?.(sessionId);
	};

	const loadInitial = async (
		userId: string | undefined,
		puppetId: string | undefined,
	) => {
		const seq = ++requestSeq;
		if (!userId) {
			batch(() => {
				sessionMap.clear();
				setTotal(undefined);
				setCursor(undefined);
				setHasMore(false);
				setLoading(false);
				setLoadingMore(false);
				setError(undefined);
			});
			return;
		}

		batch(() => {
			sessionMap.clear();
			setTotal(undefined);
			setCursor(undefined);
			setHasMore(false);
			setLoading(true);
			setLoadingMore(false);
			setError(undefined);
		});

		try {
			const data = await api.sessions.list({
				puppetId,
				limit: 100,
				dir: "b",
			});
			if (seq !== requestSeq) return;
			batch(() => {
				sessionMap.clear();
				for (const item of data.items) {
					sessionMap.set(item.id, item);
				}
				setTotal(data.total);
				setCursor(data.cursor ?? undefined);
				setHasMore(data.has_more);
				setLoading(false);
			});
		} catch (err) {
			if (seq !== requestSeq) return;
			console.error("failed to load sessions", err);
			batch(() => {
				setError(err);
				setLoading(false);
			});
		}
	};

	const loadMore = async () => {
		if (!props.userId || !hasMore() || loadingMore() || loading()) return;
		const seq = requestSeq;
		setLoadingMore(true);
		try {
			const data = await api.sessions.list({
				puppetId: props.puppetId,
				from: cursor(),
				limit: 100,
				dir: "b",
			});
			if (seq !== requestSeq) return;
			batch(() => {
				for (const item of data.items) {
					sessionMap.set(item.id, item);
				}
				setTotal(data.total);
				setCursor(data.cursor ?? undefined);
				setHasMore(data.has_more);
				setLoadingMore(false);
			});
		} catch (err) {
			if (seq !== requestSeq) return;
			console.error("failed to load more sessions", err);
			setLoadingMore(false);
		}
	};

	createEffect(() => {
		loadInitial(props.userId, props.puppetId);
	});

	props.onReady?.({
		upsertSession,
		removeSession,
		refetch: () => loadInitial(props.userId, props.puppetId),
	});

	const unsub = api.events.on("sync", ([msg]) => {
		const uid = props.userId;
		if (!uid) return;

		if (msg.type === "SessionCreate") {
			const s = msg.session;
			if (s.status !== "Unauthorized" && sessionUserId(s) === uid) {
				upsertSession(s);
			}
		} else if (msg.type === "SessionUpdate") {
			const s = msg.session;
			if (sessionUserId(s) === uid) {
				upsertSession(s);
			}
		} else if (msg.type === "SessionDelete") {
			removeSession(msg.id);
		} else if (msg.type === "SessionDeleteAll") {
			if (msg.user_id === uid) {
				batch(() => {
					sessionMap.clear();
					setTotal(0);
					setHasMore(false);
				});
			}
		}
	});
	onCleanup(unsub);

	const renameSession = async (sessionId: string, name: string | null) => {
		const updated = await api.sessions.update(sessionId, { name });
		if (updated) {
			upsertSession(updated);
		} else {
			const existing = sessionMap.get(sessionId);
			if (existing) {
				upsertSession({ ...existing, name });
			}
		}
	};

	const revokeSession = async (session: Session) => {
		const isCurrent = session.id === props.currentSessionId;
		const confirmed = await modals.confirm(
			isCurrent
				? "Are you sure you want to revoke your current session? You will be logged out."
				: "Are you sure you want to revoke this session?",
		);
		if (!confirmed) return;
		try {
			await api.sessions.deleteSession(session.id);
			removeSession(session.id);
		} catch (err) {
			console.error("failed to revoke session", err);
			modals.alert("failed to revoke session");
		}
	};

	const sortedIds = createMemo(() => {
		const currentId = props.currentSessionId;
		const list = [...sessionMap.values()];
		list.sort((a, b) => {
			if (currentId) {
				if (a.id === currentId && b.id !== currentId) return -1;
				if (b.id === currentId && a.id !== currentId) return 1;
			}
			const seenDiff =
				getDate(b.imprint.last_seen_at).getTime() -
				getDate(a.imprint.last_seen_at).getTime();
			if (seenDiff !== 0) return seenDiff;
			return b.id.localeCompare(a.id);
		});
		return list.map((s) => s.id);
	});

	const headerText = createMemo(() => {
		const count = total();
		if (count === undefined) return "sessions";
		return count === 1 ? "1 session" : `${count} sessions`;
	});

	return (
		<div class="sessions-view">
			<header class="sessions-header">
				<Dynamic component={props.heading ?? "h2"}>{headerText()}</Dynamic>
				<Show when={props.headerAction}>{props.headerAction}</Show>
			</header>
			<Switch>
				<Match when={!props.userId}>
					<p class="dim sessions-empty">
						{props.unavailableText ?? "no active sessions"}
					</p>
				</Match>
				<Match when={loading()}>
					<p class="dim sessions-empty">loading sessions...</p>
				</Match>
				<Match when={error()}>
					<p class="dim sessions-empty">failed to load sessions</p>
				</Match>
				<Match when={sortedIds().length === 0}>
					<p class="dim sessions-empty">no active sessions</p>
				</Match>
				<Match when={true}>
					<ul class="sessions-list">
						<For each={sortedIds()}>
							{(id) => (
								<Show when={sessionMap.get(id)}>
									{(session) => (
										<SessionItem
											session={session()}
											isCurrent={id === props.currentSessionId}
											token={props.getToken?.(id)}
											onDismissToken={props.onDismissToken}
											onRename={renameSession}
											onRevoke={revokeSession}
										/>
									)}
								</Show>
							)}
						</For>
					</ul>
					<Show when={hasMore()}>
						<button
							type="button"
							class="button sessions-more"
							disabled={loadingMore()}
							onClick={loadMore}
						>
							{loadingMore() ? "loading..." : "load more"}
						</button>
					</Show>
				</Match>
			</Switch>
		</div>
	);
}

function SessionItem(props: SessionItemProps) {
	const modals = useModals2();
	const [editingName, setEditingName] = createSignal<string | undefined>();
	const [isSaving, setIsSaving] = createSignal(false);
	const [copied, setCopied] = createSignal(false);
	const clearCopied = debounce(() => setCopied(false), 2000);
	let inputRef: HTMLInputElement | undefined;

	const copyTip = createTooltip({
		tip: () => (copied() ? "Copied!" : "Copy ID"),
	});
	const revokeTip = createTooltip({ tip: () => "Revoke" });

	const copyId = () => {
		navigator.clipboard.writeText(props.session.id);
		setCopied(true);
		clearCopied();
	};

	const startEditingName = () => {
		if (editingName() !== undefined || isSaving()) return;
		setEditingName(props.session.name ?? "");
		setTimeout(() => {
			inputRef?.focus();
			inputRef?.select();
		});
	};

	const saveName = async () => {
		if (isSaving()) return;
		const raw = editingName();
		if (raw === undefined) return;
		const trimmed = raw.trim();
		const nextName = trimmed || null;
		const currentName = props.session.name ?? null;

		if (nextName !== currentName) {
			setIsSaving(true);
			try {
				await props.onRename(props.session.id, nextName);
			} catch (err) {
				console.error("failed to rename session", err);
				modals.alert("failed to rename session");
			} finally {
				queueMicrotask(() => {
					setIsSaving(false);
					setEditingName(undefined);
				});
			}
		} else {
			setEditingName(undefined);
		}
	};

	const cancelEditingName = () => {
		setEditingName(undefined);
	};

	const handleInputKeyDown = (e: KeyboardEvent) => {
		if (e.key === "Enter") {
			e.preventDefault();
			e.stopPropagation();
			saveName();
		} else if (e.key === "Escape") {
			e.preventDefault();
			e.stopPropagation();
			cancelEditingName();
		}
	};

	const parsedUA = createMemo(() =>
		props.session.imprint.user_agent
			? parseUA(props.session.imprint.user_agent)
			: null,
	);
	const autoName = createMemo(() => parsedUA() ?? "unnamed session");
	const location = createMemo(() => formatLocation(props.session.imprint));
	const createdAt = createMemo(() => getSessionCreatedAt(props.session));

	return (
		<li
			class="session"
			classList={{
				current: props.isCurrent,
				sudo: isSudoActive(props.session),
				"has-token": !!props.token,
			}}
		>
			<div class="info">
				<div class="title">
					{/* biome-ignore lint/a11y/useSemanticElements: inline editable name container swaps to input */}
					<div
						class="name editable"
						classList={{
							editing: editingName() !== undefined,
						}}
						role="button"
						tabIndex={editingName() !== undefined ? -1 : 0}
						aria-label="edit session name"
						title={
							!props.session.name
								? (props.session.imprint.user_agent ?? undefined)
								: undefined
						}
						onClick={startEditingName}
						onKeyDown={(e) => {
							if (editingName() !== undefined) return;
							if (e.key === "Enter" || e.key === " ") {
								e.preventDefault();
								startEditingName();
							}
						}}
					>
						<Switch>
							<Match when={isSaving()}>
								<span
									class="name-text local"
									classList={{
										"name-automatic": !editingName()?.trim(),
										unnamed: !editingName()?.trim() && !parsedUA(),
									}}
								>
									{editingName()?.trim() || autoName()}
								</span>
							</Match>
							<Match when={editingName() !== undefined}>
								<input
									ref={inputRef}
									class="name-input"
									type="text"
									maxLength={64}
									placeholder={autoName()}
									value={editingName()}
									onInput={(e) => setEditingName(e.currentTarget.value)}
									onBlur={saveName}
									onKeyDown={handleInputKeyDown}
								/>
							</Match>
							<Match when={true}>
								<span
									class="name-text"
									classList={{
										"name-automatic": !props.session.name,
										unnamed: !props.session.name && !parsedUA(),
									}}
								>
									{props.session.name || autoName()}
								</span>
							</Match>
						</Switch>
					</div>
					<Show when={props.isCurrent}>
						<span class="badge current">current</span>
					</Show>
					<Show when={isSudoActive(props.session)}>
						<span class="badge sudo">sudo</span>
					</Show>
					<Show when={props.session.type === "Access"}>
						<span class="badge oauth">oauth</span>
					</Show>
				</div>
			</div>
			<menu class="message-toolbar" classList={{ visible: copied() }}>
				<button
					type="button"
					class="button copy"
					classList={{ copied: copied() }}
					aria-label="copy session id"
					onClick={copyId}
					ref={copyTip.content}
				>
					<Icon src={copied() ? icCheck : icCopy} />
				</button>
				<button
					type="button"
					class="button revoke"
					aria-label="revoke session"
					onClick={() => props.onRevoke(props.session)}
					ref={revokeTip.content}
				>
					<Icon src={icDelete} />
				</button>
			</menu>
			<div class="meta">
				<span class="meta-item">
					<span class="label">last seen</span>{" "}
					<Time date={getDate(props.session.imprint.last_seen_at)} />
				</span>
				<Show when={createdAt()}>
					{(created) => (
						<span class="meta-item">
							<span class="label">created</span> <Time date={created()} />
						</span>
					)}
				</Show>
				<Show when={props.session.expires_at}>
					{(exp) => {
						const expDate = () => getDate(exp());
						const isExpired = () => expDate().getTime() <= Date.now();
						return (
							<span class="meta-item" classList={{ expired: isExpired() }}>
								<span class="label">{isExpired() ? "expired" : "expires"}</span>{" "}
								<Time date={expDate()} />
							</span>
						);
					}}
				</Show>
				<Show when={props.session.name && parsedUA()}>
					{(ua) => (
						<span
							class="meta-item value"
							title={props.session.imprint.user_agent ?? undefined}
						>
							{ua()}
						</span>
					)}
				</Show>
				<Show when={props.session.imprint.ip_addr}>
					{(ip) => <span class="meta-item ip">{formatIp(ip())}</span>}
				</Show>
				<Show when={location()}>
					{(loc) => <span class="meta-item value">{loc()}</span>}
				</Show>
			</div>
			<Show when={props.token}>
				{(token) => {
					const dismissTip = createTooltip({ tip: () => "Dismiss" });

					return (
						<div class="token">
							<div class="top">
								<span class="token-label">
									token <span class="hint">only shown once</span>
								</span>
								<Show when={props.onDismissToken}>
									{(dismiss) => (
										<button
											type="button"
											class="button icon-button"
											aria-label="dismiss token"
											onClick={() => dismiss()(props.session.id)}
											ref={dismissTip.content}
										>
											<Icon src={icX} />
										</button>
									)}
								</Show>
							</div>
							<Copyable2 name="token">{token()}</Copyable2>
						</div>
					);
				}}
			</Show>
		</li>
	);
}

function sessionUserId(s: Session): string | undefined {
	return s.status === "Unauthorized" ? undefined : s.user_id;
}

function isSudoActive(s: Session): boolean {
	if (s.status !== "Sudo") return false;
	if (!s.sudo_expires_at) return false;
	return getDate(s.sudo_expires_at) > new Date();
}

function getSessionCreatedAt(s: Session): Date | null {
	if (s.authorized_at) {
		return getDate(s.authorized_at);
	}
	if (s.id.length >= 15 && s.id[14] === "7") {
		try {
			return getTimestampFromUUID(s.id);
		} catch {
			return null;
		}
	}
	return null;
}

function formatLocation(imprint: Session["imprint"]): string | null {
	const parts = [imprint.city_name, imprint.country_name].filter(Boolean);
	return parts.length > 0 ? parts.join(", ") : null;
}

function formatIp(ip: string): string {
	return ip.replace(/\/(?:32|128)$/, "");
}

function parseUA(ua: string): string | null {
	let browser: string | null = null;
	if (/Edg(?:e|A|iOS)?\//.test(ua)) browser = "Edge";
	else if (/OPR\/|Opera/.test(ua)) browser = "Opera";
	else if (/Vivaldi\//.test(ua)) browser = "Vivaldi";
	else if (/Brave/.test(ua)) browser = "Brave";
	else if (/Firefox\/|FxiOS\//.test(ua)) browser = "Firefox";
	else if (/Chrome\/|CriOS\//.test(ua)) browser = "Chrome";
	else if (/Safari\//.test(ua)) browser = "Safari";

	let os: string | null = null;
	if (/iPhone|iPad|iPod/.test(ua)) os = "iOS";
	else if (/Android/.test(ua)) os = "Android";
	else if (/Windows/.test(ua)) os = "Windows";
	else if (/Mac OS X|Macintosh/.test(ua)) os = "macOS";
	else if (/CrOS/.test(ua)) os = "ChromeOS";
	else if (/Linux/.test(ua)) os = "Linux";

	if (browser && os) return `${browser} on ${os}`;
	if (os) return os;
	if (browser) return browser;

	const token = ua.trim().split(/\s+/)[0] ?? "";
	if (!token) return null;
	return token.length > 32 ? `${token.slice(0, 32)}…` : token;
}
