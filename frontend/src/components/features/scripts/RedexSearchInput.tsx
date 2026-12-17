import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import {
	type ChangeSpec,
	EditorSelection,
	EditorState,
	type Extension,
	Prec,
	type Range,
	RangeSet,
	RangeValue,
} from "@codemirror/state";
import {
	Decoration,
	type DecorationSet,
	EditorView,
	keymap,
	placeholder,
	ViewPlugin,
	type ViewUpdate,
} from "@codemirror/view";
import { autoUpdate, flip, offset, shift } from "@floating-ui/dom";
import { useFloating } from "solid-floating-ui";
import {
	type Accessor,
	createEffect,
	createMemo,
	createSignal,
	For,
	on,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { Portal } from "solid-js/web";
import icSearch from "@/assets/search.png";
import { Icon } from "@/atoms/Icon";
import { icX } from "@/utils/icons";
import {
	applyRedexTokenCompletion,
	canonicalizeRedexFilterToken,
	extractRedexTokenSpans,
	getActiveRedexToken,
	getAtomicChipDeleteRange,
	REDEX_FILTER_DEFS,
	REDEX_SEARCH_PRESETS,
	type RedexFilterKey,
} from "./redexFilter";

const posChipKeyDeco = Decoration.mark({
	class: "cm-search-chip cm-search-chip-key filter-prefix",
});
const posChipValDeco = Decoration.mark({
	class: "cm-search-chip cm-search-chip-value filter-value",
});
const negChipKeyDeco = Decoration.mark({
	class:
		"cm-search-chip cm-search-chip-negated cm-search-chip-key filter-prefix",
});
const negChipValDeco = Decoration.mark({
	class:
		"cm-search-chip cm-search-chip-negated cm-search-chip-value filter-value",
});
const pendingKeyDeco = Decoration.mark({
	class: "cm-search-key-pending filter-prefix",
});
const negPendingKeyDeco = Decoration.mark({
	class: "cm-search-key-pending cm-search-key-pending-negated filter-prefix",
});

function buildRedexDecorations(state: EditorState): DecorationSet {
	const raw = state.doc.toString();
	if (!raw) return Decoration.none;

	const { chips, pendingKeys } = extractRedexTokenSpans(raw);
	const decos: Range<Decoration>[] = [];

	for (const chip of chips) {
		const keyDeco = chip.negated ? negChipKeyDeco : posChipKeyDeco;
		const valDeco = chip.negated ? negChipValDeco : posChipValDeco;
		if (chip.keyFrom < chip.keyTo) {
			decos.push(keyDeco.range(chip.keyFrom, chip.keyTo));
		}
		if (chip.valueFrom < chip.valueTo) {
			decos.push(valDeco.range(chip.valueFrom, chip.valueTo));
		}
	}

	for (const pending of pendingKeys) {
		decos.push(
			(pending.negated ? negPendingKeyDeco : pendingKeyDeco).range(
				pending.from,
				pending.to,
			),
		);
	}

	return Decoration.set(decos, true);
}

class AtomicChipRange extends RangeValue {}
const ATOMIC_CHIP_VALUE = new AtomicChipRange();

/**
 * Marks valid filter chips as atomic ranges so cursor movement jumps cleanly over chips
 * and the caret never gets trapped inside a chip.
 */
function buildRedexAtomicRanges(state: EditorState): RangeSet<RangeValue> {
	const raw = state.doc.toString();
	if (!raw) return RangeSet.empty;

	const { chips } = extractRedexTokenSpans(raw);
	const ranges: Range<RangeValue>[] = [];

	for (const chip of chips) {
		if (!chip.valid) continue;
		ranges.push(ATOMIC_CHIP_VALUE.range(chip.from, chip.to));
	}

	return RangeSet.of(ranges, true);
}

const singleLineTransactionFilter: Extension = EditorState.transactionFilter.of(
	(tr) => {
		if (!tr.docChanged || tr.newDoc.lines <= 1) return tr;
		const replacements: ChangeSpec[] = [];
		tr.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
			replacements.push({
				from: fromA,
				to: toA,
				insert: inserted.toJSON().join(" "),
			});
		});
		return tr.startState.update({
			changes: replacements,
			scrollIntoView: tr.scrollIntoView,
			userEvent: tr.isUserEvent("input.paste") ? "input.paste" : undefined,
		});
	},
);

const redexSearchDecorationsPlugin = ViewPlugin.fromClass(
	class {
		decorations: DecorationSet;
		atomicRanges: RangeSet<RangeValue>;

		constructor(view: EditorView) {
			this.decorations = buildRedexDecorations(view.state);
			this.atomicRanges = buildRedexAtomicRanges(view.state);
		}

		update(update: ViewUpdate) {
			if (update.docChanged) {
				this.decorations = buildRedexDecorations(update.state);
				this.atomicRanges = buildRedexAtomicRanges(update.state);
			} else if (update.selectionSet) {
				this.atomicRanges = buildRedexAtomicRanges(update.state);
			}
		}
	},
	{
		decorations: (plugin) => plugin.decorations,
	},
);

const redexSearchTheme = EditorView.theme({
	"&": {
		width: "100%",
		backgroundColor: "transparent",
		color: "inherit",
		fontSize: "inherit",
	},
	"&.cm-focused": {
		outline: "none",
	},
	".cm-scroller": {
		overflowX: "auto",
		overflowY: "hidden",
		scrollbarWidth: "none",
		fontFamily: "inherit",
		lineHeight: "1.4",
	},
	".cm-scroller::-webkit-scrollbar": {
		display: "none",
	},
	".cm-content": {
		padding: "0",
		whiteSpace: "pre",
		caretColor: "inherit",
	},
	".cm-line": {
		padding: "0",
	},
	".cm-placeholder": {
		color: "var(--fg-600, oklch(var(--color-fg6)))",
	},
});

type KeyboardOption = {
	id: string;
	onSelect: () => void;
};

function PresetPreview(props: { query: string }) {
	const parts = createMemo(() =>
		props.query.split(/(\s+)/).filter((part) => part.length > 0),
	);
	return (
		<>
			<For each={parts()}>
				{(part) => {
					const canon = canonicalizeRedexFilterToken(part);
					if (!canon) return part;
					return (
						<span
							class={`filter-${canon.key} filter-atom`}
							classList={{ "filter-negated": canon.negated }}
						>
							<span class="filter-prefix">
								{canon.negated ? "-" : ""}
								{canon.key}:
							</span>
							<span class="filter-value">{canon.value}</span>
						</span>
					);
				}}
			</For>
		</>
	);
}

export function RedexSearchInput(props: {
	value: Accessor<string>;
	onChange: (next: string) => void;
}) {
	const [containerEl, setContainerEl] = createSignal<HTMLDivElement>();
	const [mountEl, setMountEl] = createSignal<HTMLDivElement>();
	const [dropdownEl, setDropdownEl] = createSignal<HTMLDivElement>();
	const [open, setOpen] = createSignal(false);
	const [caretPos, setCaretPos] = createSignal(0);
	const [hoveredFilter, setHoveredFilter] = createSignal<RedexFilterKey | null>(
		null,
	);
	const [hoveredIdx, setHoveredIdx] = createSignal(0);

	let view: EditorView | null = null;
	let syncingExternal = false;

	const floating = useFloating(containerEl, dropdownEl, {
		whileElementsMounted: autoUpdate,
		placement: "bottom-start",
		middleware: [offset(4), flip({ padding: 8 }), shift({ padding: 8 })],
	});

	const overlayMount = () =>
		document.getElementById("overlay") ?? document.body;

	const activeToken = createMemo(() =>
		getActiveRedexToken(props.value(), caretPos()),
	);
	const activeFilterKey = createMemo<RedexFilterKey | null>(
		() => activeToken().key,
	);

	const matchingFilterDefs = createMemo(() => {
		const token = activeToken();
		if (token.key || !token.tokenLower) return REDEX_FILTER_DEFS;
		if (token.hasColon) return [];
		return REDEX_FILTER_DEFS.filter((d) =>
			`${d.key}:`.startsWith(token.tokenLower),
		);
	});

	const previewFilterKey = createMemo<RedexFilterKey | null>(
		() => hoveredFilter() ?? activeFilterKey(),
	);

	const panelDef = createMemo(() => {
		const key = previewFilterKey();
		return key ? REDEX_FILTER_DEFS.find((d) => d.key === key) : undefined;
	});

	const panelValues = createMemo(() => {
		const def = panelDef();
		if (!def) return [];
		const token = activeToken();
		const needle =
			!hoveredFilter() && token.key === def.key ? token.valuePrefix : "";
		return def.values.filter(
			(v) =>
				!needle ||
				v.value.includes(needle) ||
				v.label.toLowerCase().includes(needle),
		);
	});

	const setEditorDocAndCaret = (nextValue: string, nextCaret: number) => {
		if (!view) return;
		const clamped = Math.max(0, Math.min(nextValue.length, nextCaret));
		syncingExternal = true;
		try {
			view.dispatch({
				changes: { from: 0, to: view.state.doc.length, insert: nextValue },
				selection: EditorSelection.cursor(clamped),
				scrollIntoView: true,
			});
		} finally {
			syncingExternal = false;
		}
		setCaretPos(clamped);
	};

	const selectFilterKey = (key: RedexFilterKey) => {
		const raw = view ? view.state.doc.toString() : props.value();
		const token = getActiveRedexToken(raw, caretPos());
		const { nextValue, nextCaret } = applyRedexTokenCompletion(
			raw,
			token,
			`${key}:`,
			false,
		);
		setEditorDocAndCaret(nextValue, nextCaret);
		setHoveredFilter(null);
		setHoveredIdx(0);
		setOpen(true);
		props.onChange(nextValue);
		view?.focus();
	};

	const selectFilterValue = (key: RedexFilterKey, value: string) => {
		const raw = view ? view.state.doc.toString() : props.value();
		const token = getActiveRedexToken(raw, caretPos());
		const { nextValue, nextCaret } = applyRedexTokenCompletion(
			raw,
			token,
			`${key}:${value}`,
			true,
		);
		setEditorDocAndCaret(nextValue, nextCaret);
		setHoveredFilter(null);
		setHoveredIdx(0);
		props.onChange(nextValue);
		view?.focus();
	};

	const applyPreset = (query: string) => {
		const next = `${query} `;
		setEditorDocAndCaret(next, next.length);
		setHoveredFilter(null);
		setOpen(false);
		props.onChange(next);
		view?.focus();
	};

	const clearQuery = () => {
		setEditorDocAndCaret("", 0);
		setHoveredFilter(null);
		setHoveredIdx(0);
		props.onChange("");
		view?.focus();
	};

	const isKeyPrefixMode = createMemo(() => {
		const token = activeToken();
		return !token.key && !token.hasColon && token.tokenLower.length > 0;
	});

	const keyboardOptions = createMemo<KeyboardOption[]>(() => {
		const key = activeFilterKey();
		if (key) {
			const def = REDEX_FILTER_DEFS.find((d) => d.key === key);
			if (!def) return [];
			const needle = activeToken().valuePrefix;
			return def.values
				.filter(
					(v) =>
						!needle ||
						v.value.includes(needle) ||
						v.label.toLowerCase().includes(needle),
				)
				.map((v) => ({
					id: `${key}-${v.value}`,
					onSelect: () => selectFilterValue(key, v.value),
				}));
		}

		if (isKeyPrefixMode()) {
			return matchingFilterDefs().map((d) => ({
				id: `key-${d.key}`,
				onSelect: () => selectFilterKey(d.key),
			}));
		}

		return [];
	});

	const hasDropdown = createMemo(() => {
		if (!open()) return false;
		const token = activeToken();
		if (token.key) return true;
		if (!token.tokenLower) return true;
		return matchingFilterDefs().length > 0;
	});

	createEffect(() => {
		const len = keyboardOptions().length;
		if (hoveredIdx() >= len) setHoveredIdx(0);
	});

	onMount(() => {
		const host = mountEl();
		if (!host) return;

		const state = EditorState.create({
			doc: props.value(),
			extensions: [
				redexSearchTheme,
				placeholder("Filter redexes…"),
				history(),
				singleLineTransactionFilter,
				redexSearchDecorationsPlugin,
				EditorView.atomicRanges.of(
					(editorView) =>
						editorView.plugin(redexSearchDecorationsPlugin)?.atomicRanges ??
						RangeSet.empty,
				),
				EditorView.contentAttributes.of({
					role: "combobox",
					"aria-label": "Filter redexes",
					"aria-multiline": "false",
					"aria-autocomplete": "list",
					spellcheck: "false",
				}),
				Prec.highest(
					keymap.of([
						{
							key: "Backspace",
							run: (editorView) => {
								const sel = editorView.state.selection.main;
								if (!sel.empty) return false;
								const range = getAtomicChipDeleteRange(
									editorView.state.doc.toString(),
									sel.head,
									"backward",
								);
								if (!range) return false;
								editorView.dispatch({
									changes: { from: range.from, to: range.to, insert: "" },
									selection: EditorSelection.cursor(range.from),
									userEvent: "delete.backward",
								});
								return true;
							},
						},
						{
							key: "Delete",
							run: (editorView) => {
								const sel = editorView.state.selection.main;
								if (!sel.empty) return false;
								const range = getAtomicChipDeleteRange(
									editorView.state.doc.toString(),
									sel.head,
									"forward",
								);
								if (!range) return false;
								editorView.dispatch({
									changes: { from: range.from, to: range.to, insert: "" },
									selection: EditorSelection.cursor(range.from),
									userEvent: "delete.forward",
								});
								return true;
							},
						},
						{
							key: "ArrowDown",
							run: () => {
								const list = keyboardOptions();
								if (!hasDropdown() || list.length === 0) return false;
								setHoveredIdx((i) => (i + 1) % list.length);
								return true;
							},
						},
						{
							key: "ArrowUp",
							run: () => {
								const list = keyboardOptions();
								if (!hasDropdown() || list.length === 0) return false;
								setHoveredIdx((i) => (i - 1 + list.length) % list.length);
								return true;
							},
						},
						{
							key: "Tab",
							run: () => {
								const list = keyboardOptions();
								if (!hasDropdown() || list.length === 0) return false;
								const picked = list[hoveredIdx()];
								if (!picked) return false;
								picked.onSelect();
								return true;
							},
						},
						{
							key: "Enter",
							run: (editorView) => {
								const list = keyboardOptions();
								if (hasDropdown() && list.length > 0) {
									const picked = list[hoveredIdx()];
									if (picked) {
										picked.onSelect();
										return true;
									}
								}
								setOpen(false);
								// Append a space if the caret sits right at the end of a valid filter so it locks into an atomic chip.
								const raw = editorView.state.doc.toString();
								const head = editorView.state.selection.main.head;
								const tok = getActiveRedexToken(raw, head);
								if (
									tok.key &&
									head === tok.end &&
									canonicalizeRedexFilterToken(tok.raw) &&
									!(tok.end < raw.length && /\s/.test(raw[tok.end] ?? ""))
								) {
									const next = `${raw.slice(0, tok.end)} ${raw.slice(tok.end)}`;
									setEditorDocAndCaret(next, tok.end + 1);
									props.onChange(next);
								}
								return true;
							},
						},
						{
							key: "Escape",
							run: (editorView) => {
								if (open()) {
									setOpen(false);
									setHoveredFilter(null);
									return true;
								}
								if (editorView.state.doc.length > 0) {
									clearQuery();
									return true;
								}
								editorView.contentDOM.blur();
								return true;
							},
						},
					]),
				),
				keymap.of([...defaultKeymap, ...historyKeymap]),
				EditorView.updateListener.of((update) => {
					if (update.focusChanged) {
						if (update.view.hasFocus) {
							setCaretPos(update.state.selection.main.head);
							setOpen(true);
						} else {
							setOpen(false);
							setHoveredFilter(null);
						}
					}
					if (update.selectionSet) {
						setCaretPos(update.state.selection.main.head);
					}
					if (update.docChanged) {
						const next = update.state.doc.toString();
						setCaretPos(update.state.selection.main.head);
						if (!syncingExternal) {
							if (update.view.hasFocus) setOpen(true);
							setHoveredIdx(0);
							props.onChange(next);
						}
					}
				}),
			],
		});

		view = new EditorView({ state, parent: host });
		setCaretPos(view.state.selection.main.head);
	});

	// Keep CM6 synced when external callers reset the query (e.g. "Clear filter").
	createEffect(
		on(
			() => props.value(),
			(nextValue) => {
				if (!view) return;
				if (view.state.doc.toString() === nextValue) return;
				setEditorDocAndCaret(nextValue, nextValue.length);
			},
		),
	);

	onCleanup(() => {
		view?.destroy();
		view = null;
	});

	return (
		<div
			ref={setContainerEl}
			class="search-container redex-search-container"
			data-focus-ring-target
			onMouseDown={(e) => {
				const target = e.target as HTMLElement | null;
				if (target?.closest("button") || target?.closest(".cm-editor")) return;
				e.preventDefault();
				view?.focus();
				setOpen(true);
			}}
		>
			<div class="search-input redex-search-editor" ref={setMountEl} />
			<Show when={props.value().length > 0}>
				<button
					type="button"
					class="redex-search-clear"
					aria-label="Clear filter"
					title="Clear filter"
					onMouseDown={(e) => e.preventDefault()}
					onClick={clearQuery}
				>
					<Icon src={icX} alt="" color="currentColor" />
				</button>
			</Show>
			<Icon src={icSearch} alt="" />
			<Portal mount={overlayMount()}>
				<Show when={hasDropdown()}>
					<div
						ref={setDropdownEl}
						class="floating"
						style={{
							position: floating.strategy,
							top: `${floating.y ?? 0}px`,
							left: `${floating.x ?? 0}px`,
							width: "min(520px, calc(100vw - 16px))",
							"z-index": 2000,
						}}
					>
						<div
							class="search-autocomplete redex-search-autocomplete"
							onMouseDown={(e) => e.preventDefault()}
						>
							<div class="side left">
								<h3 class="dim">filters</h3>
								<ul
									class="filters-list"
									onMouseLeave={() => setHoveredFilter(null)}
								>
									<For each={matchingFilterDefs()}>
										{(def, idx) => {
											const isHovered = () =>
												hoveredFilter() === def.key ||
												(!hoveredFilter() && activeFilterKey() === def.key) ||
												(isKeyPrefixMode() && idx() === hoveredIdx());
											return (
												<li
													class="filter-item"
													classList={{ hovered: isHovered() }}
													onMouseEnter={() => {
														setHoveredFilter(def.key);
														if (isKeyPrefixMode()) setHoveredIdx(idx());
													}}
													onMouseDown={(e) => {
														e.preventDefault();
														selectFilterKey(def.key);
													}}
												>
													<div class="filter-label">{def.label}</div>
													<div class="filter-desc dim">{def.desc}</div>
												</li>
											);
										}}
									</For>
								</ul>
							</div>
							<div class="side right">
								<Show
									when={panelDef()}
									fallback={
										<>
											<header class="presets-header">
												<h3 class="dim">preset searches</h3>
											</header>
											<ul class="presets-list">
												<For each={REDEX_SEARCH_PRESETS}>
													{(preset) => (
														<li
															class="preset-item"
															onMouseDown={(e) => {
																e.preventDefault();
																applyPreset(preset.query);
															}}
														>
															<div class="preset-label">{preset.label}</div>
															<div
																class="preset-desc dim"
																style="margin-top:2px"
															>
																<PresetPreview query={preset.query} />
															</div>
														</li>
													)}
												</For>
											</ul>
										</>
									}
								>
									{(def) => (
										<>
											<h3 class="dim">{def().key}</h3>
											<ul class="filters-list">
												<For each={panelValues()}>
													{(item, idx) => {
														const isActive = () =>
															!hoveredFilter() &&
															activeFilterKey() === def().key &&
															idx() === hoveredIdx();
														return (
															<li
																class="filter-item"
																classList={{ hovered: isActive() }}
																onMouseEnter={() => setHoveredIdx(idx())}
																onMouseDown={(e) => {
																	e.preventDefault();
																	selectFilterValue(def().key, item.value);
																}}
															>
																<div class="filter-label">{item.label}</div>
																<div class="filter-desc dim">
																	{item.description}
																</div>
															</li>
														);
													}}
												</For>
											</ul>
											<Show when={panelValues().length === 0}>
												<div
													class="dim"
													style="text-align: center; padding: 16px;"
												>
													no matching values
												</div>
											</Show>
										</>
									)}
								</Show>
							</div>
						</div>
					</div>
				</Show>
			</Portal>
		</div>
	);
}
