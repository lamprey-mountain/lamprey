import { createSignal, For, Show } from "solid-js";
import { useApi } from "@/api";
import { Icon } from "@/atoms/Icon";
import { icExternal1, icPlay } from "@/utils/icons";
import { type ScriptPane, useScript } from "./context";
import { DeployPanel } from "./DeployPanel";
import { useHttpUrl } from "./useHttpUrl";

export const DeployInputsPane = (props: {
	pane: Extract<ScriptPane, { type: "leaf" }>;
}) => {
	const api = useApi();
	const s = useScript();
	const scriptId = () => props.pane.data.script_id;
	const script = api.redexes.use(() => scriptId());
	const httpUrl = useHttpUrl(() => script()?.shortname);

	const [triggerState, setTriggerState] = createSignal<
		Record<string, "sending" | "sent" | "failed">
	>({});

	const trigger = async (inputId: string) => {
		if (triggerState()[inputId] === "sending") return;
		setTriggerState((prev) => ({ ...prev, [inputId]: "sending" }));
		try {
			await api.redexEvals.trigger(scriptId(), {
				async: true,
				trigger_id: inputId,
			});
			setTriggerState((prev) => ({ ...prev, [inputId]: "sent" }));
			if (s.canInspect()) api.redexEvals.list(scriptId()).catch(() => {});
		} catch {
			setTriggerState((prev) => ({ ...prev, [inputId]: "failed" }));
		}
	};

	return (
		<div class="script-inputs">
			<DeployPanel script={script()} />
			<section>
				<h3>Inputs</h3>
				<Show
					when={(script()?.handlers.length ?? 0) > 0}
					fallback={
						<div class="dim">No inputs detected in the deployed version.</div>
					}
				>
					<div class="input-list">
						<For each={script()?.handlers}>
							{(input) => {
								const state = () => triggerState()[input.id];
								return (
									<div class="script-input" data-input-type={input.type}>
										<Show when={input.type === "Manual"}>
											<button
												class="inner"
												type="button"
												disabled={state() === "sending"}
												onClick={[trigger, input.id]}
											>
												<div class="label">
													<Icon src={icPlay} alt="" color="currentColor" />
													<span>{input.label || input.id}</span>
													<Show when={state()}>
														{(st) => (
															<span class="trigger-feedback dim">
																{st() === "sending"
																	? "Sending…"
																	: st() === "sent"
																		? "Sent"
																		: "Failed"}
															</span>
														)}
													</Show>
												</div>
												<div class="dim">
													{input.type} · {input.id}
												</div>
											</button>
										</Show>
										<Show when={input.type === "Http"}>
											<Show
												when={httpUrl()}
												fallback={
													<div class="inner">
														<div>{input.label || input.id}</div>
														<div class="dim">{input.id}</div>
													</div>
												}
											>
												{(url) => (
													<a
														class="inner"
														href={url()}
														target="_blank"
														rel="noreferrer"
													>
														<div class="label">
															<span>{input.label || input.id}</span>
															<Icon
																class="external-icon"
																src={icExternal1}
																alt=""
																color="currentColor"
															/>
														</div>
														<div class="dim">{url()}</div>
													</a>
												)}
											</Show>
										</Show>
										<Show when={input.type === "Event"}>
											<div class="inner static">
												<div>{input.label || input.id}</div>
												<div class="dim">Event · {input.id}</div>
											</div>
										</Show>
									</div>
								);
							}}
						</For>
					</div>
				</Show>
			</section>
		</div>
	);
};
