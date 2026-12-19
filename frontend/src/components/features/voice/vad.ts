import { createSignal, onCleanup } from "solid-js";
// Bundle the worklet as same-origin JS instead of a raw data: URL.
import vadProcessorUrl from "@/components/features/voice/VADProcessor.ts?worker&url";
import { logger } from "@/utils/logger";

// TODO: investigate more ways to debounce
// deep neural network: https://www.microsoft.com/en-us/research/wp-content/uploads/2017/04/Tashev-Mirsamadi_DNN-based-Causal-VAD.pdf
// another implementation: https://github.com/snakers4/silero-vad
export const createVAD = () => {
	const vadLog = logger.for("vad");
	vadLog.debug("init");

	const [hasVoiceActivity, setHasVoiceActivity] = createSignal(false);
	const [rms, setRms] = createSignal(0);
	const ctx = new AudioContext();
	let source: MediaStreamAudioSourceNode | undefined;
	let node: AudioWorkletNode | undefined;

	const initWorklet = async () => {
		try {
			await ctx.audioWorklet.addModule(vadProcessorUrl);
			node = new AudioWorkletNode(ctx, "vad-processor");
			node.port.onmessage = (event) => {
				if (event.data && typeof event.data.hasVoiceActivity === "boolean") {
					setHasVoiceActivity(event.data.hasVoiceActivity);
					setRms(event.data.rms);
				}
			};
			if (source) {
				source.connect(node);
			}
		} catch (e) {
			vadLog.error("failed to initialize audio worklet", e);
		}
	};

	initWorklet();

	onCleanup(() => {
		vadLog.debug("cleanup");
		node?.disconnect();
		source?.disconnect();
		ctx.close();
	});

	return {
		hasVoiceActivity,
		rms,
		// connect(track: MediaTrack) {},
		// TODO: handle stream end/stop
		connect(stream: MediaStream) {
			source?.disconnect();
			source = ctx.createMediaStreamSource(stream);
			if (node) {
				source.connect(node);
			}
			if (ctx.state === "suspended") {
				ctx.resume();
			}
			vadLog.debug("new stream connected");
		},
	};
};
