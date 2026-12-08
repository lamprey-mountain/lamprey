import type { Api } from "@/api";
import type { ChannelT, RoomT } from "@/types";

export type OptionKind = "string" | "user" | "role" | "duration";

export type LiteralChoice<V extends string = string> = {
	value: V;
	label?: string;
	description?: string;
};

export type AutocompleteSource =
	| "user"
	| "role"
	| "channel"
	| "duration"
	| { type: "literal"; choices: LiteralChoice[] };

export type OptionDef = {
	name: string;
	kind: OptionKind;
	description?: string;
	required: boolean;
	autocomplete: AutocompleteSource[];
	__literals?: string;
};

export type Command = {
	id: string;
	name: string;
	aliases: string[];
	description: string;
	options: OptionDef[];
	subcommands: Command[];

	// TODO: clean up these types?
	canUse: (api: Api, channel: ChannelT) => boolean;
	execute: (api: Api, channel: ChannelT, args: OptionsToArgs<any>) => void;
};

export type Args<O extends OptionDef[]> = {
	channel: ChannelT;
	room?: RoomT;
	args: OptionsToArgs<O>;
};

export type KindToType<K extends OptionKind> = K extends "string"
	? string
	: K extends "user"
		? string
		: K extends "role"
			? string
			: K extends "duration"
				? number
				: never;

type OptionValue<O extends OptionDef> =
	| KindToType<O["kind"]>
	| (O["__literals"] extends string ? O["__literals"] : never);

export type OptionsToArgs<O extends OptionDef[]> = {
	[K in O[number] as K["name"]]: K["required"] extends true
		? OptionValue<K>
		: OptionValue<K> | undefined;
};
