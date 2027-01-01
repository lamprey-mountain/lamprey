// A paused seek can present a new frame or stay inside the old one. Compare
// presentation timestamps, never the number of compositor callbacks per second.
export function frameStepper(video: HTMLVideoElement) {
	let shown: number | undefined;
	let callback: number | undefined;
	let raf = 0;
	let pending = 0;
	let target: number | undefined;
	let origin: number | undefined;

	const observe: VideoFrameRequestCallback = (_, frame) => {
		shown = frame.mediaTime;
		callback = video.requestVideoFrameCallback(observe);
	};
	if (typeof video.requestVideoFrameCallback === "function") {
		callback = video.requestVideoFrameCallback(observe);
	}

	function cancel() {
		cancelAnimationFrame(raf);
		target = undefined;
		pending = 0;
	}

	function seek(time: number) {
		target = Math.min(video.duration, Math.max(0, time));
		video.currentTime = target;
	}

	function advance() {
		if (!pending || video.seeking || target !== undefined) return;
		const direction = Math.sign(pending);
		pending -= direction;
		origin = shown;
		if (origin === undefined) {
			// No frame timing API, or the first frame hasn't been painted yet.
			seek(video.currentTime + direction / 30);
		} else if (direction < 0) {
			// Just before this presentation timestamp is the previous frame.
			seek(origin - 0.001);
		} else {
			// Probe forward in small increments, including on variable-rate video.
			seek(video.currentTime + 1 / 120);
		}
	}

	function settled() {
		if (video.seeking || !video.paused) return;
		if (
			target !== undefined && origin !== undefined && shown === origin &&
			target > origin && target < video.duration && target - origin < 1
		) {
			seek(target + 1 / 120);
			return;
		}
		target = undefined;
		advance();
	}

	function seeked() {
		if (target === undefined && !pending) return;
		// seeked can precede the compositor callback for the destination frame.
		raf = requestAnimationFrame(() => {
			raf = requestAnimationFrame(settled);
		});
	}

	function reset() {
		cancel();
		shown = undefined;
	}

	video.addEventListener("seeked", seeked);
	video.addEventListener("play", cancel);
	video.addEventListener("emptied", reset);
	return {
		step(direction: -1 | 1) {
			if (!Number.isFinite(video.duration)) return;
			video.pause();
			pending = Math.max(-4, Math.min(4, pending + direction));
			advance();
		},
		cancel,
		dispose() {
			cancel();
			video.removeEventListener("seeked", seeked);
			video.removeEventListener("play", cancel);
			video.removeEventListener("emptied", reset);
			if (callback !== undefined) video.cancelVideoFrameCallback(callback);
		},
	};
}
