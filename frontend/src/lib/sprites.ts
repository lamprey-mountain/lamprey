import { cells, columns, type IconName, rows } from "@/assets/icons";
import sheet from "@/assets/icons.png";
import { cyrb53, LCG } from "@/lib/rng";

export type Sprite = { readonly col: number; readonly row: number };

const variants = new Map<IconName, Sprite[]>();
for (const [row, line] of cells.entries()) {
	for (const [col, name] of line.entries()) {
		if (name === ".") continue;
		const list = variants.get(name) ?? [];
		list.push({ col, row });
		variants.set(name, list);
	}
}

export function sprite(name: IconName): Sprite {
	const cell = variants.get(name)?.[0];
	if (!cell) throw new Error(`Missing icon ${name}`);
	return cell;
}

export function seededSprite(name: IconName, seed: string): Sprite {
	const list = variants.get(name)!;
	return list[Math.floor(LCG(cyrb53(seed))() * list.length)];
}

// CSS percentages position against the difference between the box and image sizes.
export function iconMask({ col, row }: Sprite) {
	const x = columns > 1 ? (100 * col) / (columns - 1) : 0;
	const y = rows > 1 ? (100 * row) / (rows - 1) : 0;
	return {
		"mask-image": `url(${sheet})`,
		"mask-size": `${100 * columns}% ${100 * rows}%`,
		"mask-position": `${x}% ${y}%`,
		"mask-repeat": "no-repeat",
	} as const;
}
