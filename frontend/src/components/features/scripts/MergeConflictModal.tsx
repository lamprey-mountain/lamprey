import type { MergeConflict, MergeFileResolution, RepoFile } from "sdk";
import { createSignal, For, Match, Show, Switch } from "solid-js";
import { Portal } from "solid-js/web";

type ConflictChoice = "keep_local" | "keep_remote" | "delete" | "custom";

type ConflictDraft = {
	choice: ConflictChoice;
	name: string;
	content: string;
};

export function extractMergeConflicts(err: unknown): MergeConflict[] | null {
	if (!err || typeof err !== "object") return null;
	const obj = err as Record<string, unknown>;
	if (Array.isArray(obj.conflicts)) {
		return obj.conflicts as MergeConflict[];
	}
	if (
		obj.error &&
		typeof obj.error === "object" &&
		Array.isArray((obj.error as Record<string, unknown>).conflicts)
	) {
		return (obj.error as Record<string, unknown>).conflicts as MergeConflict[];
	}
	if (
		obj.data &&
		typeof obj.data === "object" &&
		Array.isArray((obj.data as Record<string, unknown>).conflicts)
	) {
		return (obj.data as Record<string, unknown>).conflicts as MergeConflict[];
	}
	return null;
}

export const MergeConflictModal = (props: {
	actionLabel: string;
	conflicts: MergeConflict[];
	files: RepoFile[];
	onResolve: (resolutions: MergeFileResolution[]) => Promise<void>;
	onCancel: () => void;
}) => {
	const fileById = (id: string) => props.files.find((f) => f.id === id);

	const initialDrafts = (): Record<number, ConflictDraft> => {
		const map: Record<number, ConflictDraft> = {};
		props.conflicts.forEach((c, idx) => {
			if (c.type === "NameCollision") {
				map[idx] = { choice: "keep_local", name: c.name, content: "" };
			} else if (c.type === "MoveConflict") {
				map[idx] = { choice: "keep_local", name: c.source_name, content: "" };
			} else if (c.type === "ModifyDelete") {
				map[idx] = { choice: "delete", name: c.name, content: "" };
			} else {
				map[idx] = { choice: "custom", name: c.name, content: "" };
			}
		});
		return map;
	};

	const [drafts, setDrafts] =
		createSignal<Record<number, ConflictDraft>>(initialDrafts());
	const [submitting, setSubmitting] = createSignal(false);
	const [error, setError] = createSignal<string | null>(null);

	const updateDraft = (idx: number, patch: Partial<ConflictDraft>) => {
		setDrafts((prev) => ({
			...prev,
			[idx]: { ...prev[idx], ...patch },
		}));
	};

	const buildResolutions = (): MergeFileResolution[] => {
		const resolutions: MergeFileResolution[] = [];
		const current = drafts();

		props.conflicts.forEach((c, idx) => {
			const draft = current[idx];
			if (!draft) return;

			if (c.type === "NameCollision") {
				if (draft.choice === "keep_local") {
					resolutions.push({ file_id: c.target_file_id, state: null });
				} else if (draft.choice === "keep_remote") {
					resolutions.push({ file_id: c.source_file_id, state: null });
				} else {
					const src = fileById(c.source_file_id);
					resolutions.push({
						file_id: c.source_file_id,
						state: {
							name: draft.name.trim() || `${c.name}.local`,
							parent_id: c.parent_id ?? null,
							content:
								src?.content.type === "Directory"
									? { type: "Directory" }
									: src?.content.type === "Media"
										? { type: "Media", media_id: src.content.media.id }
										: { type: "Empty" },
						},
					});
				}
			} else if (c.type === "MoveConflict") {
				const existing = fileById(c.file_id);
				const content =
					existing?.content.type === "Directory"
						? ({ type: "Directory" } as const)
						: existing?.content.type === "Media"
							? ({ type: "Media", media_id: existing.content.media.id } as const)
							: ({ type: "Empty" } as const);
				if (draft.choice === "keep_remote") {
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: c.target_name,
							parent_id: c.target_parent_id ?? null,
							content,
						},
					});
				} else {
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: c.source_name,
							parent_id: c.source_parent_id ?? null,
							content,
						},
					});
				}
			} else if (c.type === "ModifyDelete") {
				if (draft.choice === "delete") {
					resolutions.push({ file_id: c.file_id, state: null });
				} else {
					const existing = fileById(c.file_id);
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: draft.name.trim() || c.name,
							parent_id: existing?.parent_id ?? null,
							content:
								existing?.content.type === "Directory"
									? { type: "Directory" }
									: existing?.content.type === "Media"
										? { type: "Media", media_id: existing.content.media.id }
										: { type: "Text", content: draft.content },
						},
					});
				}
			} else if (c.type === "ContentConflict") {
				if (draft.choice === "delete") {
					resolutions.push({ file_id: c.file_id, state: null });
				} else {
					const existing = fileById(c.file_id);
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: draft.name.trim() || c.name,
							parent_id: existing?.parent_id ?? null,
							content: { type: "Text", content: draft.content },
						},
					});
				}
			}
		});

		return resolutions;
	};

	const handleSubmit = async () => {
		setSubmitting(true);
		setError(null);
		try {
			await props.onResolve(buildResolutions());
		} catch (e) {
			setError(e instanceof Error ? e.message : String(e));
		} finally {
			setSubmitting(false);
		}
	};

	return (
		<Portal>
			<div class="modal-backdrop script-conflict-backdrop">
				<div class="modal script-conflict-modal">
					<header class="modal-header">
						<h3>Resolve {props.actionLabel} Conflicts</h3>
						<button
							type="button"
							class="button"
							onClick={props.onCancel}
							disabled={submitting()}
						>
							Cancel
						</button>
					</header>
					<div class="conflict-list">
						<For each={props.conflicts}>
							{(conflict, idx) => {
								const draft = () => drafts()[idx()];
								return (
									<div class="conflict-item">
										<div class="conflict-header">
											<span class="conflict-type">{conflict.type}</span>
											<span class="conflict-name">
												{"name" in conflict
													? conflict.name
													: `${conflict.source_name} / ${conflict.target_name}`}
											</span>
										</div>
										<Switch>
											<Match when={conflict.type === "NameCollision"}>
												<div class="conflict-options">
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "keep_local"}
															onChange={() =>
																updateDraft(idx(), { choice: "keep_local" })
															}
														/>
														Keep source (remove target)
													</label>
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "keep_remote"}
															onChange={() =>
																updateDraft(idx(), { choice: "keep_remote" })
															}
														/>
														Keep target (remove source)
													</label>
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "custom"}
															onChange={() =>
																updateDraft(idx(), { choice: "custom" })
															}
														/>
														Rename source:
													</label>
													<Show when={draft()?.choice === "custom"}>
														<input
															type="text"
															value={draft()?.name ?? ""}
															onInput={(e) =>
																updateDraft(idx(), {
																	name: e.currentTarget.value,
																})
															}
														/>
													</Show>
												</div>
											</Match>
											<Match when={conflict.type === "MoveConflict"}>
												<div class="conflict-options">
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "keep_local"}
															onChange={() =>
																updateDraft(idx(), { choice: "keep_local" })
															}
														/>
														Use source name:{" "}
														{conflict.type === "MoveConflict"
															? conflict.source_name
															: ""}
													</label>
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "keep_remote"}
															onChange={() =>
																updateDraft(idx(), { choice: "keep_remote" })
															}
														/>
														Use target name:{" "}
														{conflict.type === "MoveConflict"
															? conflict.target_name
															: ""}
													</label>
												</div>
											</Match>
											<Match when={conflict.type === "ModifyDelete"}>
												<div class="conflict-options">
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "delete"}
															onChange={() =>
																updateDraft(idx(), { choice: "delete" })
															}
														/>
														Delete file
													</label>
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "custom"}
															onChange={() =>
																updateDraft(idx(), { choice: "custom" })
															}
														/>
														Keep file with resolved text
													</label>
													<Show when={draft()?.choice === "custom"}>
														<textarea
															rows={4}
															placeholder="Resolved file contents..."
															value={draft()?.content ?? ""}
															onInput={(e) =>
																updateDraft(idx(), {
																	content: e.currentTarget.value,
																})
															}
														/>
													</Show>
												</div>
											</Match>
											<Match when={conflict.type === "ContentConflict"}>
												<div class="conflict-options">
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "custom"}
															onChange={() =>
																updateDraft(idx(), { choice: "custom" })
															}
														/>
														Provide resolved content
													</label>
													<label>
														<input
															type="radio"
															name={`conflict-${idx()}`}
															checked={draft()?.choice === "delete"}
															onChange={() =>
																updateDraft(idx(), { choice: "delete" })
															}
														/>
														Delete file
													</label>
													<Show when={draft()?.choice === "custom"}>
														<textarea
															rows={5}
															placeholder="Resolved file contents..."
															value={draft()?.content ?? ""}
															onInput={(e) =>
																updateDraft(idx(), {
																	content: e.currentTarget.value,
																})
															}
														/>
													</Show>
												</div>
											</Match>
										</Switch>
									</div>
								);
							}}
						</For>
					</div>
					<Show when={error()}>
						{(msg) => <div class="conflict-error">{msg()}</div>}
					</Show>
					<footer class="modal-footer">
						<button
							type="button"
							class="button"
							onClick={props.onCancel}
							disabled={submitting()}
						>
							Cancel
						</button>
						<button
							type="button"
							class="button primary"
							onClick={handleSubmit}
							disabled={submitting()}
						>
							{submitting() ? "Applying..." : `Apply & Retry ${props.actionLabel}`}
						</button>
					</footer>
				</div>
			</div>
		</Portal>
	);
};
