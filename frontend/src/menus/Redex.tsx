import type { Deploy, Eval } from "sdk";
import { For, Show } from "solid-js";
import { useApi, useChannels } from "@/api";
import { redexDisplayName } from "@/components/features/scripts/redexFilter";
import { useHttpUrl } from "@/components/features/scripts/useHttpUrl";
import { useCurrentUser } from "@/contexts/currentUser.tsx";
import { useModals } from "@/contexts/modal";
import { useNavigate } from "@/contexts/router";
import { usePermissions } from "@/hooks/usePermissions.ts";
import { Item, Menu, Separator, Submenu } from "./Parts.tsx";

type RedexMenuProps = {
	redex_id: string;
	channel_id: string;
	view_id?: string;
};

export function RedexMenu(props: RedexMenuProps) {
	const api = useApi();
	const channels = useChannels();
	const nav = useNavigate();
	const [, modalCtl] = useModals();
	const currentUser = useCurrentUser();

	const redex = () => api.redexes.cache.get(props.redex_id);
	const channel = channels.use(() => props.channel_id);

	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id,
		() => channel()?.room_id ?? undefined,
		() => props.channel_id,
	);

	const canManage = () => hasPermission("RedexManage");

	const hasHttp = () =>
		Boolean(redex()?.handlers.some((h) => h.type === "Http"));
	const httpUrl = useHttpUrl(() =>
		hasHttp() ? redex()?.shortname : undefined,
	);
	const manualHandlers = () =>
		redex()?.handlers.filter((h) => h.type === "Manual") ?? [];

	const href = () =>
		props.view_id
			? `/view/${props.view_id}/channel/${props.channel_id}/script/${props.redex_id}`
			: `/channel/${props.channel_id}/script/${props.redex_id}`;

	const editRedex = () => {
		nav(href());
	};

	const viewSite = () => {
		const url = httpUrl();
		if (url) window.open(url, "_blank", "noopener,noreferrer");
	};

	const copySiteUrl = () => {
		const url = httpUrl();
		if (url) navigator.clipboard.writeText(url);
	};

	const triggerManual = (triggerId: string) => {
		void api.redexEvals.trigger(props.redex_id, {
			async: true,
			trigger_id: triggerId,
		});
	};

	const deleteRedex = () => {
		const r = redex();
		const name = r ? redexDisplayName(r) : props.redex_id;
		queueMicrotask(() => {
			modalCtl.confirm(`really delete "${name}"?`, (confirmed) => {
				if (!confirmed) return;
				void api.redexes.delete(props.redex_id);
			});
		});
	};

	const copyLink = () => {
		navigator.clipboard.writeText(`${window.location.origin}${href()}`);
	};

	const copyId = () => {
		navigator.clipboard.writeText(props.redex_id);
	};

	const logToConsole = () => {
		const r = redex();
		console.log(r ? JSON.parse(JSON.stringify(r)) : { id: props.redex_id });
	};

	return (
		<Menu>
			<Item onClick={editRedex}>edit redex</Item>
			<Show when={httpUrl()}>
				<Item onClick={viewSite}>view site</Item>
				<Item onClick={copySiteUrl}>copy site url</Item>
			</Show>
			<Show when={manualHandlers().length > 0}>
				<Submenu content="trigger redex">
					<For each={manualHandlers()}>
						{(h) => (
							<Item onClick={() => triggerManual(h.id)}>
								<div>{h.label || h.id}</div>
								<Show when={h.label && h.label !== h.id}>
									<div class="subtext">{h.id}</div>
								</Show>
							</Item>
						)}
					</For>
				</Submenu>
			</Show>
			<Separator />
			<Show when={canManage()}>
				<Item color="danger" onClick={deleteRedex}>
					delete redex
				</Item>
			</Show>
			<Separator />
			<Item onClick={copyLink}>copy link</Item>
			<Item onClick={copyId}>copy id</Item>
			<Item onClick={logToConsole}>log to console</Item>
		</Menu>
	);
}
type ScriptChangeMenuProps = {
	change_id: string;
	data: unknown;
};

export function ScriptChangeMenu(props: ScriptChangeMenuProps) {
	const copyChangeId = () => {
		navigator.clipboard.writeText(props.change_id);
	};

	const logToConsole = () => {
		console.log(JSON.parse(JSON.stringify(props.data)));
	};

	return (
		<Menu>
			<Item onClick={copyChangeId}>copy change id</Item>
			<Item onClick={logToConsole}>log to console</Item>
		</Menu>
	);
}

type ScriptDeployMenuProps = {
	deploy: Deploy;
	is_live: boolean;
	can_deploy: boolean;
	can_manage: boolean;
	onViewSource: () => void;
	onRollback?: () => void;
	onDelete?: () => void;
};

export function ScriptDeployMenu(props: ScriptDeployMenuProps) {
	const copyDeployId = () => {
		navigator.clipboard.writeText(props.deploy.id);
	};

	const copyChangeId = () => {
		navigator.clipboard.writeText(props.deploy.change_id);
	};

	const logToConsole = () => {
		console.log(JSON.parse(JSON.stringify(props.deploy)));
	};

	return (
		<Menu>
			<Item onClick={props.onViewSource}>view source</Item>
			<Show
				when={
					props.can_deploy &&
					!props.is_live &&
					props.deploy.status.type === "Valid" &&
					props.onRollback
				}
			>
				<Item onClick={() => props.onRollback?.()}>rollback</Item>
			</Show>
			<Show when={props.can_manage && props.onDelete}>
				<Item color="danger" onClick={() => props.onDelete?.()}>
					delete
				</Item>
			</Show>
			<Separator />
			<Item onClick={copyDeployId}>copy deploy id</Item>
			<Item onClick={copyChangeId}>copy change id</Item>
			<Item onClick={logToConsole}>log to console</Item>
		</Menu>
	);
}

type ScriptEvalMenuProps = {
	eval: Eval;
	can_manage: boolean;
	onStop?: () => void;
};

export function ScriptEvalMenu(props: ScriptEvalMenuProps) {
	const copyEvalId = () => {
		navigator.clipboard.writeText(props.eval.id);
	};

	const logToConsole = () => {
		console.log(JSON.parse(JSON.stringify(props.eval)));
	};

	return (
		<Menu>
			<Show when={props.can_manage && !props.eval.result && props.onStop}>
				<Item color="danger" onClick={() => props.onStop?.()}>
					stop eval
				</Item>
				<Separator />
			</Show>
			<Item onClick={copyEvalId}>copy eval id</Item>
			<Item onClick={logToConsole}>log to console</Item>
		</Menu>
	);
}
