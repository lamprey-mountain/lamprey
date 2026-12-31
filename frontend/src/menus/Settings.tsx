import { Show } from "solid-js";
import { useCurrentUser } from "@/contexts/currentUser";
import { useModals } from "@/contexts/modal";
import { useNavigate } from "@/contexts/router";
import { Item, Menu } from "./Parts";

export const SettingsMenu = () => {
	const [, modalCtl] = useModals();
	const nav = useNavigate();
	const user = useCurrentUser();

	// TODO: only show server settings if user has a relevant permission?

	return (
		<Menu>
			<Item onClick={() => nav("/settings")}>Profile</Item>
			<Item
				onClick={() =>
					nav("/room/00000000-0000-7000-0000-736572766572/settings")
				}
			>
				Server
			</Item>
			<Show when={user()}>
				<Item
					onClick={() => modalCtl.open({ type: "logout" })}
					color="danger"
				>
					Log out
				</Item>
			</Show>
		</Menu>
	);
};
