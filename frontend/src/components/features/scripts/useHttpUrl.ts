import type { ServerInfo } from "sdk";
import { createMemo, createResource } from "solid-js";
import { useApi } from "@/api";

let serverInfoPromise: Promise<ServerInfo | null> | undefined;

export const useHttpUrl = (shortname: () => string | undefined) => {
	const api = useApi();

	const [serverInfo] = createResource(() => {
		if (!serverInfoPromise) {
			serverInfoPromise = api.client.http
				.GET("/api/v1/server/@self")
				.then(({ data }) => (data ?? null) as ServerInfo | null)
				.catch((error) => {
					serverInfoPromise = undefined;
					throw error;
				});
		}

		return serverInfoPromise;
	});

	return createMemo(() => {
		const info = serverInfo();
		const features = info?.features as
			| { redex?: { suffix?: string } }
			| undefined;
		const suffix = features?.redex?.suffix?.replace(/^\.+/, "");
		const name = shortname();
		if (!info || !suffix || !name) return;

		const { protocol } = new URL(info.api_url);
		return `${protocol}//${name}.${suffix}`;
	});
};
