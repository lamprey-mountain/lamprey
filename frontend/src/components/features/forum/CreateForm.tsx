import type { EditorState } from "prosemirror-state";
import type { Channel, ChannelType } from "sdk";
import { createSignal, For, Show } from "solid-js";
import { uuidv7 } from "uuidv7";
import { useChannels } from "@/api";
import { getEditorText } from "@/components/features/editor/command-args";
import { serializeToMarkdown } from "@/components/features/editor/serializer.ts";
import { useChannel } from "@/contexts/mod";
import { useNavigate } from "@/contexts/router";
import { useUploads } from "@/contexts/uploads";
import { useThreadCreateEditor } from "@/hooks/useComposerCommands";
import { RenderUploadItem } from "../chat/Input";

export type CreateFormProps = {
	channel: Channel;
	threadChannelType: ChannelType;
	onCancel: () => void;
	onSuccess: () => void;
	initialTitle?: string;
	initialBody?: string;
};

export const CreateForm = (props: CreateFormProps) => {
	const channels2 = useChannels();
	const navigate = useNavigate();
	const uploads = useUploads();

	const [title, setTitle] = createSignal(props.initialTitle ?? "");
	const [formEditorState, setFormEditorState] = createSignal<EditorState>();
	const [ch] = useChannel();

	const { editor, matchCommand, handleCommand } = useThreadCreateEditor(
		() => props.channel,
		{
			initialContent: () => props.initialBody ?? "",
			unknownCommands: "literal",
		},
	);

	const submitOnEnter = () => {
		const state = formEditorState();
		return !!state && !!matchCommand(getEditorText(state)?.text ?? "");
	};

	function handleUpload(file: File) {
		const local_id = uuidv7();
		uploads.init(local_id, props.channel.id, file);
	}

	function uploadFile(e: InputEvent) {
		const target = e.target as HTMLInputElement | null;
		if (!target?.files) return;
		const files = Array.from(target.files);
		for (const file of files) {
			handleUpload(file);
		}
	}

	async function createThread(content: string) {
		// TODO: warn if any attachments aren't uploaded yet

		const newChannel = await channels2.create(props.channel.room_id ?? "", {
			name: title(),
			parent_id: props.channel.id,
			type: props.threadChannelType,
			starter_message: {
				content,
				attachments: ch.attachments
					.filter((att) => att.status === "uploaded")
					.map((att) => ({
						type: "Media",
						media_id: att.media.id,
						spoiler: att.spoiler,
					})),
			},
		});
		props.onSuccess();
		navigate(`/channel/${newChannel.id}`);
	}

	function handleFormSubmit(content: string, event?: MouseEvent) {
		if (handleCommand(content)) {
			// Don't let the same Post click dismiss the user popout.
			event?.stopPropagation();
			return false;
		}
		if (!title().trim()) return false;
		void createThread(content);
		return true;
	}

	function handlePost(event: MouseEvent) {
		const doc = editor.state()?.doc;
		if (doc) handleFormSubmit(serializeToMarkdown(doc), event);
	}

	return (
		<div class="forum2-create-form">
			<input
				type="text"
				placeholder="title..."
				class="title-input"
				value={title()}
				onInput={(e) => setTitle(e.target.value)}
			/>
			<editor.View
				onSubmit={handleFormSubmit}
				onChange={setFormEditorState}
				onUpload={handleUpload}
				placeholder="message content..."
				channelId={props.channel.id}
				submitOnEnter={submitOnEnter()}
			/>
			<Show when={ch.attachments.length > 0}>
				<div class="attachments" style="margin: 8px 0;">
					<header>
						{ch.attachments.length}{" "}
						{ch.attachments.length === 1 ? "attachment" : "attachments"}
					</header>
					<ul>
						<For each={ch.attachments}>
							{(att) => (
								<RenderUploadItem thread_id={props.channel.id} att={att} />
							)}
						</For>
					</ul>
				</div>
			</Show>
			<div style="display: flex; align-items: center; gap: 8px; margin-top: 8px;">
				<label class="upload button">
					upload file
					<input
						multiple
						type="file"
						onInput={uploadFile}
						style="display: none"
					/>
				</label>
				<div style="flex: 1"></div>
				<button type="button" class="button secondary" onClick={props.onCancel}>
					Cancel
				</button>
				<button type="button" class="button primary" onClick={handlePost}>
					Post
				</button>
			</div>
		</div>
	);
};
