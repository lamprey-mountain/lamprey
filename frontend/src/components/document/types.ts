export type { HeaderItem } from "@lamprey/markdown";

export type ChangeSelection = {
	startChangeId: string;
	endChangeId: string;
};

export type DocumentMode = "edit" | "diff_preview" | "diff_readonly";
