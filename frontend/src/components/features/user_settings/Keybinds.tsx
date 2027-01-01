type KeybindPart = string | string[];

type Keybind = {
	label: string;
	keys: KeybindPart[];
};

type KeybindGroup = {
	title: string;
	keybinds: Keybind[];
};

const isMac =
	typeof navigator !== "undefined" &&
	/mac|iphone|ipad|ipod/i.test(navigator.userAgent);
const modKey = isMac ? "Cmd" : "Ctrl";

const groups: KeybindGroup[] = [
	{
		title: "movement",
		keybinds: [
			{ label: "View keybinds", keys: [["Ctrl", "/"]] },
			{ label: "Toggle palette", keys: [["Ctrl", "K"]] },
			{ label: "Select channel", keys: [["Alt", "↑"], "/", ["↓"]] },
			{
				label: "Select unread channel",
				keys: [["Alt", "Shift", "↑"], "/", ["↓"]],
			},
			{ label: "Select room", keys: [["Ctrl", "Alt", "↑"], "/", ["↓"]] },
			{ label: "Select threads", keys: [["→"], "/", ["←"]] },
			{ label: "Select connected channel", keys: [["Alt", "V"]] },
			{ label: "Jump to list start/end", keys: [["PgUp"], "/", ["PgDn"]] },
		],
	},
	{
		title: "drag and drop",
		keybinds: [
			{ label: "Start dragging", keys: [["Ctrl", "D"]] },
			{
				label: "Move dragged item",
				keys: [["↑"], "/", ["↓"], "/", ["←"], "/", ["→"]],
			},
			{ label: "Confirm", keys: [["Enter"], "or", ["Space"]] },
			{ label: "Cancel", keys: [["Esc"]] },
		],
	},
	{
		title: "focused message",
		keybinds: [
			{ label: "Focus last message", keys: [["Tab"], "then", ["↑"]] },
			{ label: "Select message", keys: [["↑"], "/", ["↓"]] },
			{ label: "Reply", keys: [["R"]] },
			{ label: "Open or start thread", keys: [["T"]] },
			{ label: "Edit message", keys: [["E"]] },
			{ label: "Pin or unpin", keys: [["P"]] },
			{ label: "Add reaction", keys: [["+"]] },
			{ label: "Mark unread", keys: [["Alt", "Enter"]] },
			{ label: "Copy Markdown", keys: [["Mod", "C"]] },
			{ label: "Delete message", keys: [["Backspace"], "or", ["Delete"]] },
		],
	},
	{
		title: "composer",
		keybinds: [
			{ label: "Edit last message", keys: [["↑"]] },
			{ label: "Bold", keys: [["Ctrl", "B"]] },
			{ label: "Italic", keys: [["Ctrl", "I"]] },
			{ label: "Inline code", keys: [["Ctrl", "`"]] },
		],
	},
	{
		title: "chat",
		keybinds: [
			{ label: "Focus message search", keys: [["Ctrl", "F"]] },
			{ label: "Toggle member list", keys: [["Ctrl", "U"]] },
			{ label: "Toggle pinned messages", keys: [["Ctrl", "P"]] },
			{ label: "Mark a message unread", keys: [["Alt", "Click"]] },
			{ label: "Scroll chat", keys: [["PgUp"], "/", ["PgDn"]] },
			{
				label: "Mark channel as read and jump to end",
				keys: [["Esc"]],
			},
		],
	},
	{
		title: "voice",
		keybinds: [
			{ label: "Mute / unmute", keys: [["Ctrl", "Shift", "M"]] },
			{ label: "Deafen / undeafen", keys: [["Ctrl", "Shift", "D"]] },
			{ label: "Start call in DM", keys: [["Ctrl", "'"]] },
			{
				label: "Disconnect from call",
				keys: [["Alt", "Shift", "V"]],
			},
			{ label: "Toggle chat", keys: [["Alt", "C"]] },
		],
	},
	{
		title: "media",
		keybinds: [
			{ label: "Play / pause", keys: [["Space"]] },
			{ label: "Mute / unmute", keys: [["M"]] },
			{ label: "Seek 5 sec", keys: [["←"], "/", ["→"]] },
			{ label: "Seek 1 frame", keys: [[","], "/", ["."]] },
			{ label: "Adjust volume", keys: [["↑"], "/", ["↓"]] },
			{ label: "Jump to start / end", keys: [["Home"], "/", ["End"]] },
			{ label: "Toggle fullscreen", keys: [["F"]] },
		],
	},
];

function KeyTokens(props: { keys: KeybindPart[] }) {
	return (
		<span class="keys">
			{props.keys.map((part) =>
				typeof part === "string" ? (
					<span class="key-sep">{part}</span>
				) : (
					<span class="key-combo">
						{part.map((key) => (
							<kbd>{key === "Mod" ? modKey : key}</kbd>
						))}
					</span>
				),
			)}
		</span>
	);
}

export function Keybinds() {
	// TODO: allow rebinding keybinds
	return (
		<div class="user-settings-keybinds">
			<h2>keybinds</h2>
			<div class="keybind-columns">
				{groups.map((group) => (
					<section class="keybind-group">
						<h3>{group.title}</h3>
						<ul>
							{group.keybinds.map((keybind) => (
								<li>
									<span class="label">{keybind.label}</span>
									<KeyTokens keys={keybind.keys} />
								</li>
							))}
						</ul>
					</section>
				))}
			</div>
		</div>
	);
}
