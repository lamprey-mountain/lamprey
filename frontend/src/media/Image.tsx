import type { Media } from "sdk";
import { createEffect, createMemo, createSignal, on, Show } from "solid-js";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { useMessageTabbable } from "@/contexts/message-focus";
import { useModals } from "@/contexts/modal";
import { flags } from "@/lib/flags.ts";
import { icDownload as iconDownload } from "@/utils/icons";
import { icWarning } from "@/utils/icons.ts";
import {
	formatBytes,
	getGifv,
	getThumbFromId,
	getUrl,
	Loader,
	type MediaProps,
	NSFW_KEY,
	NSFW_THRESHOLD,
	Resize,
} from "./util.tsx";

const animatedImageTypes = new Set([
	"image/gif",
	"image/png", // APNG can also be served as image/png
	"image/apng",
	"image/webp",
	"image/avif",
	"image/avif-sequence",
	"image/heif-sequence",
	"image/heic-sequence",
	"image/jxl",
]);

type ImageViewProps = MediaProps & {
	thumb_width?: number;
	thumb_height?: number;
	spoiler?: boolean;
	/** other images from the same message, for left/right navigation */
	gallery?: Media[];
};

export const ImageView = (props: ImageViewProps) => {
	const ctx = useCtx();
	const [, modalctl] = useModals();
	const tabbable = useMessageTabbable();
	const [loaded, setLoaded] = createSignal(false);
	const [failedGifv, setFailedGifv] = createSignal<string>();

	const height = () => {
		const metadata = props.media.metadata as any;
		if (metadata.type === "Image") {
			return metadata.height;
		}
		return 0;
	};

	const width = () => {
		const metadata = props.media.metadata as any;
		if (metadata.type === "Image") {
			return metadata.width;
		}
		return 0;
	};

	const isNsfw = createMemo(() => {
		const scan = props.media.scans?.find((i) => i.key === NSFW_KEY);
		const score = scan?.result ?? 0;
		return score > NSFW_THRESHOLD;
	});
	const isSpoiler = () => props.spoiler ?? false;

	const [blurred, setBlurred] = createSignal(isNsfw() || isSpoiler());
	const blurred2 = () => blurred() && (flags.has("nsfw_blur") || isSpoiler());
	const animateGif = () => ctx.preferences().frontend.autoplay_gifs && !blurred2();
	const showGifv = () =>
		props.media.has_gifv && animateGif() && failedGifv() !== props.media.id;
	// Bypass previously cached animated responses for still image formats.
	const stillImage = () => {
		const mime = props.media.content_type.split(";")[0].trim().toLowerCase();
		return !mime.startsWith("video/") && !animatedImageTypes.has(mime);
	};
	const thumbUrl = () =>
		getThumbFromId(
			props.media.id,
			props.thumb_width ?? 320,
			stillImage() || (props.media.has_gifv && !animateGif()) ? false : undefined,
		);

	createEffect(
		on(
			() => props.media.id,
			(id, prev) => {
				if (id !== prev) setBlurred(isNsfw() || isSpoiler());
			},
		),
	);

	const activate = (e: Event) => {
		e.stopPropagation();
		if (blurred2()) {
			setBlurred(false);
		} else {
			modalctl.open({
				type: "media",
				media: props.media,
				gallery: props.gallery,
			});
		}
	};

	// FIXME: media overlay text sometimes has very low contrast
	// i should make it swap between light/dark text depending on the background?

	return (
		<Resize height={height()} width={width()} ratio={width() / height()}>
			<article
				class="media image"
				classList={{ blurred: blurred2() }}
				tabIndex={tabbable() ? 0 : -1}
				onClick={activate}
				onKeyDown={(e) => {
					if (e.target !== e.currentTarget) return;
					if (e.key === "Enter" || e.key === " ") {
						e.preventDefault();
						activate(e);
					}
				}}
			>
				<Loader loaded={loaded()} />
				<Show
					when={showGifv()}
					fallback={
							<img
								src={thumbUrl()}
								alt={props.media.alt ?? undefined}
								height={height()!}
								width={width()!}
								ref={(el) => {
									if (el.complete && el.naturalWidth > 0) setLoaded(true);
								}}
								onLoad={() => setLoaded(true)}
								onEmptied={() => setLoaded(false)}
							/>
					}
				>
					<video
						src={getGifv(props.media)}
						aria-label={props.media.alt ?? props.media.filename}
						height={height()}
						width={width()}
						muted
						loop
						autoplay
						playsinline
						onEmptied={() => setLoaded(false)}
						onLoadedData={() => setLoaded(true)}
						onError={() => setFailedGifv(props.media.id)}
					/>
				</Show>
				<Show when={blurred2()}>
					<div class="media-overlay">
						<Icon src={icWarning} />
						{isNsfw() ? "nsfw" : "spoiler"}
					</div>
				</Show>
				<a
					class="download"
					download={props.media.filename}
					href={getUrl(props.media)}
					tabIndex={tabbable() ? 0 : -1}
					onClick={(e) => e.stopPropagation()}
				>
					<button type="button" class="button" tabIndex={-1}>
						<Icon src={iconDownload} alt="download" />
					</button>
				</a>
				<footer class="info dim">
					{props.media.filename} - {formatBytes(props.media.size)}
				</footer>
			</article>
		</Resize>
	);
};
