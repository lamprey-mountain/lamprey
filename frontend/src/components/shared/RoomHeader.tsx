import type { Room } from "sdk";
import { useCtx } from "@/app/context";
import { Icon } from "@/atoms/Icon";
import { SearchInput } from "@/components/features/search/SearchInput";
import { icMembers } from "@/utils/icons";

type RoomHeaderProps = {
	room: Room;
};

export const RoomHeader = (props: RoomHeaderProps) => {
	const ctx = useCtx();

	const toggleMembers = () => {
		const c = ctx.preferences();
		ctx.setPreferences({
			...c,
			frontend: {
				...c.frontend,
				showMembers: !(c.frontend.showMembers ?? true),
			},
		});
	};

	return (
		<header
			class="chat-header menu-room"
			style="display:flex"
			data-room-id={props.room.id}
		>
			<b>home</b>
			<div class="spacer"></div>
			<SearchInput room={props.room} />
			<menu class="menu">
				<button
					type="button"
					class="button icon-button"
					aria-keyshortcuts="Control+U"
					onClick={toggleMembers}
					title="Show members"
				>
					<Icon src={icMembers} alt="Members" />
				</button>
			</menu>
		</header>
	);
};
