import { throttle } from "@solid-primitives/scheduled";
import { getTimestampFromUUID } from "sdk";
import { createEffect, createSignal, Show } from "solid-js";
import type { Media as MediaT } from "ts-sdk";
import { useMedia, useUsers } from "@/api";
import { Icon } from "@/atoms/Icon";
import { Time } from "@/atoms/Time.tsx";
import { useMenu } from "@/contexts/mod.tsx";
import { useNavigate } from "@/contexts/router";
import { formatBytes, getMediaIcon, getThumbFromId } from "@/media/util.tsx";
import { type ResourceColumn, ResourceList } from "./ResourceList";

export function Media() {
	const { setMenu } = useMenu();
	const media2 = useMedia();
	const users = useUsers();
	const nav = useNavigate();
	// MediaService.search populates the uploader cache in the same request.
	const uploader = (media: MediaT) =>
		media.user_id
			? (users.cache.get(media.user_id)?.name ?? media.user_id)
			: "unknown";
	const columns: ResourceColumn<MediaT>[] = [
		{ label: "filename", value: (m) => m.filename },
		{ label: "uploader", value: uploader },
		{
			label: "created",
			value: (m) => getTimestampFromUUID(m.id).getTime(),
			desc: true,
		},
		{ label: "type", value: (m) => m.content_type },
		{ label: "size", value: (m) => m.size, count: true, desc: true },
	];
	const [query, setQuery] = createSignal("");
	const [ids, setIds] = createSignal<string[]>([]);
	const [loading, setLoading] = createSignal(true);
	const [failed, setFailed] = createSignal(false);
	let request = 0;
	const search = throttle(async (q: string) => {
		const current = ++request;
		setLoading(true);
		setFailed(false);
		try {
			const results = await media2.search(q || "*");
			if (current === request) setIds(results.results ?? []);
		} catch {
			if (current === request) {
				setFailed(true);
				setIds([]);
			}
		} finally {
			if (current === request) setLoading(false);
		}
	}, 500);
	createEffect(() => {
		search(query());
	});
	// Read from cache so deleted media is dropped from the list.
	const items = () =>
		ids()
			.map((id) => media2.cache.get(id))
			.filter((media) => media !== undefined);
	return (
		<ResourceList
			title="Media"
			class="admin-media"
			query={query}
			onSearch={setQuery}
			placeholder="Search media..."
			columns={columns}
			items={items}
			itemKey={(media) => media.id}
			itemName={(media) => media.filename}
			loading={loading}
			empty={
				failed()
					? "media search failed"
					: query()
						? "no media match this search"
						: "no media"
			}
			openMenu={(media, x, y) =>
				setMenu({ type: "media", media_id: media.id, x, y, admin: true })
			}
			renderItem={(media) => (
				<>
					<div
						class="resource-identity resource-name"
						title={[media.filename, media.alt].filter(Boolean).join("\n")}
					>
						<Show
							when={media.has_thumbnail}
							fallback={
								<div class="file-placeholder">
									<Icon src={getMediaIcon(media)} alt={media.content_type} />
								</div>
							}
						>
							<img
								loading="lazy"
								src={getThumbFromId(media.id, 64)}
								alt={media.alt ?? ""}
							/>
						</Show>
						<div class="file-label">
							<div>
								<a href={`/media/${media.id}`}>{media.filename}</a>
							</div>
							<Show when={media.alt}>
								<div class="dim">{media.alt}</div>
							</Show>
						</div>
					</div>
					<Show
						when={media.user_id}
						fallback={<span class="resource-meta">unknown</span>}
					>
						{(id) => (
							<button
								type="button"
								class="resource-meta uploader"
								title={uploader(media)}
								onClick={() => nav(`/user/${id()}`)}
							>
								{uploader(media)}
							</button>
						)}
					</Show>
					<div class="resource-meta">
						<Time date={getTimestampFromUUID(media.id)} />
					</div>
					<div class="resource-meta" title={media.content_type}>
						{media.content_type}
					</div>
					<span class="count">{formatBytes(media.size)}</span>
				</>
			)}
		/>
	);
}
