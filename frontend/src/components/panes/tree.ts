import type { PaneNode } from "./context";
import type { PaneDropZone } from "./PaneDragMove";

export const MIN_PANE_WIDTH_PX = 160;
export const MIN_PANE_HEIGHT_PX = 110;
export const MIN_SPLIT_RATIO = 0.15;
export const MAX_SPLIT_RATIO = 1 - MIN_SPLIT_RATIO;
const EQUAL_SPLIT_RATIO = 0.5;

export const minPaneSize = (axis: "horizontal" | "vertical") =>
	axis === "horizontal" ? MIN_PANE_WIDTH_PX : MIN_PANE_HEIGHT_PX;

export const canSplitAxis = (axis: "horizontal" | "vertical", sizePx: number) =>
	sizePx >= 2 * minPaneSize(axis);

export const clampRatio = (ratio: number) =>
	Math.max(MIN_SPLIT_RATIO, Math.min(MAX_SPLIT_RATIO, ratio));

export const clampSplitRatio = (
	ratio: number,
	axis: "horizontal" | "vertical",
	totalPx: number,
) => {
	const minRatio = Math.min(
		EQUAL_SPLIT_RATIO,
		Math.max(MIN_SPLIT_RATIO, minPaneSize(axis) / totalPx),
	);
	const maxRatio = 1 - minRatio;
	return Math.max(minRatio, Math.min(maxRatio, ratio));
};

export type SplitPaneNode<P> = Extract<
	PaneNode<P>,
	{ type: "split_horizontal" | "split_vertical" }
>;

export const isSplitNode = <T extends { type: string }>(
	node: T,
): node is Extract<T, { type: "split_horizontal" | "split_vertical" }> =>
	node.type === "split_horizontal" || node.type === "split_vertical";

export type RatioLookup<P> = (node: PaneNode<P>) => number | undefined;

const mapChildrenShared = <P>(
	children: PaneNode<P>[],
	fn: (child: PaneNode<P>) => PaneNode<P>,
): PaneNode<P>[] => {
	let changed = false;
	const next = children.map((child) => {
		const updated = fn(child);
		if (updated !== child) changed = true;
		return updated;
	});
	return changed ? next : children;
};

export const addChildToParent = <P>(
	root: PaneNode<P>,
	parentId: number,
	child: PaneNode<P>,
): PaneNode<P> => {
	if (!isSplitNode(root)) return root;
	if (root.id === parentId) {
		return {
			...root,
			children: [...root.children, child],
		};
	}
	const nextChildren = mapChildrenShared(root.children, (c) =>
		addChildToParent(c, parentId, child),
	);
	return nextChildren === root.children
		? root
		: { ...root, children: nextChildren };
};

export const removePane = <P>(
	root: PaneNode<P>,
	paneId: number,
	getRatio: RatioLookup<P>,
): PaneNode<P> | null => {
	if (root.id === paneId) return null;
	if (!isSplitNode(root)) return root;
	let changed = false;
	const newChildren: PaneNode<P>[] = [];
	for (const c of root.children) {
		const updated = removePane(c, paneId, getRatio);
		if (updated !== c) changed = true;
		if (updated !== null) newChildren.push(updated);
	}
	if (!changed) return root;
	if (newChildren.length === 0) return null;
	if (newChildren.length === 1) {
		const survivor = newChildren[0];
		const parentRatio = getRatio(root);
		const { size: _s, ratio: _r, ...rest } = survivor;
		return {
			...rest,
			...(root.size !== undefined ? { size: root.size } : {}),
			...(parentRatio !== undefined ? { ratio: parentRatio } : {}),
		} as PaneNode<P>;
	}
	const ratio = getRatio(root);
	return {
		...root,
		...(ratio !== undefined ? { ratio } : {}),
		children: newChildren,
	};
};

export const normalizeTree = <P>(
	node: PaneNode<P> | undefined,
	isRoot = true,
): PaneNode<P> | undefined => {
	if (!node) return undefined;
	let current = node;
	if (isRoot && (current.size !== undefined || current.ratio !== undefined)) {
		const { size: _s, ratio: _r, ...rest } = current;
		current = rest as PaneNode<P>;
	}
	if (!isSplitNode(current)) return current;
	let changed = current !== node;
	const children: PaneNode<P>[] = [];
	for (const c of current.children) {
		const updated = normalizeTree(c, false);
		if (updated !== c) changed = true;
		if (updated !== undefined) children.push(updated);
	}
	if (children.length >= 2 && children.every((c) => c.size !== undefined)) {
		const last = children[children.length - 1];
		const { size: _s, ...rest } = last;
		children[children.length - 1] = rest as PaneNode<P>;
		changed = true;
	}
	return changed ? ({ ...current, children } as PaneNode<P>) : current;
};

export const collectSizes = <P>(
	node: PaneNode<P> | undefined,
	out: Record<number, number> = {},
): Record<number, number> => {
	if (!node) return out;
	if (node.size !== undefined) {
		out[node.id] = node.size;
	}
	if (!isSplitNode(node)) return out;
	for (const child of node.children) {
		collectSizes(child, out);
	}
	return out;
};

export const collectRatios = <P>(
	node: PaneNode<P> | undefined,
	out: Record<number, number> = {},
): Record<number, number> => {
	if (!node) return out;
	if (node.size === undefined && node.ratio !== undefined) {
		out[node.id] = node.ratio;
	}
	if (!isSplitNode(node)) return out;
	for (const child of node.children) {
		collectRatios(child, out);
	}
	return out;
};

export const findParentSplit = <P>(
	node: PaneNode<P> | undefined,
	childId: number,
): SplitPaneNode<P> | undefined => {
	if (!node || !isSplitNode(node)) return undefined;
	for (const child of node.children) {
		if (child.id === childId) return node;
		const found = findParentSplit(child, childId);
		if (found) return found;
	}
	return undefined;
};

export const snapshotNodeMetrics = <P>(
	node: PaneNode<P>,
	getSize: (n: PaneNode<P>) => number | undefined,
	getRatio: (n: PaneNode<P>) => number | undefined,
): PaneNode<P> => {
	const size = getSize(node);
	const ratio = size === undefined ? getRatio(node) : undefined;
	const metricsChanged = node.size !== size || node.ratio !== ratio;
	if (isSplitNode(node)) {
		const nextChildren = mapChildrenShared(node.children, (c) =>
			snapshotNodeMetrics(c, getSize, getRatio),
		);
		if (!metricsChanged && nextChildren === node.children) {
			return node;
		}
		const { size: _s, ratio: _r, ...rest } = node;
		return {
			...rest,
			...(size !== undefined ? { size } : {}),
			...(ratio !== undefined ? { ratio } : {}),
			children: nextChildren,
		} as PaneNode<P>;
	}
	if (!metricsChanged) return node;
	const { size: _s, ratio: _r, ...rest } = node;
	return {
		...rest,
		...(size !== undefined ? { size } : {}),
		...(ratio !== undefined ? { ratio } : {}),
	} as PaneNode<P>;
};

export const countLeaves = <P>(node: PaneNode<P> | undefined): number => {
	if (!node) return 0;
	if (node.type === "leaf") return 1;
	return node.children.reduce((acc, child) => acc + countLeaves(child), 0);
};

export const findNode = <P>(
	node: PaneNode<P> | undefined,
	predicate: (n: PaneNode<P>) => boolean,
): PaneNode<P> | undefined => {
	if (!node) return undefined;
	if (predicate(node)) return node;
	if (!isSplitNode(node)) return undefined;
	for (const child of node.children) {
		const found = findNode(child, predicate);
		if (found) return found;
	}
	return undefined;
};

export const swapLeafNodes = <P>(
	root: PaneNode<P>,
	sourceId: number,
	targetId: number,
	getRatio: RatioLookup<P>,
): PaneNode<P> | undefined => {
	if (sourceId === targetId) return undefined;
	const source = findNode(root, (n) => n.id === sourceId);
	const target = findNode(root, (n) => n.id === targetId);
	if (!source || !target || source.type !== "leaf" || target.type !== "leaf") {
		return undefined;
	}
	const walk = (node: PaneNode<P>): PaneNode<P> => {
		if (node.id === sourceId) {
			const ratio = getRatio(node);
			return {
				id: target.id,
				type: "leaf",
				data: target.data,
				...(node.size !== undefined ? { size: node.size } : {}),
				...(ratio !== undefined ? { ratio } : {}),
			} as PaneNode<P>;
		}
		if (node.id === targetId) {
			const ratio = getRatio(node);
			return {
				id: source.id,
				type: "leaf",
				data: source.data,
				...(node.size !== undefined ? { size: node.size } : {}),
				...(ratio !== undefined ? { ratio } : {}),
			} as PaneNode<P>;
		}
		if (isSplitNode(node)) {
			const nextChildren = mapChildrenShared(node.children, walk);
			if (nextChildren === node.children) return node;
			const ratio = getRatio(node);
			return {
				...node,
				...(ratio !== undefined ? { ratio } : {}),
				children: nextChildren,
			};
		}
		return node;
	};
	return walk(root);
};

export const moveLeafNode = <P>(
	root: PaneNode<P>,
	sourceId: number,
	targetId: number,
	zone: Exclude<PaneDropZone, "center">,
	splitId: number,
	getRatio: RatioLookup<P>,
): PaneNode<P> | undefined => {
	if (sourceId === targetId) return undefined;
	const source = findNode(root, (n) => n.id === sourceId);
	if (!source || source.type !== "leaf") return undefined;

	const withoutSource = removePane(root, sourceId, getRatio);
	if (!withoutSource) return undefined;

	const { size: _s, ratio: _r, ...cleanSource } = source;
	const splitType =
		zone === "left" || zone === "right" ? "split_horizontal" : "split_vertical";
	const insertBefore = zone === "left" || zone === "top";

	let inserted = false;
	const insert = (node: PaneNode<P>): PaneNode<P> => {
		if (node.id === targetId) {
			inserted = true;
			const { size: parentSize, ratio: parentRatio, ...cleanTarget } = node;
			const children: PaneNode<P>[] = insertBefore
				? [cleanSource as PaneNode<P>, cleanTarget as PaneNode<P>]
				: [cleanTarget as PaneNode<P>, cleanSource as PaneNode<P>];
			return {
				id: splitId,
				...(parentSize !== undefined ? { size: parentSize } : {}),
				...(parentRatio !== undefined ? { ratio: parentRatio } : {}),
				type: splitType,
				children,
			} as PaneNode<P>;
		}
		if (isSplitNode(node)) {
			const nextChildren = mapChildrenShared(node.children, insert);
			return nextChildren === node.children
				? node
				: { ...node, children: nextChildren };
		}
		return node;
	};

	const moved = insert(withoutSource);
	return inserted ? moved : undefined;
};
