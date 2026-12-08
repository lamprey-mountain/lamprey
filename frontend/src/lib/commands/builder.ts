import type { ChannelType, Permission } from "ts-sdk";
import type { Api } from "@/api";
import { createPermissionChecker } from "@/lib/permissions/calculator";
import type { ChannelT } from "@/types";
import type {
	Args,
	AutocompleteSource,
	Command,
	OptionDef,
	OptionKind,
} from "./types";

export type CommandBuilder<O extends OptionDef[]> = {
	name(name: string): CommandBuilder<O>;
	alias(...aliases: string[]): CommandBuilder<O>;
	description(desc: string): CommandBuilder<O>;
	option<Kind extends OptionKind, B extends OptionDef>(
		type: Kind,
		fn: (
			b: OptionBuilder<{
				name: "";
				kind: Kind;
				required: false;
				autocomplete: AutocompleteSource[];
				__literals: never;
			}>,
		) => OptionBuilder<B>,
	): CommandBuilder<[...O, B]>;
	requires(fn: (b: RequiresBuilder) => RequiresBuilder): CommandBuilder<O>;
	subcommand(
		name: string,
		fn: (b: CommandBuilder<[]>) => Command,
	): CommandBuilder<O>;
	executes(fn: (args: Args<O>) => void): Command;
};

type BuilderState<O extends OptionDef[]> = {
	id: string;
	name: string;
	aliases: string[];
	description: string;
	options: O;
	permissions: Permission[][];
	channelTypes: ChannelType[];
	insideRoom: boolean;
	subcommands: Command[];
};

export type OptionBuilder<Def extends OptionDef> = {
	name<N extends string>(
		name: N,
	): OptionBuilder<Omit<Def, "name"> & { name: N }>;
	description(desc: string): OptionBuilder<Def>;
	required(): OptionBuilder<Omit<Def, "required"> & { required: true }>;
	autocomplete(...sources: AutocompleteSource[]): OptionBuilder<Def>;
	literal<V extends string>(
		value: V,
		description?: string,
	): OptionBuilder<
		Omit<Def, "__literals"> & { __literals: Def["__literals"] | V }
	>;
	__def: Def;
};

export type RequiresBuilder = {
	/** can only be used if user has one of these permissions */
	permission(...perms: Permission[]): RequiresBuilder;

	/** can only be used in a channel with one of these types */
	channelType(...types: ChannelType[]): RequiresBuilder;

	// TODO: channelIsThread()

	/** can only be used inside a room */
	// TODO: update types so that if insideRoom() is called Args always has `room`
	insideRoom(): RequiresBuilder;

	__permissions: Permission[][];
	__channelTypes: ChannelType[];
	__insideRoom: boolean;
};

function defaultAutocomplete(kind: OptionKind): AutocompleteSource[] {
	if (kind === "user") return ["user"];
	if (kind === "role") return ["role"];
	if (kind === "duration") return ["duration"];
	return [];
}

function createOptionBuilder<Def extends OptionDef>(
	def: Def,
): OptionBuilder<Def> {
	return {
		name: (name) => createOptionBuilder({ ...def, name }),
		description: (description) => createOptionBuilder({ ...def, description }),
		required: () => createOptionBuilder({ ...def, required: true }),
		autocomplete: (...sources) =>
			createOptionBuilder({
				...def,
				autocomplete: [...def.autocomplete, ...sources],
			}),
		literal: (value, description) =>
			createOptionBuilder({
				...def,
				autocomplete: [
					...def.autocomplete,
					{ type: "literal", choices: [{ value, description }] },
				],
			}) as any,
		__def: def,
	};
}

function createRequiresBuilder(state: {
	permissions: Permission[][];
	channelTypes: ChannelType[];
	insideRoom: boolean;
}): RequiresBuilder {
	return {
		permission: (...perms) =>
			createRequiresBuilder({
				...state,
				permissions: [...state.permissions, perms],
			}),
		channelType: (...types) =>
			createRequiresBuilder({
				...state,
				channelTypes: [...state.channelTypes, ...types],
			}),
		insideRoom: () =>
			createRequiresBuilder({
				...state,
				insideRoom: true,
			}),
		__permissions: state.permissions,
		__channelTypes: state.channelTypes,
		__insideRoom: state.insideRoom,
	};
}

function createCommandBuilder<O extends OptionDef[]>(
	state: BuilderState<O>,
): CommandBuilder<O> {
	const canUse = (api: Api, channel: ChannelT) => {
		// check channel type
		if (state.channelTypes.length && !state.channelTypes.includes(channel.type))
			return false;

		// check room
		if (state.insideRoom && !channel.room_id) return false;

		// check permissions
		if (state.permissions.length) {
			const self_id = api.users.cache.get("@self")?.id;
			if (!self_id) return false;

			const perms = createPermissionChecker(
				{ api, room_id: channel.room_id ?? undefined, channel_id: channel.id },
				self_id,
			);

			return state.permissions.every((ps) => ps.some((p) => perms.has(p)));
		}

		// check that any subcommand can be run
		if (state.subcommands.length) {
			return state.subcommands.some((s) => s.canUse(api, channel));
		}

		return true;
	};

	return {
		name: (name) => createCommandBuilder({ ...state, name }),
		alias: (...aliases) =>
			createCommandBuilder({
				...state,
				aliases: [...state.aliases, ...aliases],
			}),
		description: (description) =>
			createCommandBuilder({ ...state, description }),

		option: (type, fn) => {
			const built = fn(
				createOptionBuilder({
					name: "",
					kind: type,
					required: false,
					autocomplete: defaultAutocomplete(type),
					__literals: undefined as never,
				}),
			);
			return createCommandBuilder({
				...state,
				options: [...state.options, built.__def] as any,
			});
		},

		requires: (fn) => {
			const built = fn(
				createRequiresBuilder({
					permissions: state.permissions,
					channelTypes: state.channelTypes,
					insideRoom: state.insideRoom,
				}),
			);
			return createCommandBuilder({
				...state,
				permissions: built.__permissions,
				channelTypes: built.__channelTypes,
				insideRoom: built.__insideRoom,
			});
		},

		subcommand: (name, fn) => {
			const sub = fn(
				createCommandBuilder({
					id: `${state.id}.${name}`,
					name,
					aliases: [],
					description: "",
					options: [],
					permissions: [],
					channelTypes: [],
					subcommands: [],
					insideRoom: false,
				}),
			);
			return createCommandBuilder({
				...state,
				subcommands: [...state.subcommands, sub],
			});
		},

		executes: (execFn) => ({
			id: state.id,
			name: state.name,
			aliases: state.aliases,
			description: state.description,
			options: state.options.map((o) => ({
				name: o.name,
				description: o.description ?? "",
				kind: o.kind,
				required: o.required,
				autocomplete: o.autocomplete,
			})),
			subcommands: state.subcommands,

			canUse,

			execute: async (api, channel, args, voice) => {
				if (!canUse(api, channel)) {
					// TODO: better error reporting
					console.error(`Insufficient permissions to use /${state.name}.`);
					return;
				}

				const room_id = channel.room_id;
				const room = room_id ? api.rooms.cache.get(room_id) : undefined;

				execFn({
					channel,
					room,
					voice,
					args,
				});
			},
		}),
	};
}

export const command = (id: string): CommandBuilder<[]> =>
	createCommandBuilder({
		id,
		name: id,
		aliases: [],
		description: "",
		options: [],
		permissions: [],
		channelTypes: [],
		subcommands: [],
		insideRoom: false,
	});
