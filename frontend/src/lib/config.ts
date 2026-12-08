// TODO: move to contexts/config.tsx

import { createContext, type FlowProps, useContext } from "solid-js";

export type Config = {
	api_url: string;
	cdn_url: string;
	/** forces websocket instead of webtransport */
	myIspSucks?: boolean;
};

const configCtx = createContext<Config | undefined>();

let currentConfig: Config | undefined;

export const useConfig = (): Config => {
	const config = useContext(configCtx) ?? currentConfig;
	if (!config) {
		throw new Error("useConfig must be used within a ConfigProvider");
	}
	return config;
};

export const ConfigProvider = (props: FlowProps<{ value: Config }>) => {
	currentConfig = props.value;
	return configCtx.Provider(props);
};
