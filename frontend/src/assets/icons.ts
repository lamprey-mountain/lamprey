// One row per row of icons.png (64px cells). Use "." for empty cells.
// Repeat a name for variants, in reading order. Keep the order stable for seeded icons.
export const cellSize = 64;

// biome-ignore format: mirror the layout of the sheet
export const cells = [
	["channel-text",     "channel-text",  "channel-text",         "channel-text",    "channel-voice",    "channel-voice",  "channel-thread", "channel-thread-private", "channel-forum", "channel-forum2"],
	["channel-document", "channel-wiki",  "channel-info",         "channel-scripts", "channel-calendar", "channel-ticket", "channel-move",   "channel-nsfw",           "folder",        "threads"],
	["check",            "check",         "check",                "check",           "x",                "x",              "x",              "x",                      "close",         "add"],
	["slash",            "slash",         "slash",                "slash",           "expand",           "collapse",       "chevron",        "external",               "fullscreen",    "fullscreent"],
	["home",             "inbox",         "menu",                 "search",          "gear",             "settings",       "more",           "sort",                   "eye",           "restore"],
	["member-add",       "member-added",  "member-join",          "member-remove",   "member-waiting",   "members",        "dm",             "call",                   "camera",        "screenshare"],
	["mic",              "headphones",    "music",                "play",            "pause",            "volume-mute",    "volume-low",     "volume-medium",          "volume-high",   "volume-max"],
	["file-generic",     "file-text",     "file-image",           "file-video",      "file-audio",       "upload",         "download",       "copy",                   "edit",          "delete"],
	["format-bold",      "format-italic", "format-strikethrough", "format-code",     "format-url",       "reply",          "reaction-add",   "pin",                    "exit",          "sword"],
	["emoji-activities", "emoji-faces",   "emoji-flags",          "emoji-food",      "emoji-nature",     "emoji-objects",  "emoji-people",   "emoji-places",           "emoji-symbols", "warning"],
	["question",         ".",             ".",                    ".",               ".",                ".",              ".",              ".",                      ".",             "."],
] as const;

export type IconName = Exclude<(typeof cells)[number][number], ".">;
export const columns = cells[0].length;
export const rows = cells.length;
