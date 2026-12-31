import type { User } from "sdk";
import { type Component, createMemo, For, Show } from "solid-js";
import { Dynamic } from "solid-js/web";
import {
	Appearance,
	Applications,
	AuditLog,
	Authentication,
	Blocked,
	Chat,
	Connections,
	EmbedDebugger,
	Keybinds,
	Language,
	Notifications,
	Privacy,
	Profile,
	Sessions,
	Voice,
} from "@/components/features/user_settings/mod";
import { useModals } from "@/contexts/modal";
import { useNavigate } from "@/contexts/router";
import { useRovingTabindex } from "@/hooks/useRovingTabindex";

// Tab type definitions with proper discriminated unions
type CategoryTab = { category: string };

type PageTab = {
	name: string;
	path: string;
	component: Component<{ user: User }>;
	noPad?: boolean;
};

type TabItem = CategoryTab | PageTab;

// Helper for type-safe matching with SolidJS Switch/Match
function _matches<S extends TabItem>(
	e: TabItem,
	predicate: (e: TabItem) => e is S,
): S | false {
	return predicate(e) ? e : false;
}

// Type guard function
function isCategoryTab(tab: TabItem): tab is CategoryTab {
	return "category" in tab;
}

function isPageTab(tab: TabItem): tab is PageTab {
	return "path" in tab;
}

const tabs: TabItem[] = [
	{ category: "account" },
	{ name: "profile", path: "", component: Profile },
	{ name: "authentication", path: "authentication", component: Authentication },
	{ name: "data & privacy", path: "privacy", component: Privacy },
	{ name: "sessions", path: "sessions", component: Sessions },
	{ name: "audit log", path: "audit-log", component: AuditLog },
	{ name: "blocked users", path: "blocks", component: Blocked },
	{ name: "connections", path: "connections", component: Connections },
	{ category: "application" },
	{ name: "appearance", path: "appearance", component: Appearance },
	{ name: "notifications", path: "notifications", component: Notifications },
	{ name: "voice", path: "voice", component: Voice },
	{ name: "chat", path: "chat", component: Chat },
	{ name: "language", path: "language", component: Language },
	{ name: "keybinds", path: "keybinds", component: Keybinds },
	{ category: "developer" },
	{
		name: "applications",
		path: "applications",
		component: Applications,
		noPad: true,
	},
	{
		name: "embed debugger",
		path: "embeds",
		component: EmbedDebugger,
	},
];

type GroupedTab = {
	category: string;
	items: PageTab[];
};

const tabId = (tab: PageTab) => `path:${tab.path}`;

function groupTabsByCategory(tabs: TabItem[]): GroupedTab[] {
	const groups: GroupedTab[] = [];
	let currentGroup: GroupedTab | null = null;

	for (const tab of tabs) {
		if (isCategoryTab(tab)) {
			currentGroup = { category: tab.category, items: [] };
			groups.push(currentGroup);
		} else if (currentGroup) {
			currentGroup.items.push(tab);
		}
	}

	return groups.filter((g) => g.items.length > 0);
}

export const UserSettings = (props: { user: User; page: string }) => {
	const nav = useNavigate();
	const [, modalCtl] = useModals();
	const currentTab = (): PageTab | undefined => {
		const tab = tabs.find((i) => isPageTab(i) && i.path === (props.page ?? ""));
		return tab && isPageTab(tab) ? tab : undefined;
	};
	const groupedTabs = createMemo(() => groupTabsByCategory(tabs));
	const roving = useRovingTabindex({
		ids: () => tabs.filter(isPageTab).map(tabId),
		initialId: () => {
			const tab = currentTab();
			return tab ? tabId(tab) : undefined;
		},
	});

	return (
		<div class="settings">
			<header>
				user settings <a href="/">home</a>
			</header>
			<nav {...roving.containerProps}>
				<ul>
					<For each={groupedTabs()}>
						{(group, groupIdx) => (
							<>
								<div
									class="dim"
									style={{
										"margin-top": groupIdx() === 0 ? "" : "12px",
										margin: "2px 8px",
									}}
								>
									{group.category}
								</div>
								<For each={group.items}>
									{(tab) => (
										<li>
											<a
												href={`/settings/${tab.path}`}
												data-roving-id={tabId(tab)}
												tabIndex={roving.tabIndex(tabId(tab))}
												onClick={(e) => {
													e.preventDefault();
													nav(`/settings/${tab.path}`);
												}}
											>
												{tab.name}
											</a>
										</li>
									)}
								</For>
							</>
						)}
					</For>
					<li>
						<a
							href="/credits"
							onClick={(e) => {
								e.preventDefault();
								nav("/credits");
							}}
						>
							credits
						</a>
					</li>
				</ul>
				<button
					type="button"
					class="action danger"
					onClick={() => modalCtl.open({ type: "logout" })}
				>
					log out
				</button>
			</nav>
			<main classList={{ padded: !currentTab()?.noPad }}>
				<Show when={currentTab()} fallback="unknown page">
					<Dynamic component={currentTab()?.component} user={props.user} />
				</Show>
			</main>
		</div>
	);
};
