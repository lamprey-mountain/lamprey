import { createMemo, Match, Switch } from "solid-js";
import { useRepos } from "@/api";
import type { ChannelT } from "@/types";
import { useDocument } from "./context";
import { DocumentDiffView } from "./DocumentDiffView";
import { DocumentEditor } from "./DocumentEditor";
import { DocumentHeader } from "./DocumentHeader";
import type { ChangeSelection } from "./types";

// TODO: skeleton ui while document loads

export type DocumentProps = {
	channel: ChannelT;
	onClose?: () => void;
};

export const Document = (props: DocumentProps) => {
	const repos = useRepos();
	const doc = useDocument();

	const currentBookmark = createMemo(() =>
		repos.bookmarks.get(doc.bookmarkId()),
	);

	// Resolve live DocumentId for active bookmarks (fast-pathing the default bookmark
	// before the bookmark list finishes loading)
	const activeDocumentId = createMemo(() => {
		const bookmark = currentBookmark();
		if (bookmark) {
			if (bookmark.state !== "Active") return undefined;
			return (
				bookmark.root_document_id ??
				(bookmark.id === doc.defaultBookmarkId()
					? doc.defaultDocumentId()
					: undefined)
			);
		}
		if (doc.bookmarkId() === doc.defaultBookmarkId()) {
			return doc.defaultDocumentId();
		}
		return undefined;
	});

	// Frozen (Merged or Pinned) bookmarks have no live document; show their head snapshot read-only
	const frozenHeadChangeId = createMemo(() => {
		const bookmark = currentBookmark();
		if (!bookmark || bookmark.state === "Active") return undefined;
		return bookmark.head_id;
	});

	// Bi-directional range selection between selected and hovered history groups (UUIDv7 ordered)
	const activeChange = createMemo<ChangeSelection | null>(() => {
		const hover = doc.hoverChange();
		const selected = doc.selectedChange();

		if (hover && selected) {
			const startChangeId =
				hover.startChangeId < selected.startChangeId
					? hover.startChangeId
					: selected.startChangeId;
			const endChangeId =
				hover.endChangeId > selected.endChangeId
					? hover.endChangeId
					: selected.endChangeId;
			return { startChangeId, endChangeId };
		}
		return hover ?? selected;
	});

	return (
		<>
			<DocumentHeader channel={props.channel} onClose={props.onClose} />
			<div class="document-wrapper">
				<main class="document-main">
					<Switch>
						<Match when={activeChange()}>
							{(change) => (
								<DocumentDiffView
									repoId={doc.repoId()}
									change={change()}
									placeholder="revision has no content"
								/>
							)}
						</Match>
						<Match when={frozenHeadChangeId()}>
							{(headId) => (
								<DocumentDiffView
									repoId={doc.repoId()}
									snapshotChangeId={headId()}
									placeholder="revision has no content"
								/>
							)}
						</Match>
						<Match when={activeDocumentId()} keyed>
							{(documentId) => (
								<DocumentEditor
									channelId={props.channel.id}
									documentId={documentId}
									placeholder="write something cool..."
								/>
							)}
						</Match>
					</Switch>
				</main>
			</div>
		</>
	);
};
