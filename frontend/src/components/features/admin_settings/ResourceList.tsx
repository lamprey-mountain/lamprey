import { createIntersectionObserver } from "@solid-primitives/intersection-observer";
import {
	type Accessor,
	createMemo,
	createSignal,
	For,
	type JSX,
	Show,
} from "solid-js";
import { Icon } from "@/atoms/Icon";
import { Search } from "@/atoms/Search";
import { icMore } from "@/utils/icons";

export type ResourceColumn<T> = {
	label: string;
	value: (item: T) => string | number;
	count?: boolean;
	desc?: boolean;
};
const names = new Intl.Collator(undefined, {
	numeric: true,
	sensitivity: "base",
});

/**
 * shared layout for admin "resource" lists (users, rooms, media, ...)
 *
 * renders a search bar, filters, a table-ish header and a paginated list.
 * infinite scrolling is handled here; the caller only has to provide the
 * items and an `onLoadMore` callback.
 */
export function ResourceList<T>(props: {
	title: string;
	class: string;
	query: Accessor<string>;
	onSearch: (query: string) => void;
	placeholder?: string;
	autofocus?: boolean;
	filters?: JSX.Element;
	columns: ResourceColumn<T>[];
	initialSort?: string;
	itemName: (item: T) => string;
	items: Accessor<T[]>;
	itemKey: (item: T) => string;
	openMenu: (item: T, x: number, y: number) => void;
	rowProps?: (
		item: T,
		index: Accessor<number>,
	) => JSX.LiHTMLAttributes<HTMLLIElement>;
	renderItem: (item: T) => JSX.Element;
	hasMore?: Accessor<boolean>;
	onLoadMore?: () => void;
	loading?: Accessor<boolean>;
	empty?: string;
}) {
	const initial = props.columns.find((c) => c.label === props.initialSort);
	const [sort, setSort] = createSignal(
		initial ? { column: initial, desc: false } : undefined,
	);
	const toggleSort = (column: ResourceColumn<T>) =>
		setSort((prev) => ({
			column,
			desc: prev?.column === column ? !prev.desc : !!column.desc,
		}));
	const items = createMemo(() => {
		const rows = props.items();
		const order = sort();
		if (!order) return rows;
		const { value } = order.column;
		return [...rows].sort((a, b) => {
			const x = value(a),
				y = value(b);
			const cmp =
				typeof x === "number" && typeof y === "number"
					? x - y
					: names.compare(String(x), String(y));
			return order.desc ? -cmp : cmp;
		});
	});
	const [bottom, setBottom] = createSignal<Element | undefined>();

	createIntersectionObserver(
		() => (bottom() ? [bottom()!] : []),
		(entries) => {
			if (!props.hasMore?.()) return;
			for (const entry of entries) {
				if (entry.isIntersecting) props.onLoadMore?.();
			}
		},
	);

	const emptyText = () =>
		props.loading?.() ? "loading..." : (props.empty ?? "nothing here");

	return (
		<div class={`resource-table ${props.class}`}>
			<h2>{props.title}</h2>
			<div class="admin-filters">
				<Search
					placeholder={props.placeholder}
					value={props.query}
					onInput={props.onSearch}
					ref={(el) => {
						if (props.autofocus) queueMicrotask(() => el.focus());
					}}
				/>
				{props.filters}
			</div>
			<header>
				<For each={props.columns}>
					{(column) => (
						<button
							type="button"
							classList={{ count: column.count }}
							title={`Sort loaded ${props.title.toLowerCase()} by ${column.label}`}
							onClick={() => toggleSort(column)}
						>
							{column.label}
							<Show when={sort()?.column === column}>
								<span
									class="sort-chevron"
									role="img"
									aria-label={sort()?.desc ? "descending" : "ascending"}
									data-desc={sort()?.desc}
								/>
							</Show>
						</button>
					)}
				</For>
			</header>
			<Show
				when={items().length > 0}
				fallback={<div class="dim admin-empty">{emptyText()}</div>}
			>
				<ul>
					<For each={items()}>
						{(item, index) => (
							<li
								{...props.rowProps?.(item, index)}
								data-id={props.itemKey(item)}
								onContextMenu={(e) => {
									e.preventDefault();
									e.stopPropagation();
									props.openMenu(item, e.clientX, e.clientY);
								}}
							>
								{props.renderItem(item)}
								<button
									type="button"
									class="resource-options"
									aria-label={`Options for ${props.itemName(item)}`}
									onClick={(e) => {
										e.stopPropagation();
										const rect = e.currentTarget.getBoundingClientRect();
										props.openMenu(
											item,
											e.detail ? e.clientX : rect.left,
											e.detail ? e.clientY : rect.bottom,
										);
									}}
								>
									<Icon src={icMore} alt="" color="currentColor" />
								</button>
							</li>
						)}
					</For>
				</ul>
				<Show when={props.hasMore?.()}>
					<div class="admin-list-sentinel" ref={setBottom} />
				</Show>
			</Show>
		</div>
	);
}
