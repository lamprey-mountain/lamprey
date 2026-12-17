import {
	autoUpdate,
	flip,
	offset,
	type Placement,
	shift,
	size,
} from "@floating-ui/dom";
import { go } from "fuzzysort";
import { useFloating } from "solid-floating-ui";
import {
	createEffect,
	createSignal,
	createUniqueId,
	For,
	type JSX,
	Show,
	untrack,
	type VoidProps,
} from "solid-js";
import { Portal } from "solid-js/web";
import { createKeybinds } from "@/lib/keybinds";
import { Checkmark, XMark } from "./icons";

export type DropdownItem<T> = {
	item: T;
	label: string;
	view?: JSX.Element;
};

const DROPDOWN_PADDING = 16;

const ChevronDown = () => (
	<svg
		aria-hidden="true"
		width="16"
		height="16"
		viewBox="0 0 16 16"
		fill="none"
		xmlns="http://www.w3.org/2000/svg"
		class="dropdown-chevron"
	>
		<path
			d="M4 6L8 10L12 6"
			stroke="currentColor"
			stroke-width="2"
			stroke-linecap="round"
			stroke-linejoin="round"
		/>
	</svg>
);

function createSelect<T>() {
	const [getItems, setItems] = createSignal<Array<DropdownItem<T>>>([]);
	const [getFiltered, setFiltered] = createSignal<
		Array<Fuzzysort.KeyResult<DropdownItem<T>>>
	>([]);
	const [getFilter, setFilter] = createSignal("");
	const [getHovered, setHovered] = createSignal<DropdownItem<T>>();

	createEffect(() => {
		setFiltered(
			go(getFilter(), getItems(), {
				key: "label",
				all: true,
			}) as unknown as Array<Fuzzysort.KeyResult<DropdownItem<T>>>,
		);
		if (!getFiltered().some((i) => i.obj === getHovered())) {
			setHovered(getFiltered()?.[0]?.obj);
		}
	});

	return {
		getFiltered,
		getHovered,
		setItems,
		setFilter,
		setHovered,
		next() {
			const filtered = getFiltered();
			if (filtered.length === 0) return;
			const idx = filtered.findIndex((i) => i.obj === getHovered()!);
			setHovered(filtered[(idx + 1) % filtered.length].obj);
		},
		prev() {
			const filtered = getFiltered();
			if (filtered.length === 0) return;
			const idx = filtered.findIndex((i) => i.obj === getHovered()!);
			setHovered(filtered[(filtered.length + idx - 1) % filtered.length].obj);
		},
	};
}

export function createDropdown<T>(props: {
	selected?: T;
	required?: boolean;
	onSelect?: (item: T | null) => void;
	onInput?: (value: string) => void;
	onKeyDown?: (e: KeyboardEvent) => void;
	onBlur?: (e: FocusEvent) => void;
	ignoreMissingLabel?: boolean;
	options: () => Array<DropdownItem<T>>;
	mount?: Element | DocumentFragment | null;
	placeholder?: string;
	enableWheel?: boolean;
	placement?: Placement;
	tabNavigatesOptions?: boolean;
	fitContent?: boolean;
	anchorEl?: () => HTMLElement | undefined;
}) {
	const [shown, setShown] = createSignal(false);
	const [inputEl, setInputEl] = createSignal<HTMLInputElement>();
	const [dropdownEl, setDropdownEl] = createSignal<HTMLDivElement>();
	const [containerEl, setContainerEl] = createSignal<HTMLDivElement>();
	const [selected, setSelected] = createSignal<T | null>(
		props.selected ?? null,
	);
	const anchor = () => props.anchorEl?.() ?? containerEl();
	const position = useFloating(anchor, dropdownEl, {
		whileElementsMounted: autoUpdate,
		middleware: [
			offset({ mainAxis: -1 }),
			flip({ padding: DROPDOWN_PADDING }),
			shift({ padding: DROPDOWN_PADDING }),
			size({
				padding: DROPDOWN_PADDING,
				apply({ availableHeight, elements }) {
					Object.assign(elements.floating.style, {
						maxHeight: `${Math.max(0, availableHeight)}px`,
					});
				},
			}),
		],
		placement:
			props.placement ?? (props.fitContent ? "bottom-start" : "bottom"),
	});

	const selector = createSelect<T>();

	createEffect(() => {
		selector.setItems(props.options);
	});

	createEffect(() => {
		if (props.selected !== undefined) setSelected(() => props.selected!);
	});

	const select = (item: T | null) => {
		setSelected(() => item);
		const opt = props.options().find((i) => i.item === item);
		if (opt) {
			setValue(opt.label);
		} else if (!props.ignoreMissingLabel) {
			setValue("");
		}
		setShown(false);
		props.onSelect?.(item);
	};

	const binds = createKeybinds({
		ArrowUp: (e) => {
			e.preventDefault();
			if (shown()) {
				selector.prev();
			} else {
				const options = props.options();
				const idx = options.findIndex((i) => i.item === selected());
				const next = (options.length + idx - 1) % options.length;
				select(options[next]?.item);
			}
		},
		ArrowDown: (e) => {
			e.preventDefault();
			if (shown()) {
				selector.next();
			} else {
				const options = props.options();
				const idx = options.findIndex((i) => i.item === selected());
				const next = (idx + 1) % options.length;
				select(options[next]?.item);
			}
		},
		"Shift-Tab": (e) => {
			if (shown() && props.tabNavigatesOptions !== false) {
				e.preventDefault();
				selector.prev();
			}
		},
		Tab: (e) => {
			if (shown() && props.tabNavigatesOptions !== false) {
				e.preventDefault();
				selector.next();
			}
		},
		Escape: (e) => {
			if (shown()) {
				e.preventDefault();
				setShown(false);
			}
		},
		Enter: (e) => {
			const hovered = selector.getHovered();
			if (shown() && hovered) {
				e.preventDefault();
				select(hovered.item);
			}
		},
	});

	function handleWheel(e: WheelEvent) {
		e.preventDefault();
		if (props.enableWheel === false) return;
		const options = props.options();
		if (e.deltaY < 0) {
			if (shown()) {
				selector.prev();
			} else {
				const idx = options.findIndex((i) => i.item === selected());
				const next = (options.length + idx - 1) % options.length;
				select(options[next]?.item);
			}
		} else if (e.deltaY > 0) {
			if (shown()) {
				selector.next();
			} else {
				const idx = options.findIndex((i) => i.item === selected());
				const next = (idx + 1) % options.length;
				select(options[next]?.item);
			}
		}
	}

	const [value, setValue] = createSignal<string>("");
	createEffect((prev) => {
		const s = selected();
		if (s !== prev) {
			if (document.activeElement === inputEl()) return s;
			const opt = untrack(() => props.options()).find((i) => i.item === s);
			if (opt) {
				setValue(opt.label);
			} else if (!props.ignoreMissingLabel) {
				setValue("");
			}
		}
		return s;
	});

	const listboxId = createUniqueId();
	const optionId = (item: DropdownItem<T>) => `${listboxId}-opt-${item.label}`;

	const toggle = () => {
		if (shown()) {
			setShown(false);
		} else {
			inputEl()?.focus();
			setShown(true);
			selector.setFilter("");
		}
	};

	return {
		toggle,
		setSelected(t: T) {
			setSelected(() => t);
		},
		setValue(s: string) {
			setValue(s);
		},
		open() {
			setShown(true);
			selector.setFilter("");
		},
		focus() {
			inputEl()?.focus();
		},
		View(props2: { style?: string | JSX.CSSProperties; class?: string }) {
			return (
				<div
					ref={setContainerEl}
					class={`dropdown-container ${props2.class ?? ""}`}
					style={props2.style}
				>
					<input
						type="text"
						class="dropdown"
						ref={setInputEl}
						placeholder={props.placeholder ?? "select an item..."}
						value={value()}
						onClick={() => {
							setShown(true);
							selector.setFilter("");
						}}
						onBlur={(e) => {
							queueMicrotask(() => setShown(false));
							if (!props.ignoreMissingLabel) {
								const opt = props.options().find((i) => i.item === selected());
								if (opt) {
									setValue(opt.label);
								} else {
									setValue("");
								}
							}
							props.onBlur?.(e);
						}}
						onInput={(e) => {
							const { value } = e.target;
							setValue(value);
							selector.setFilter(value);
							if (value) setShown(true);
							props.onInput?.(value);
						}}
						onKeyDown={(e) => {
							binds(e);
							props.onKeyDown?.(e);
						}}
						onWheel={handleWheel}
						role="combobox"
						aria-autocomplete="list"
						aria-haspopup="listbox"
						aria-controls={shown() ? listboxId : undefined}
						aria-expanded={shown()}
						aria-activedescendant={
							selector.getHovered()
								? optionId(selector.getHovered()!)
								: undefined
						}
						style={{ width: "100%" }}
					/>
					<div
						class="dropdown-chevron-wrapper"
						onMouseDown={(e) => {
							e.preventDefault();
						}}
						onClick={toggle}
					>
						<ChevronDown />
					</div>
					<Portal mount={props.mount ?? document.body}>
						<Show when={shown()}>
							<menu
								ref={setDropdownEl}
								id={listboxId}
								class="dropdown-items floating"
								style={{
									"z-index": 999999,
									position: position.strategy,
									translate: `${position.x}px ${position.y}px`,
									...(props.fitContent
										? {
												"min-width": `${anchor()?.offsetWidth || 0}px`,
												width: "max-content",
												"max-width": "min(320px, 90vw)",
											}
										: {
												width: `${anchor()?.offsetWidth || 0}px`,
											}),
								}}
							>
								<ul>
									<For each={selector.getFiltered()} fallback={"no options"}>
										{(entry) => (
											<li
												id={optionId(entry.obj)}
												role="option"
												tabindex="-1"
												onMouseOver={() => selector.setHovered(entry.obj)}
												onMouseDown={(e) => {
													// TODO: handle click instead?
													// TODO: use pointer rather than mouse events
													e.preventDefault();
													select(entry.obj.item);
												}}
												classList={{
													hovered:
														entry.obj.item === selector.getHovered()?.item,
													selected: entry.obj.item === selected(),
												}}
												aria-selected={entry.obj.item === selected()}
											>
												{entry.obj.view ?? entry.obj.label}
											</li>
										)}
									</For>
								</ul>
							</menu>
						</Show>
					</Portal>
				</div>
			);
		},
	};
}

export function MultiDropdown<T>(
	props: VoidProps<{
		selected: T[];
		onSelect: (item: T) => void;
		onRemove: (item: T) => void;
		options: Array<DropdownItem<T>>;
		style?: string;
		placeholder?: string;
		mount?: Element | DocumentFragment | null;
		placement?: Placement;
	}>,
) {
	const [shown, setShown] = createSignal(false);
	const [inputEl, setInputEl] = createSignal<HTMLInputElement>();
	const [dropdownEl, setDropdownEl] = createSignal<HTMLDivElement>();
	const [containerEl, setContainerEl] = createSignal<HTMLDivElement>();

	const position = useFloating(containerEl, dropdownEl, {
		whileElementsMounted: autoUpdate,
		middleware: [
			offset({ mainAxis: -1 }),
			flip({ padding: DROPDOWN_PADDING }),
			shift({ padding: DROPDOWN_PADDING }),
			size({
				padding: DROPDOWN_PADDING,
				apply({ availableHeight, elements }) {
					Object.assign(elements.floating.style, {
						maxHeight: `${Math.max(0, availableHeight)}px`,
					});
				},
			}),
		],
		placement: props.placement ?? "bottom",
	});

	const selector = createSelect<T>();

	createEffect(() => {
		selector.setItems(props.options);
	});

	const binds = createKeybinds({
		"ArrowUp, Shift-Tab": (e) => {
			if (shown()) {
				e.preventDefault();
				selector.prev();
			}
		},
		"ArrowDown, Tab": (e) => {
			if (shown()) {
				e.preventDefault();
				selector.next();
			}
		},
		Escape: (e) => {
			if (shown()) {
				e.preventDefault();
				setShown(false);
			}
		},
		Enter: (e) => {
			e.preventDefault();
			if (shown()) {
				const hovered = selector.getHovered();
				if (hovered) {
					props.onSelect(hovered.item);
					selector.setFilter("");
					if (inputEl()) inputEl()!.value = "";
				}
			} else {
				setShown(true);
			}
		},
		Backspace: (_e) => {
			if (selector.getFiltered().length === 0 && props.selected.length > 0) {
				props.onRemove(props.selected[props.selected.length - 1]);
			}
		},
	});

	function select(item: T) {
		if (props.selected.includes(item)) {
			props.onRemove(item);
		} else {
			props.onSelect(item);
		}
		selector.setFilter("");
		if (inputEl()) inputEl()!.value = "";
	}

	const listboxId = createUniqueId();
	const optionId = (item: DropdownItem<T>) => `${listboxId}-opt-${item.label}`;

	return (
		<div
			ref={setContainerEl}
			class="dropdown multi-dropdown"
			onClick={() => inputEl()?.focus()}
			style={props.style}
		>
			<div class="multi-dropdown-selected">
				<For each={props.selected}>
					{(item) => (
						<span class="chip">
							{props.options.find((o) => o.item === item)?.label ?? "???"}
							<button
								type="button"
								class="button"
								onClick={(e) => {
									e.stopPropagation();
									props.onRemove(item);
								}}
							>
								<XMark seed={String(item)} />
							</button>
						</span>
					)}
				</For>
				<input
					ref={setInputEl}
					placeholder={props.selected.length === 0 ? props.placeholder : ""}
					onFocus={() => setShown(true)}
					onBlur={() => {
						queueMicrotask(() => setShown(false));
					}}
					onInput={(e) => {
						selector.setFilter(e.target.value);
						setShown(true);
					}}
					onKeyDown={binds}
					role="combobox"
					aria-autocomplete="list"
					aria-haspopup="listbox"
					aria-controls={shown() ? listboxId : undefined}
					aria-expanded={shown()}
					aria-activedescendant={
						selector.getHovered() ? optionId(selector.getHovered()!) : undefined
					}
				/>
			</div>
			<div
				class="dropdown-chevron-wrapper"
				onClick={(e) => {
					e.stopPropagation();
					setShown(!shown());
				}}
			>
				<ChevronDown />
			</div>
			<Portal mount={props.mount ?? document.body}>
				<Show when={shown()}>
					<menu
						ref={setDropdownEl}
						id={listboxId}
						class="dropdown-items floating"
						style={{
							"z-index": 999999,
							position: position.strategy,
							translate: `${position.x}px ${position.y}px`,
							width: `${containerEl()?.parentElement?.offsetWidth || 0}px`,
						}}
					>
						<ul>
							<For each={selector.getFiltered()} fallback={"no options"}>
								{(entry) => (
									<li
										id={optionId(entry.obj)}
										role="option"
										tabindex="-1"
										onMouseOver={() => selector.setHovered(entry.obj)}
										onMouseDown={(e) => {
											e.preventDefault();
											e.stopPropagation();
											select(entry.obj.item);
										}}
										classList={{
											hovered: entry.obj.item === selector.getHovered()?.item,
											selected2: props.selected.includes(entry.obj.item),
										}}
										aria-selected={props.selected.includes(entry.obj.item)}
										style={{
											display: "flex",
										}}
									>
										<Show when={props.selected.includes(entry.obj.item)}>
											<Checkmark
												seed={entry.obj.label}
												style={{
													filter:
														"invert(0.5) sepia(1) saturate(3) hue-rotate(220deg)",
												}}
											/>
										</Show>
										{entry.obj.view ?? entry.obj.label}
									</li>
								)}
							</For>
						</ul>
					</menu>
				</Show>
			</Portal>
		</div>
	);
}

export type DropdownProps<T> = {
	selected?: T;
	required?: boolean;
	onSelect?: (item: T | null) => void;
	options: Array<DropdownItem<T>>;
	style?: string;
	mount?: Element | DocumentFragment | null;
	ignoreMissingLabel?: boolean;
	placeholder?: string;
	enableWheel?: boolean; // FIXME: this causes a lot of issues and accidental retriggerings
	placement?: Placement;
	fitContent?: boolean;
	anchorEl?: () => HTMLElement | undefined;
};

// TODO: typescript, onSelect should be T instead of T | null if required is true
export function Dropdown<T>(props: VoidProps<DropdownProps<T>>) {
	const dropdown = createDropdown<T>({
		get selected() {
			return props.selected;
		},
		required: props.required,
		onSelect: props.onSelect,
		options: () => props.options,
		mount: props.mount,
		ignoreMissingLabel: props.ignoreMissingLabel,
		placeholder: props.placeholder,
		enableWheel: props.enableWheel,
		placement: props.placement,
		fitContent: props.fitContent,
		anchorEl: props.anchorEl,
	});

	return <dropdown.View style={props.style} />;
}
