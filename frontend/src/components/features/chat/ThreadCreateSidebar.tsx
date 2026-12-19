import type { Channel } from "sdk";
import {
	createEffect,
	createMemo,
	createSignal,
	For,
	on,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { createStore } from "solid-js/store";
import { uuidv7 } from "uuidv7";
import { useApi, useChannels, useMessages } from "@/api";
import { useCtx } from "@/app/context";
import { CheckboxOptionWithLabel } from "@/atoms/CheckboxOption.tsx";
import { EmojiButton } from "@/atoms/EmojiButton.tsx";
import { Icon } from "@/atoms/Icon";
import { createEditor } from "@/components/features/editor/Editor.tsx";
import { ChannelIcon } from "@/components/shared/User";
import { useAutocomplete } from "@/contexts/autocomplete";
import { createInitialChannelState, useChannel } from "@/contexts/channel";
import { useCurrentUser } from "@/contexts/currentUser";
import { useFormattingToolbar } from "@/contexts/formatting-toolbar";
import { useNavigate } from "@/contexts/router";
import { useSlashCommands } from "@/contexts/slash-commands";
import { useUploads } from "@/contexts/uploads.tsx";
import { useMessageSubmit } from "@/hooks/useMessageSubmit.ts";
import { usePermissions } from "@/hooks/usePermissions";
import { openThread } from "@/utils/channel";
import { icX1 as icX } from "@/utils/icons";
import { icAdd } from "@/utils/icons.ts";
import { RenderUploadItem } from "./Input.tsx";
import { MessageView } from "./Message.tsx";
import { MessageToolbarProvider } from "./message-toolbar-context.tsx";
import { asMarkdown2 } from "./util.ts";

export type ThreadCreateSidebarProps = {
	channel: Channel;
	source_message_id?: string;
};

export const ThreadCreateSidebar = (props: ThreadCreateSidebarProps) => {
	const ctx = useCtx();
	const store = useApi();
	const channels2 = useChannels();
	const messagesService = useMessages();
	const uploads = useUploads();
	const nav = useNavigate();
	const currentUser = useCurrentUser();
	const toolbar = useFormattingToolbar();
	const autocomplete = useAutocomplete();
	const slashCommands = useSlashCommands();
	const [ch, setChannelState] = useChannel()!;

	const draftChannelId = `thread-create:${props.channel.id}:${uuidv7()}`;
	const draftStore = createStore(createInitialChannelState());
	const [draftCh] = draftStore;
	ctx.channel_contexts.set(draftChannelId, draftStore);
	onCleanup(() => {
		ctx.channel_contexts.delete(draftChannelId);
	});

	const submitMessage = useMessageSubmit(draftChannelId);

	const [name, setName] = createSignal("");
	const [isPrivate, setPrivate] = createSignal(false);
	const [loading, setLoading] = createSignal(false);
	const [error, setError] = createSignal<string | null>(null);
	const [composerHeight, setComposerHeight] = createSignal(0);
	let titleInputRef: HTMLInputElement | undefined;
	let inputEl: HTMLDivElement | undefined;

	onMount(() => {
		if (!inputEl) return;
		const ro = new ResizeObserver((entries) => {
			const entry = entries[0];
			if (!entry) return;
			setComposerHeight(
				entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height,
			);
		});
		ro.observe(inputEl);
		onCleanup(() => ro.disconnect());
	});

	const { has: hasPermission } = usePermissions(
		() => currentUser()?.id,
		() => props.channel.room_id ?? undefined,
		() => props.channel.id,
	);

	const canCreatePrivate = () =>
		!props.source_message_id &&
		["Text", "Dm", "Gdm"].includes(props.channel.type) &&
		hasPermission("ThreadCreatePrivate");

	const sourceMessage = messagesService.use(
		() => props.channel.id,
		() => props.source_message_id,
	);

	const previewChannel = createMemo<Channel>(() => ({
		...props.channel,
		name: name().trim() || "New thread",
		type:
			!props.source_message_id && isPrivate()
				? "ThreadPrivate"
				: "ThreadPublic",
	}));

	const focusTitle = () => {
		queueMicrotask(() => {
			titleInputRef?.focus();
		});
	};

	// autofocus title input on mount and whenever target message changes
	createEffect(
		on(
			() => props.source_message_id,
			() => {
				setError(null);
				if (props.source_message_id) setPrivate(false);
				focusTitle();
			},
		),
	);

	const onClose = () => {
		setChannelState("thread_create_sidebar", undefined);
		ch.input_focus?.();
	};

	const isValidUser = (value: string) => {
		const mention = /^<@([^>]+)>$/.exec(value);
		if (mention) return !!store.users.cache.get(mention[1]);
		if (store.users.cache.get(value)) return true;
		for (const user of store.users.cache.values()) {
			if (user.name === value) return true;
		}
		const room_id = props.channel.room_id;
		if (!room_id) return false;
		for (const member of store.roomMembers.cache.values()) {
			if (member.room_id === room_id && member.override_name === value) {
				return true;
			}
		}
		return false;
	};

	const editor = createEditor({
		channelId: () => props.channel.id ?? "",
		roomId: () => props.channel.room_id ?? "",
		toolbar,
		autocomplete,
		slashCommands: () => slashCommands,
		isValidUser,
		keymap: {
			Escape: () => {
				onClose();
				return true;
			},
		},
	});

	const handleUpload = (file: File) => {
		const local_id = uuidv7();
		uploads.init(local_id, draftChannelId, file);
	};

	const uploadFile = (e: InputEvent) => {
		const target = e.target as HTMLInputElement;
		const files = Array.from(target.files ?? []);
		for (const file of files) {
			handleUpload(file);
		}
	};

	const onEmojiPick = (emoji: string, _keepOpen?: boolean) => {
		const view = editor.view;
		if (!view) return;

		const { from, to } = view.state.selection;
		const customMatch = emoji.match(/^<(a?):([^:]+):([^>]+)>$/);
		const tr = customMatch
			? view.state.tr.replaceWith(
					from,
					to,
					editor.schema.nodes.emojiCustom.create({
						id: customMatch[3],
						name: customMatch[2],
						animated: customMatch[1] === "a",
					}),
				)
			: view.state.tr.insertText(emoji, from, to);

		view.dispatch(tr);
		view.focus();
	};

	const atts = () => draftCh.attachments;

	const editorPlaceholder = () => {
		const threadName = name().trim();
		return threadName ? `Message ${threadName}` : "Message new thread";
	};

	const deriveAutoName = (messageText: string): string => {
		const msg = sourceMessage();
		const sourceContent = msg ? asMarkdown2(msg.latest_version)?.content : null;
		const candidate = (sourceContent || messageText)
			.replace(/\s+/g, " ")
			.trim()
			.slice(0, 64);
		return candidate || "New thread";
	};

	const submit = async (messageText: string): Promise<boolean> => {
		if (loading()) return false;

		const pendingAtts = atts();
		if (!pendingAtts.every((i) => i.status === "uploaded")) return false;

		const trimmedName = name().trim();
		const nameFields = trimmedName
			? { name: trimmedName }
			: { auto_name: deriveAutoName(messageText) };

		setLoading(true);
		setError(null);
		try {
			const thread = props.source_message_id
				? await channels2.createThreadFromMessage(
						props.channel.id,
						props.source_message_id,
						{
							...nameFields,
							type: "ThreadPublic",
						},
					)
				: await channels2.createThread(props.channel.id, {
						...nameFields,
						type: isPrivate() ? "ThreadPrivate" : "ThreadPublic",
					});

			if (messageText.length > 0 || pendingAtts.length > 0) {
				await submitMessage(messageText, true, thread.id);
			}

			setChannelState("thread_create_sidebar", undefined);
			openThread(
				thread,
				props.channel,
				ctx.preferences(),
				setChannelState,
				nav,
			);
			return true;
		} catch (e) {
			console.error("failed to create thread", e);
			setError("Failed to create thread.");
			return false;
		} finally {
			setLoading(false);
		}
	};

	const handleKeyDown = (e: KeyboardEvent) => {
		if (e.key === "Escape") {
			e.preventDefault();
			e.stopPropagation();
			onClose();
		}
	};

	return (
		<div
			class="thread-chat-sidebar notification-sidebar thread-create-sidebar"
			onKeyDown={handleKeyDown}
		>
			<header class="chat-header">
				<div class="channel-icon">
					<ChannelIcon channel={previewChannel()} />
				</div>
				<div class="name">
					<h3 class="name-text">{name().trim() || "New thread"}</h3>
				</div>
				<div class="spacer" />
				<menu class="menu">
					<button
						type="button"
						class="button icon-button"
						data-tooltip="Close"
						onClick={onClose}
					>
						<Icon src={icX} color={null} />
					</button>
				</menu>
			</header>

			<div class="chat">
				<div
					class="timeline thread-create-body"
					style={{ "padding-bottom": `${composerHeight()}px` }}
				>
					<div class="thread-create-content">
						<div class="timeline-header thread-create-header">
							<header>
								<div class="thread-create-icon">
									<ChannelIcon channel={previewChannel()} />
								</div>
							</header>
						</div>

						<div class="thread-create-fields">
							<label class="thread-create-field">
								<span class="dim">thread name</span>
								<input
									ref={titleInputRef}
									type="text"
									name="name"
									placeholder="New thread"
									value={name()}
									onInput={(e) => {
										setName(e.currentTarget.value);
										if (error()) setError(null);
									}}
									onKeyDown={(e) => {
										if (e.key === "Enter" || (e.key === "Tab" && !e.shiftKey)) {
											e.preventDefault();
											editor.focus();
										}
									}}
								/>
							</label>

							<Show when={canCreatePrivate()}>
								<CheckboxOptionWithLabel
									id="thread-create-private"
									checked={isPrivate()}
									onChange={setPrivate}
									seed="thread-create-private"
									label="private thread"
									description="only thread members and moderators can view"
								/>
							</Show>
						</div>

						<Show when={sourceMessage()}>
							{(msg) => (
								<MessageToolbarProvider>
									<ul class="thread-create-source-list">
										<li>
											<MessageView message={msg()} separate />
										</li>
									</ul>
								</MessageToolbarProvider>
							)}
						</Show>
					</div>
				</div>

				<div ref={(el) => (inputEl = el)} class="message-input">
					<Show when={atts().length}>
						<div class="attachments">
							<header>
								{atts().length}{" "}
								{atts().length === 1 ? "attachment" : "attachments"}
							</header>
							<ul>
								<For each={atts()}>
									{(att) => (
										<RenderUploadItem thread_id={draftChannelId} att={att} />
									)}
								</For>
							</ul>
						</div>
					</Show>
					<div class="text" enterkeyhint="send">
						<label class="upload">
							<Icon src={icAdd} />
							<input
								multiple
								type="file"
								onInput={uploadFile}
								value="upload file"
								disabled={loading()}
							/>
						</label>
						<editor.View
							onSubmit={(text) => submit(text)}
							onUpload={handleUpload}
							channelId={props.channel.id}
							placeholder={editorPlaceholder()}
							disabled={loading()}
						/>
						<EmojiButton picked={onEmojiPick} />
					</div>
					<footer>
						<Show when={error()}>
							{(err) => <div class="thread-create-error">{err()}</div>}
						</Show>
						<div style="flex:1"></div>
					</footer>
				</div>
			</div>
		</div>
	);
};
