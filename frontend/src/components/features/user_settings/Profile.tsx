import type { EditorState } from "prosemirror-state";
import type { User } from "sdk";
import { createMemo, createSignal, Show, type VoidProps } from "solid-js";
import { useApi } from "@/api";
import { useCtx } from "@/app/context";
import { ColorPickerButton } from "@/atoms/ColorPicker";
import { Savebar } from "@/atoms/Savebar";
import { UploadOverlay } from "@/atoms/UploadOverlay";
import { Avatar } from "@/components/shared/User";
import { useAutocomplete } from "@/contexts/autocomplete";
import { useFormattingToolbar } from "@/contexts/formatting-toolbar";
import { useModals } from "@/contexts/modal";
import { useImageUpload } from "@/hooks/useImageUpload";
import { Color, parseUserNameColor, userNameColor } from "@/lib/colors";
import { getThumbFromId } from "@/media/util";
import { Copyable } from "@/utils/general";
import { createEditor } from "../editor/Editor";
import { serializeToMarkdown } from "../editor/serializer";

export function Profile(props: VoidProps<{ user: User }>) {
	const api2 = useApi();
	const ctx = useCtx();
	const [, _modalCtl] = useModals();

	const [editingName, setEditingName] = createSignal(props.user.name);
	const [editingColor, setEditingColor] = createSignal(props.user.color ?? null);
	const [editingDescription, setEditingDescription] = createSignal(
		props.user.description ?? "",
	);
	const [editingAvatar, setEditingAvatar] = createSignal(props.user.avatar);
	const [editingBanner, setEditingBanner] = createSignal(props.user.banner);
	const [saving, setSaving] = createSignal(false);

	const avatarUpload = useImageUpload({
		onComplete(media) {
			setEditingAvatar(media.id);
		},
	});
	const bannerUpload = useImageUpload({
		onComplete(media) {
			setEditingBanner(media.id);
		},
	});

	const toolbar = useFormattingToolbar();
	const autocomplete = useAutocomplete();

	const descriptionEditor = createEditor({
		channelId: () => props.user.id,
		autocomplete,
		toolbar,
		initialContent: () => editingDescription() ?? "",
	});

	const handleDescriptionChange = (state: EditorState) => {
		setEditingDescription(serializeToMarkdown(state.doc));
	};

	const parsedColor = createMemo(() => parseUserNameColor(editingColor()));
	// Named theme colors resolve to CSS variables the picker can't parse.
	const pickerColor = () =>
		parsedColor()?.includes("var(") ? undefined : parsedColor();
	const handleColorChange = (value: string) => {
		// The picker also accepts CSS formats outside the user color schema.
		// Achromatic colors serialize with a `none` hue, but the API needs a number.
		const color = new Color(value)
			.to("oklch")
			.toString()
			.replace(/\bnone\b/g, "0");
		if (parseUserNameColor(color)) setEditingColor(color);
	};

	const colorChanged = () => editingColor() !== (props.user.color ?? null);
	const isDirty = () =>
		editingName() !== props.user.name ||
		colorChanged() ||
		editingDescription() !== (props.user.description ?? "") ||
		editingAvatar() !== props.user.avatar ||
		editingBanner() !== props.user.banner;

	const save = async () => {
		setSaving(true);
		try {
			const colorPatch = colorChanged() ? { color: editingColor() } : {};
			const { error } = await ctx.client.http.PATCH("/api/v1/user/{user_id}", {
				params: { path: { user_id: "@self" } },
				body: {
					name: editingName(),
					...colorPatch,
					description: editingDescription() || null,
					avatar: editingAvatar(),
					banner: editingBanner(),
				},
			});
			if (error) {
				console.error("failed to save profile", error);
				return;
			}
			api2.users.upsert({
				...props.user,
				name: editingName(),
				...colorPatch,
				description: editingDescription() || null,
				avatar: editingAvatar(),
				banner: editingBanner(),
			});
		} finally {
			setSaving(false);
		}
	};

	const reset = () => {
		setEditingName(props.user.name);
		setEditingColor(props.user.color ?? null);
		setEditingDescription(props.user.description ?? "");
		setEditingAvatar(props.user.avatar);
		setEditingBanner(props.user.banner);
		setEditingDescription(props.user.description ?? "");
		descriptionEditor.setState();
	};

	const removeAvatar = async () => {
		setEditingAvatar(null);
	};

	const removeBanner = async () => {
		setEditingBanner(null);
	};

	let avatarInputEl!: HTMLInputElement;

	const openAvatarPicker = () => {
		avatarUpload.openPicker(avatarInputEl);
	};

	let bannerInputEl!: HTMLInputElement;

	const openBannerPicker = () => {
		bannerUpload.openPicker(bannerInputEl);
	};

	const userWithAvatar = () => ({
		id: props.user.id,
		name: props.user.name,
		avatar: editingAvatar(),
		banner: null,
		description: null,
		bot: false,
		system: false,
		version_id: "",
		flags: 0,
		presence: { status: "Offline" as const, activities: [] },
		preferences: null,
	});

	// TODO: aria/label for name, description
	// TODO: description min height 3 lines

	return (
		<div class="user-settings-info">
			<h2>profile</h2>
			<div class="profile">
				<div class="name">
					<h3 class="label dim">name</h3>
					<input
						type="text"
						value={editingName()}
						onInput={(e) => setEditingName(e.target.value)}
					/>
				</div>
				<div class="description">
					<h3 class="label dim">description</h3>
					<descriptionEditor.View
						placeholder="user description (bio)..."
						submitOnEnter={false}
						onChange={handleDescriptionChange}
						channelId={props.user.id}
						autofocus={false}
					/>
				</div>
				<div class="avatar-uploader" onClick={openAvatarPicker}>
					<div class="avatar-inner">
						<Avatar user={userWithAvatar()} />
						<UploadOverlay
							progress={avatarUpload.progress()}
							label="upload avatar"
						/>
					</div>
					<Show when={editingAvatar()}>
						<button
							type="button"
							class="button remove"
							onClick={(e) => {
								e.stopPropagation();
								removeAvatar();
							}}
						>
							remove
						</button>
					</Show>
					<input
						style="display:none"
						ref={avatarInputEl}
						type="file"
						onInput={avatarUpload.onInput}
					/>
				</div>
			</div>
			<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:8px">
				<label>
					<span class="dim">display name color</span>
					<ColorPickerButton value={pickerColor()} onInput={handleColorChange} />
				</label>
				<span style={{ color: userNameColor(editingColor()), "overflow-wrap": "anywhere" }}>
					{editingName() || props.user.name}
				</span>
				<Show when={editingColor() !== null}>
					<button
						type="button"
						class="button"
						onClick={() => setEditingColor(null)}
					>
						reset to default
					</button>
				</Show>
			</div>
			<div class="banner-uploader">
				<h3 class="banner-label dim">
					banner
					<Show when={editingBanner()} fallback=" (no banner, click to upload)">
						{" - "}
						<button class="button remove" onClick={removeBanner}>
							remove
						</button>
					</Show>
				</h3>
				<div
					class="banner"
					onClick={openBannerPicker}
					style={{
						"background-image":
							(editingBanner() &&
								`url(${getThumbFromId(editingBanner()!, 640)})`) ||
							undefined,
					}}
				>
					<Show when={false /* NOTE: possible alternative styling*/}>
						<div class="info dim">
							banner
							<Show when={editingBanner()}>
								{" - "}
								<button class="button remove" onClick={removeBanner}>
									remove
								</button>
							</Show>
						</div>
					</Show>
					<UploadOverlay
						progress={bannerUpload.progress()}
						label="upload banner"
					/>
				</div>
				<input
					style="display:none"
					ref={bannerInputEl}
					type="file"
					onInput={bannerUpload.onInput}
				/>
			</div>
			<br />
			<div>
				user id: <Copyable>{props.user.id}</Copyable>
			</div>
			<Savebar
				show={isDirty()}
				saving={saving()}
				onCancel={reset}
				onSave={save}
			/>
		</div>
	);
}
