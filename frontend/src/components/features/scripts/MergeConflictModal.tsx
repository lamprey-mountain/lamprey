import type {
	FileContentCreate,
	MergeConflict,
	MergeFileResolution,
	RepoFile,
} from "sdk";
import { createEffect, createSignal, For, Match, Show, Switch } from "solid-js";
import { Portal } from "solid-js/web";
import * as Y from "yjs";
import { useApi } from "@/api";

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
	sourceFiles: RepoFile[];
	targetFiles: RepoFile[];
	onResolve: (resolutions: MergeFileResolution[]) => Promise<void>;
	onCancel: () => void;
}) => {
	const api = useApi();

	const sourceFileById = (id: string) =>
		props.sourceFiles.find((f) => f.id === id);
	const targetFileById = (id: string) =>
		props.targetFiles.find((f) => f.id === id);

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
				const src = sourceFileById(c.file_id);
				const tgt = targetFileById(c.file_id);
				const bothNonDoc =
					src?.content.type !== "Document" && tgt?.content.type !== "Document";
				map[idx] = {
					choice: bothNonDoc ? "keep_local" : "custom",
					name: c.name,
					content: "",
				};
			}
		});
		return map;
	};

	const [drafts, setDrafts] =
		createSignal<Record<number, ConflictDraft>>(initialDrafts());
	const [resolvedTexts, setResolvedTexts] = createSignal<
		Record<number, string>
	>({});
	const [loading, setLoading] = createSignal(true);
	const [submitting, setSubmitting] = createSignal(false);
	const [error, setError] = createSignal<string | null>(null);

	const readDocumentText = async (documentId: string): Promise<string> => {
		const doc = await api.documents.getContent(documentId);
		return doc.type === "Plain" ? doc.content : "";
	};

	const mergeDocumentsText = async (
		srcDocId: string,
		tgtDocId: string,
	): Promise<string> => {
		const [srcBuf, tgtBuf] = await Promise.all([
			api.documents.getCrdt(srcDocId),
			api.documents.getCrdt(tgtDocId),
		]);
		const ydoc = new Y.Doc();
		try {
			const tgtBytes = new Uint8Array(tgtBuf);
			if (tgtBytes.byteLength > 0) Y.applyUpdate(ydoc, tgtBytes);
			const srcBytes = new Uint8Array(srcBuf);
			if (srcBytes.byteLength > 0) Y.applyUpdate(ydoc, srcBytes);
			return ydoc.getText("doc").toString();
		} finally {
			ydoc.destroy();
		}
	};

	createEffect(() => {
		const conflicts = props.conflicts;
		let cancelled = false;
		setDrafts(initialDrafts());
		setResolvedTexts({});
		setLoading(true);
		setError(null);

		(async () => {
			try {
				const texts: Record<number, string> = {};
				const prefill: Record<number, string> = {};

				await Promise.all(
					conflicts.map(async (c, idx) => {
						if (c.type === "NameCollision") {
							const src = sourceFileById(c.source_file_id);
							if (src?.content.type === "Document") {
								texts[idx] = await readDocumentText(src.content.document_id);
							}
						} else if (c.type === "MoveConflict") {
							const src = sourceFileById(c.file_id);
							const tgt = targetFileById(c.file_id);
							if (
								src?.content.type === "Document" &&
								tgt?.content.type === "Document"
							) {
								texts[idx] = await mergeDocumentsText(
									src.content.document_id,
									tgt.content.document_id,
								);
							} else if (src?.content.type === "Document") {
								texts[idx] = await readDocumentText(src.content.document_id);
							} else if (tgt?.content.type === "Document") {
								texts[idx] = await readDocumentText(tgt.content.document_id);
							}
						} else if (c.type === "ModifyDelete") {
							const surviving =
								c.deleted_in === "Source"
									? targetFileById(c.file_id)
									: sourceFileById(c.file_id);
							if (surviving?.content.type === "Document") {
								const text = await readDocumentText(
									surviving.content.document_id,
								);
								texts[idx] = text;
								prefill[idx] = text;
							}
						} else if (c.type === "ContentConflict") {
							const src = sourceFileById(c.file_id);
							const tgt = targetFileById(c.file_id);
							if (src?.content.type === "Document") {
								prefill[idx] = await readDocumentText(src.content.document_id);
							} else if (tgt?.content.type === "Document") {
								prefill[idx] = await readDocumentText(tgt.content.document_id);
							}
						}
					}),
				);

				if (cancelled) return;
				setResolvedTexts(texts);
				if (Object.keys(prefill).length > 0) {
					setDrafts((prev) => {
						const next = { ...prev };
						for (const [k, content] of Object.entries(prefill)) {
							const idx = Number(k);
							if (next[idx]) {
								next[idx] = { ...next[idx], content };
							}
						}
						return next;
					});
				}
			} catch (e) {
				if (cancelled) return;
				setError(
					e instanceof Error
						? `Failed to load conflicting file contents: ${e.message}`
						: "Failed to load conflicting file contents",
				);
			} finally {
				if (!cancelled) setLoading(false);
			}
		})();

		return () => {
			cancelled = true;
		};
	});

	const updateDraft = (idx: number, patch: Partial<ConflictDraft>) => {
		setDrafts((prev) => ({
			...prev,
			[idx]: { ...prev[idx], ...patch },
		}));
	};

	const fileToContentCreate = (
		file: RepoFile | undefined,
		fallbackText: string | undefined,
	): FileContentCreate => {
		if (file?.content.type === "Directory") {
			return { type: "Directory" };
		}
		if (file?.content.type === "Media") {
			return { type: "Media", media_id: file.content.media.id };
		}
		if (file?.content.type === "Document") {
			if (fallbackText === undefined) {
				throw new Error(
					`Unable to resolve content for document "${file.name}"`,
				);
			}
			return { type: "Text", content: fallbackText };
		}
		throw new Error("Unable to determine file content for merge resolution");
	};

	const buildResolutions = (): MergeFileResolution[] => {
		const resolutions: MergeFileResolution[] = [];
		const current = drafts();
		const texts = resolvedTexts();

		props.conflicts.forEach((c, idx) => {
			const draft = current[idx];
			if (!draft) return;

			if (c.type === "NameCollision") {
				if (draft.choice === "keep_local") {
					resolutions.push({ file_id: c.target_file_id, state: null });
				} else if (draft.choice === "keep_remote") {
					resolutions.push({ file_id: c.source_file_id, state: null });
				} else {
					const src = sourceFileById(c.source_file_id);
					resolutions.push({
						file_id: c.source_file_id,
						state: {
							name: draft.name.trim() || `${c.name}.local`,
							parent_id: c.parent_id ?? null,
							content: fileToContentCreate(src, texts[idx]),
						},
					});
				}
			} else if (c.type === "MoveConflict") {
				const src = sourceFileById(c.file_id);
				const tgt = targetFileById(c.file_id);
				const chosen =
					draft.choice === "keep_remote" ? (tgt ?? src) : (src ?? tgt);
				const content = fileToContentCreate(chosen, texts[idx]);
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
					const surviving =
						c.deleted_in === "Source"
							? targetFileById(c.file_id)
							: sourceFileById(c.file_id);
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: draft.name.trim() || c.name,
							parent_id: surviving?.parent_id ?? null,
							content:
								surviving?.content.type === "Directory"
									? { type: "Directory" }
									: surviving?.content.type === "Media"
										? { type: "Media", media_id: surviving.content.media.id }
										: { type: "Text", content: draft.content },
						},
					});
				}
			} else if (c.type === "ContentConflict") {
				if (draft.choice === "delete") {
					resolutions.push({ file_id: c.file_id, state: null });
				} else {
					const src = sourceFileById(c.file_id);
					const tgt = targetFileById(c.file_id);
					const existing = tgt ?? src;
					let content: FileContentCreate;
					if (draft.choice === "keep_local" && src) {
						content = fileToContentCreate(src, draft.content);
					} else if (draft.choice === "keep_remote" && tgt) {
						content = fileToContentCreate(tgt, draft.content);
					} else {
						content = { type: "Text", content: draft.content };
					}
					resolutions.push({
						file_id: c.file_id,
						state: {
							name: draft.name.trim() || c.name,
							parent_id: existing?.parent_id ?? null,
							content,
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
								const srcFile = () =>
									conflict.type === "NameCollision"
										? sourceFileById(conflict.source_file_id)
										: sourceFileById(conflict.file_id);
								const tgtFile = () =>
									conflict.type === "NameCollision"
										? targetFileById(conflict.target_file_id)
										: targetFileById(conflict.file_id);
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
													<Show when={srcFile()?.content.type === "Media"}>
														<label>
															<input
																type="radio"
																name={`conflict-${idx()}`}
																checked={draft()?.choice === "keep_local"}
																onChange={() =>
																	updateDraft(idx(), { choice: "keep_local" })
																}
															/>
															Keep source media
														</label>
													</Show>
													<Show when={tgtFile()?.content.type === "Media"}>
														<label>
															<input
																type="radio"
																name={`conflict-${idx()}`}
																checked={draft()?.choice === "keep_remote"}
																onChange={() =>
																	updateDraft(idx(), { choice: "keep_remote" })
																}
															/>
															Keep target media
														</label>
													</Show>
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
							disabled={loading() || submitting()}
						>
							{loading()
								? "Loading files..."
								: submitting()
									? "Applying..."
									: `Apply & Retry ${props.actionLabel}`}
						</button>
					</footer>
				</div>
			</div>
		</Portal>
	);
};
