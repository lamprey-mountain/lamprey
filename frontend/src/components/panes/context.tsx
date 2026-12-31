import {
	type Accessor,
	batch,
	createContext,
	createEffect,
	createMemo,
	createSignal,
	For,
	type JSX,
	Match,
	onCleanup,
	onMount,
	Show,
	Switch,
	useContext,
} from "solid-js";
import { createStore, reconcile, unwrap } from "solid-js/store";
import { createDropdown } from "@/atoms/Dropdown";
import { Icon } from "@/atoms/Icon";
import { PaneResizeHandle } from "@/atoms/Resizable";
import { createTooltip } from "@/atoms/Tooltip";
import { createKeybinds } from "@/lib/keybinds";
import type { Sprite } from "@/lib/sprites";
import { icX } from "@/utils/icons";
import {
	CornerSplitGrip,
	createCornerSplitController,
} from "./CornerSplitGrip";
import { createPaneDragController } from "./PaneDragMove";
import { createPaneRightDragResizeController } from "./PaneRightDragResize";
import {
	addChildToParent,
	canSplitAxis,
	clampRatio,
	collectRatios,
	collectSizes,
	countLeaves,
	findNode,
	findParentSplit,
	isSplitNode,
	minPaneSize,
	moveLeafNode,
	normalizeTree,
	removePane,
	type SplitPaneNode,
	snapshotNodeMetrics,
	swapLeafNodes,
} from "./tree";

export type PanePlacement = "top" | "bottom" | "left" | "right";

export type PaneNode<P> = {
	id: number;
	size?: number;
	ratio?: number;
} & (
	| { type: "split_horizontal"; children: PaneNode<P>[] }
	| { type: "split_vertical"; children: PaneNode<P>[] }
	| { type: "leaf"; data: P }
);

export type PaneCreate<P> = {
	id?: number;
	parentId?: number;
	size?: number;
	ratio?: number;
} & (
	| { type: "split_horizontal" }
	| { type: "split_vertical" }
	| { type: "leaf"; data: P }
);

export type PaneDirection = "horizontal" | "vertical";

export type PaneSplitOptions = {
	ratio?: number;
	size?: number;
};

export type PaneTypeMeta = {
	label: string;
	icon?: Sprite;
};

export type PanesState<P> = {
	root: PaneNode<P> | undefined;
	maximizedPaneId: Accessor<number | null>;

	create(create: PaneCreate<P>): void;
	close(id: number): void;
	resize(id: number, size: number): void;
	find(predicate: (node: PaneNode<P>) => boolean): PaneNode<P> | undefined;
	update(
		id: number,
		update: { type?: PaneNode<P>["type"]; size?: number; data?: P },
	): void;
	split(
		targetId: number,
		newPane: PaneCreate<P>,
		direction: PaneDirection,
		options?: PaneSplitOptions,
	): void;
	toggleMaximize(id: number): void;
	restoreMaximize(): void;
	/** close all panes */
	closeAll(): void;
};

export type TemplateProps<P, T extends string> = {
	type: T;
	children: (pane: PaneNode<P> & { data: P }) => JSX.Element;
};

export const PanesContext = createContext<PanesState<any>>();

export type PaneTemplateProps<P> = {
	pane: PaneNode<P> & { data: P };
	setHeaderExtra: (el: JSX.Element) => void;
};

export type PanesProps<P> = {
	types: Record<string, (props: PaneTemplateProps<P>) => JSX.Element>;
	meta?: Record<string, PaneTypeMeta>;
};

const defaultLabel = (key: string) =>
	key.replace("script_", "").replace(/_/g, " ");

export function createPanes<P extends { type: string }>(props: PanesProps<P>) {
	const [treeState, setTreeState] = createStore<{
		root: PaneNode<P> | undefined;
	}>({ root: undefined });
	const root = () => treeState.root;
	const setRootTree = (next: PaneNode<P> | undefined) => {
		if (next === undefined) {
			setTreeState("root", undefined);
		} else {
			setTreeState("root", reconcile(next, { key: "id" }));
		}
	};
	const [paneSizes, setPaneSizes] = createStore<
		Record<number, number | undefined>
	>({});
	const [paneRatios, setPaneRatios] = createStore<
		Record<number, number | undefined>
	>({});
	const [maximizedPaneId, setMaximizedPaneId] = createSignal<number | null>(
		null,
	);
	const [activePaneId, setActivePaneId] = createSignal<number | null>(null);
	const paneElements = new Map<number, HTMLDivElement>();
	let containerRef: HTMLDivElement | undefined;
	let nextPaneId = 1;

	const getNodeSize = (node: PaneNode<P>): number | undefined =>
		paneSizes[node.id];

	const getNodeRatio = (node: PaneNode<P>): number | undefined =>
		paneRatios[node.id];

	const commitRoot = (next: PaneNode<P> | undefined) => {
		const normalized = normalizeTree(next, true);
		batch(() => {
			setRootTree(normalized);
			setPaneSizes(reconcile(collectSizes(normalized)));
			setPaneRatios(reconcile(collectRatios(normalized)));
		});
	};

	const assignPaneId = (): number => {
		const id = nextPaneId++;
		const isUsed = (node: PaneNode<P>): boolean => {
			if (node.id === id) return true;
			return isSplitNode(node) && node.children.some(isUsed);
		};

		const r = root();
		if (r && isUsed(r)) {
			return assignPaneId();
		}
		return id;
	};

	const templates = new Map<
		string,
		(props: PaneTemplateProps<P>) => JSX.Element
	>();
	for (const [type, template] of Object.entries(props.types)) {
		templates.set(type, template);
	}

	const getMeta = (type: string): PaneTypeMeta =>
		props.meta?.[type] ?? { label: defaultLabel(type) };

	const leafCount = createMemo(() => countLeaves(root()));

	const data: PanesState<P> = {
		get root() {
			return root();
		},

		maximizedPaneId,

		create(create: PaneCreate<P>) {
			const id = create.id ?? assignPaneId();
			const pane: PaneNode<P> = {
				id,
				...create,
				...(isSplitNode(create) ? { children: [] } : {}),
			} as PaneNode<P>;

			batch(() => {
				if (create.size !== undefined) setPaneSizes(id, create.size);
				if (create.size === undefined && create.ratio !== undefined) {
					setPaneRatios(id, create.ratio);
				}
				if (create.parentId !== undefined) {
					const prev = unwrap(treeState.root);
					if (prev) {
						setRootTree(addChildToParent(prev, create.parentId, pane));
					}
				} else {
					setRootTree(pane);
				}
			});
		},

		close(id: number) {
			if (maximizedPaneId() === id) {
				setMaximizedPaneId(null);
			}
			const prev = unwrap(treeState.root);
			if (prev) {
				const withMetrics = snapshotNodeMetrics(
					prev,
					getNodeSize,
					getNodeRatio,
				);
				const next = removePane(withMetrics, id, getNodeRatio);
				commitRoot(next ?? undefined);
			}
			if (countLeaves(root()) <= 1) {
				setMaximizedPaneId(null);
			}
		},

		resize(id: number, size: number) {
			// Update only the reactive size store so root() stays referentially stable
			// and existing pane DOM nodes (including iframes & editors) never remount!
			const prev = root();
			if (!prev) return;
			const parent = findParentSplit(prev, id);
			batch(() => {
				setPaneSizes(id, size);
				setPaneRatios(id, undefined);
				if (
					parent &&
					parent.children.length === 2 &&
					parent.children.every(
						(c) => c.id === id || paneSizes[c.id] !== undefined,
					)
				) {
					const other = parent.children.find((c) => c.id !== id);
					if (other) {
						setPaneSizes(other.id, undefined);
					}
				}
			});
		},

		find(predicate: (node: PaneNode<P>) => boolean): PaneNode<P> | undefined {
			return findNode(root(), predicate);
		},

		update(
			id: number,
			update: { type?: PaneNode<P>["type"]; size?: number; data?: P },
		) {
			const prev = unwrap(treeState.root);
			if (!prev) return;
			const doUpdate = (node: PaneNode<P>): PaneNode<P> => {
				if (node.id === id) {
					return { ...node, ...update } as PaneNode<P>;
				}
				if (!isSplitNode(node)) return node;
				let changed = false;
				const children = node.children.map((c) => {
					const updated = doUpdate(c);
					if (updated !== c) changed = true;
					return updated;
				});
				return changed ? { ...node, children } : node;
			};
			setRootTree(doUpdate(prev));
		},

		split(
			targetId: number,
			newPane: PaneCreate<P>,
			direction: PaneDirection,
			options?: PaneSplitOptions,
		) {
			splitWithIds(
				targetId,
				newPane,
				direction,
				options,
				newPane.id ?? assignPaneId(),
				assignPaneId(),
			);
		},

		toggleMaximize(id: number) {
			setMaximizedPaneId((prev) => {
				if (prev === id) return null;
				return leafCount() > 1 ? id : null;
			});
		},

		restoreMaximize() {
			setMaximizedPaneId(null);
		},

		closeAll() {
			cornerSplit.cancel();
			paneDrag.cancel();
			rightDragResize.cancel();
			setMaximizedPaneId(null);
			commitRoot(undefined);
		},
	};

	const splitWithIds = (
		targetId: number,
		newPane: PaneCreate<P>,
		direction: PaneDirection,
		options: PaneSplitOptions | undefined,
		id: number,
		splitId: number,
	) => {
		const pane: PaneNode<P> = {
			id,
			...newPane,
			...(isSplitNode(newPane) ? { children: [] } : {}),
		} as PaneNode<P>;
		const clampedRatio =
			options?.ratio !== undefined ? clampRatio(options.ratio) : undefined;
		const explicitSize = clampedRatio === undefined ? options?.size : undefined;

		setMaximizedPaneId(null);
		const rawPrev = unwrap(treeState.root);
		if (!rawPrev) return;
		const prev = snapshotNodeMetrics(rawPrev, getNodeSize, getNodeRatio);
		const doSplit = (node: PaneNode<P>): PaneNode<P> => {
			if (node.id === targetId) {
				const parentRatio = getNodeRatio(node);
				const { size: parentSize, ratio: _r, ...restNode } = node;
				const firstChild: PaneNode<P> = {
					...restNode,
					...(clampedRatio !== undefined
						? { ratio: clampedRatio }
						: explicitSize !== undefined
							? { size: explicitSize }
							: {}),
				} as PaneNode<P>;
				const secondChild: PaneNode<P> = {
					...pane,
					...(clampedRatio !== undefined ? { ratio: 1 - clampedRatio } : {}),
				} as PaneNode<P>;
				return {
					id: splitId,
					...(parentSize !== undefined ? { size: parentSize } : {}),
					...(parentRatio !== undefined ? { ratio: parentRatio } : {}),
					type:
						direction === "horizontal" ? "split_horizontal" : "split_vertical",
					children: [firstChild, secondChild],
				} as PaneNode<P>;
			}
			if (!isSplitNode(node)) return node;
			let changed = false;
			const children = node.children.map((c) => {
				const updated = doSplit(c);
				if (updated !== c) changed = true;
				return updated;
			});
			if (!changed) return node;
			const ratio = getNodeRatio(node);
			return {
				...node,
				...(ratio !== undefined ? { ratio } : {}),
				children,
			};
		};
		commitRoot(doSplit(prev));
	};

	const cornerSplit = createCornerSplitController<P>({
		getContainerEl: () => containerRef,
		createSplit: (targetId, targetData, direction, ratio) => {
			const newPaneId = assignPaneId();
			const splitId = assignPaneId();
			splitWithIds(
				targetId,
				{ id: newPaneId, type: "leaf", data: targetData },
				direction,
				{ ratio },
				newPaneId,
				splitId,
			);
			return { splitId, firstChildId: targetId, secondChildId: newPaneId };
		},
		resizeSplit: (firstChildId, secondChildId, ratio) => {
			batch(() => {
				setPaneRatios(firstChildId, ratio);
				setPaneRatios(secondChildId, 1 - ratio);
			});
		},
		cancelSplit: (secondChildId) => {
			data.close(secondChildId);
		},
	});

	const paneDrag = createPaneDragController({
		getContainerEl: () => containerRef,
		onDrop: (sourceId, targetId, zone) => {
			const rawPrev = unwrap(treeState.root);
			if (!rawPrev) return;
			const prev = snapshotNodeMetrics(rawPrev, getNodeSize, getNodeRatio);
			if (zone === "center") {
				const swapped = swapLeafNodes(prev, sourceId, targetId, getNodeRatio);
				if (swapped) commitRoot(swapped);
				return;
			}
			const targetEl = paneElements.get(targetId);
			if (!targetEl) return;
			const rect = targetEl.getBoundingClientRect();
			const axis =
				zone === "left" || zone === "right" ? "horizontal" : "vertical";
			if (!canSplitAxis(axis, axis === "horizontal" ? rect.width : rect.height))
				return;
			const moved = moveLeafNode(
				prev,
				sourceId,
				targetId,
				zone,
				assignPaneId(),
				getNodeRatio,
			);
			if (moved) {
				setMaximizedPaneId(null);
				commitRoot(moved);
			}
		},
	});

	const rightDragResize = createPaneRightDragResizeController<P>({
		paneElements,
		getRoot: () => root(),
		getNodeSize,
		getNodeRatio,
		isDisabled: () => maximizedPaneId() !== null || leafCount() <= 1,
		resizePx: (id, px) => data.resize(id, px),
		resizeRatios: (updates) => {
			batch(() => {
				for (const u of updates) {
					setPaneRatios(u.id, u.ratio);
				}
			});
		},
	});

	const NodeView = (nodeProps: { node: PaneNode<P> }): JSX.Element => {
		let paneEl!: HTMLDivElement;
		createEffect(() => {
			const id = nodeProps.node.id;
			paneElements.set(id, paneEl);
			onCleanup(() => {
				if (paneElements.get(id) === paneEl) paneElements.delete(id);
			});
		});
		const paneType = () => {
			if (nodeProps.node.type === "leaf") return nodeProps.node.data.type;
			return nodeProps.node.type;
		};

		const isLeaf = () => nodeProps.node.type === "leaf";
		const isMaximized = () =>
			isLeaf() && maximizedPaneId() === nodeProps.node.id;
		const effectiveSize = () => getNodeSize(nodeProps.node);
		const effectiveRatio = () => getNodeRatio(nodeProps.node);
		const ratioWeight = () => {
			const r = effectiveRatio();
			return r !== undefined ? (r * 100).toFixed(3) : undefined;
		};

		const isDragSource = () =>
			isLeaf() && paneDrag.draggingId() === nodeProps.node.id;
		const dropZone = () => {
			if (!isLeaf()) return undefined;
			const h = paneDrag.hover();
			return h?.targetId === nodeProps.node.id ? h.zone : undefined;
		};

		return (
			<div
				ref={paneEl}
				class="pane-item"
				classList={{
					sized: effectiveSize() !== undefined,
					ratio:
						effectiveSize() === undefined && effectiveRatio() !== undefined,
					leaf: isLeaf(),
					maximized: isMaximized(),
					"drag-source": isDragSource(),
				}}
				data-pane-id={nodeProps.node.id}
				data-pane-leaf={isLeaf() ? "true" : undefined}
				data-pane-type={paneType()}
				style={{
					"--size":
						effectiveSize() !== undefined ? `${effectiveSize()}px` : undefined,
					"--ratio-weight": ratioWeight(),
				}}
				onMouseEnter={() => {
					if (isLeaf()) setActivePaneId(nodeProps.node.id);
				}}
				onFocusIn={() => {
					if (isLeaf()) setActivePaneId(nodeProps.node.id);
				}}
			>
				<Switch>
					<Match when={isSplitNode(nodeProps.node)}>
						<For each={(nodeProps.node as SplitPaneNode<P>).children}>
							{(child, index) => {
								const splitNode = () => nodeProps.node as SplitPaneNode<P>;
								const axis = () =>
									splitNode().type === "split_horizontal"
										? "horizontal"
										: "vertical";
								const prevChild = () => splitNode().children[index() - 1];
								const resizeNext = () => {
									const prev = prevChild();
									return (
										(prev ? getNodeSize(prev) : undefined) === undefined &&
										getNodeSize(child) !== undefined
									);
								};

								return (
									<>
										<Show when={index() > 0}>
											<PaneResizeHandle
												minSize={minPaneSize(axis())}
												isHorizontal={axis() === "horizontal"}
												resizeTarget={resizeNext() ? "next" : "prev"}
												onResize={(sz) => {
													const target = resizeNext() ? child : prevChild();
													if (target) data.resize(target.id, sz);
												}}
											/>
										</Show>
										<NodeView node={child} />
									</>
								);
							}}
						</For>
					</Match>
					<Match when={templates.get(paneType())}>
						{(template) => {
							const pane = nodeProps.node as PaneNode<P> & { data: P };
							let mousePress: PointerEvent | undefined;
							const [headerExtra, setHeaderExtra] =
								createSignal<JSX.Element>(null);
							const meta = () => getMeta(paneType());
							const [pickerEl, setPickerEl] = createSignal<HTMLDivElement>();
							const picker = createDropdown<string>({
								anchorEl: pickerEl,
								fitContent: true,
								required: true,
								enableWheel: false,
								get selected() {
									return paneType();
								},
								options: () =>
									[...templates.keys()].map((key) => {
										const m = getMeta(key);
										return {
											item: key,
											label: m.label,
											view: (
												<span class="pane-dropdown-option">
													<Show when={m.icon}>
														{(src) => (
															<Icon src={src()} alt="" color="currentColor" />
														)}
													</Show>
													<span>{m.label}</span>
												</span>
											),
										};
									}),
								onSelect(item) {
									if (item)
										data.update(pane.id, {
											data: { ...pane.data, type: item },
										});
								},
							});
							const closeTooltip = createTooltip({
								tip: () => "Close pane",
							});

							return (
								<>
									<header
										class="pane-header"
										classList={{ draggable: !isMaximized() && leafCount() > 1 }}
										onPointerDown={(e) => {
											if (isMaximized() || leafCount() <= 1) return;
											paneDrag.start(nodeProps.node.id, e);
										}}
									>
										<div
											ref={setPickerEl}
											class="pane-type-picker"
											data-focus-ring-target
										>
											<Show when={meta().icon}>
												{(src) => (
													<button
														type="button"
														class="pane-type-trigger"
														aria-label="Change pane type"
														onMouseDown={(e) => e.preventDefault()}
														onClick={picker.toggle}
													>
														<Icon
															class="pane-type-icon"
															src={src()}
															alt=""
															color="currentColor"
														/>
													</button>
												)}
											</Show>
											<picker.View />
										</div>
										<div class="pane-header-extra">{headerExtra()}</div>
										<div class="pane-header-actions">
											<button
												type="button"
												class="pane-header-btn close"
												aria-label="Close pane"
												ref={closeTooltip.content}
												onClick={[data.close, pane.id]}
											>
												<Icon src={icX} alt="" color="currentColor" />
											</button>
										</div>
									</header>
									<div
										class="pane-content"
										onPointerDown={(e) => {
											// Only mousedown has the click count; pointerdown has the id.
											mousePress = e.pointerType === "mouse" ? e : undefined;
										}}
										onMouseDown={(e) => {
											const press = mousePress;
											mousePress = undefined;
											if (!press || e.detail !== 2 || e.defaultPrevented) return;
											if (isMaximized() || leafCount() <= 1) return;
											paneDrag.start(nodeProps.node.id, press);
										}}
									>
										{template()({ pane, setHeaderExtra })}
									</div>
									<Show when={dropZone()}>
										{(zone) => (
											<div
												class="pane-drop-indicator"
												data-zone={zone()}
												aria-hidden="true"
											/>
										)}
									</Show>
									<Show when={!isMaximized()}>
										<CornerSplitGrip
											onStart={(e) => {
												const current = nodeProps.node as PaneNode<P> & {
													data: P;
												};
												cornerSplit.start(
													current.id,
													{ ...current.data },
													paneEl,
													e,
												);
											}}
										/>
									</Show>
								</>
							);
						}}
					</Match>
					<Match when={true}>no template!</Match>
				</Switch>
			</div>
		);
	};

	const RootView = (rootProps: { placeholder?: JSX.Element }) => {
		let pointerInside = false;

		onCleanup(() => {
			cornerSplit.cancel();
			paneDrag.cancel();
			rightDragResize.cancel();
		});

		onMount(() => {
			const listeners = new AbortController();
			const { signal } = listeners;
			onCleanup(() => listeners.abort());
			cornerSplit.mount(signal);
			paneDrag.mount(signal);
			rightDragResize.mount(signal);
			containerRef?.addEventListener(
				"pointerdown",
				rightDragResize.onPointerDown,
				{
					capture: true,
					signal,
				},
			);
			const keybinds = createKeybinds({
				"Ctrl-Space": (e) => {
					const currentMax = maximizedPaneId();
					if (currentMax !== null) {
						e.preventDefault();
						data.restoreMaximize();
						return;
					}

					const target = activePaneId();
					if (target !== null && leafCount() > 1) {
						e.preventDefault();
						data.toggleMaximize(target);
					}
				},
			});
			const onKeyDown = (e: KeyboardEvent) => {
				if (e.metaKey) return;
				const focusInside = Boolean(
					containerRef &&
						document.activeElement &&
						containerRef.contains(document.activeElement),
				);
				if (!pointerInside && !focusInside) return;
				if (
					maximizedPaneId() === null &&
					(activePaneId() === null || leafCount() <= 1)
				) {
					return;
				}
				keybinds(e);
			};
			window.addEventListener("keydown", onKeyDown, { capture: true });
			onCleanup(() =>
				window.removeEventListener("keydown", onKeyDown, { capture: true }),
			);
		});

		return (
			<PanesContext.Provider value={data}>
				<div
					ref={containerRef}
					class="pane-container"
					data-pane-cursor={
						rightDragResize.cursor() ??
						paneDrag.cursor() ??
						cornerSplit.cursor()
					}
					classList={{ "has-maximized": maximizedPaneId() !== null }}
					onMouseEnter={() => {
						pointerInside = true;
					}}
					onMouseLeave={() => {
						pointerInside = false;
					}}
				>
					<Show when={root()} fallback={rootProps.placeholder}>
						{(r) => <NodeView node={r()} />}
					</Show>
				</div>
			</PanesContext.Provider>
		);
	};

	const Template = (templateProps: TemplateProps<P, P["type"] & string>) => {
		templates.set(templateProps.type, templateProps.children as any);
		return null;
	};

	return {
		...data,
		root,
		Render: RootView,
		Template,
	};
}

export function usePanes<P>() {
	const ctx = useContext(PanesContext);
	if (!ctx) {
		throw new Error("usePanes must be used within a PanesProvider");
	}
	return ctx as PanesState<P>;
}
