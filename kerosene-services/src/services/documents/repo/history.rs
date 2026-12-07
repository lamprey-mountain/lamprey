use std::collections::HashSet;

use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::repo::{
    Change, ChangeGroup, ChangeSource, HistoryPagination, HistoryParams,
};
use common::v1::types::{ChangeId, ChannelId, RepoId, UserId};

use crate::prelude::*;
use crate::services::documents::ServiceDocuments;
use crate::services::documents::repo::RepoOwnerExt;

impl ServiceDocuments {
    /// query dynamically grouped history for a repo
    pub async fn query_repo_history(
        &self,
        user_id: UserId,
        repo_id: RepoId,
        params: HistoryParams,
    ) -> Result<HistoryPagination> {
        let (repo, _) = self.authorize_repo_view(user_id, repo_id).await?;
        let bookmark_id = params.bookmark_id.unwrap_or(repo.default_bookmark_id);
        let (_, bookmark) = self
            .authorize_bookmark_read(user_id, repo_id, bookmark_id)
            .await?;

        let limit = params.limit.unwrap_or(20).clamp(1, 100) as usize;
        let by_changes = params.by_changes.unwrap_or(100).max(1) as usize;
        let before_change_id = parse_cursor(&params.cursor)?;

        let fetch_limit = (limit.saturating_mul(by_changes.min(20))).clamp(100, 2000) as u32;

        let mut data = self.globals.begin_read().await?;
        let raw_changes = data
            .change_ancestors(
                repo_id,
                bookmark.head_id,
                params.file_id,
                &params.source,
                before_change_id,
                fetch_limit + 1,
            )
            .await?;

        let pinned: HashSet<ChangeId> = if params.by_tag.unwrap_or(true) {
            data.bookmark_pinned_change_ids(repo_id, user_id)
                .await?
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };
        drop(data);

        let (groups, cursor) = paginate_grouped_changes(
            raw_changes,
            &pinned,
            &HashSet::new(),
            &params,
            fetch_limit as usize,
            limit,
        );

        let channel_id = repo.owner.channel_id();
        self.hydrate_history_pagination(user_id, Some(channel_id), groups, cursor)
            .await
    }

    /// query dynamically grouped history aggregated across all non-draft documents in a wiki
    pub async fn query_wiki_history(
        &self,
        user_id: UserId,
        wiki_id: ChannelId,
        params: HistoryParams,
    ) -> Result<HistoryPagination> {
        let srv = self.globals.services();
        srv.perms
            .for_channel3(Some(user_id), wiki_id)
            .await?
            .ensure_view()?
            .check()?;

        let limit = params.limit.unwrap_or(20).clamp(1, 100) as usize;
        let by_changes = params.by_changes.unwrap_or(100).max(1) as usize;
        let before_change_id = parse_cursor(&params.cursor)?;
        let fetch_limit = (limit.saturating_mul(by_changes.min(20))).clamp(100, 2000) as u32;

        let mut data = self.globals.begin_read().await?;
        let raw_changes = data
            .wiki_changes(wiki_id, &params.source, before_change_id, fetch_limit + 1)
            .await?;

        let pinned: HashSet<ChangeId> = if params.by_tag.unwrap_or(true) {
            data.wiki_pinned_change_ids(wiki_id)
                .await?
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };
        drop(data);

        let (groups, cursor) = paginate_grouped_changes(
            raw_changes,
            &pinned,
            &HashSet::new(),
            &params,
            fetch_limit as usize,
            limit,
        );

        self.hydrate_history_pagination(user_id, Some(wiki_id), groups, cursor)
            .await
    }

    async fn hydrate_history_pagination(
        &self,
        viewer_id: UserId,
        channel_id: Option<ChannelId>,
        changes: Vec<ChangeGroup>,
        cursor: Option<String>,
    ) -> Result<HistoryPagination> {
        let srv = self.globals.services();
        let mut user_id_set = HashSet::new();
        for group in &changes {
            for author in &group.authors {
                user_id_set.insert(*author);
            }
        }
        let user_ids: Vec<UserId> = user_id_set.into_iter().collect();

        let users = srv.users.get_many(&user_ids).await?;

        let (room_members, thread_members) = if let Some(channel_id) = channel_id {
            let mut data = self.globals.begin_read().await?;
            let channel = srv.channels.get(channel_id, Some(viewer_id)).await?;
            let room_members = if let Some(room_id) = channel.room_id {
                data.room_member_get_many(room_id, &user_ids).await?
            } else {
                vec![]
            };
            let thread_members = data.thread_member_get_many(channel_id, &user_ids).await?;
            (room_members, thread_members)
        } else {
            (vec![], vec![])
        };

        Ok(HistoryPagination {
            changes,
            users,
            room_members,
            thread_members,
            cursor,
        })
    }
}

/// group newest-first `Change` records into `ChangeGroup` entries according to `HistoryParams`
pub fn group_changes(
    changes: &[Change],
    pinned_change_ids: &HashSet<ChangeId>,
    deploy_change_ids: &HashSet<ChangeId>,
    params: &HistoryParams,
) -> Vec<ChangeGroup> {
    if changes.is_empty() {
        return vec![];
    }

    let by_author = params.by_author.unwrap_or(true);
    let by_tag = params.by_tag.unwrap_or(true);
    let by_deploy = params.by_deploy.unwrap_or(true);
    let by_time = params.by_time.unwrap_or(3600) as i64;
    let by_changes = params.by_changes.unwrap_or(100).max(1) as usize;

    let mut groups = Vec::new();
    let mut slice_start = 0usize;

    for i in 1..changes.len() {
        let prev = &changes[i - 1];
        let curr = &changes[i];
        let group_len = i - slice_start;

        let mut split = false;

        if curr.repo_id != prev.repo_id {
            split = true;
        }

        if group_len >= by_changes {
            split = true;
        }

        if by_author && sorted_authors(curr) != sorted_authors(prev) {
            split = true;
        }

        let time_gap = (*prev.created_at - *curr.created_at).whole_seconds().abs();
        if time_gap > by_time {
            split = true;
        }

        if by_tag && pinned_change_ids.contains(&curr.id) {
            split = true;
        }

        if by_deploy
            && (curr.source == ChangeSource::Deploy || deploy_change_ids.contains(&curr.id))
        {
            split = true;
        }

        if split {
            groups.push(build_change_group(&changes[slice_start..i]));
            slice_start = i;
        }
    }

    groups.push(build_change_group(&changes[slice_start..]));
    groups
}

fn paginate_grouped_changes(
    mut raw_changes: Vec<Change>,
    pinned_change_ids: &HashSet<ChangeId>,
    deploy_change_ids: &HashSet<ChangeId>,
    params: &HistoryParams,
    fetch_limit: usize,
    limit: usize,
) -> (Vec<ChangeGroup>, Option<String>) {
    let raw_has_more = raw_changes.len() > fetch_limit;
    if raw_has_more {
        raw_changes.truncate(fetch_limit);
    }

    // Hide implicit empty Initial root change unless explicitly requested in `params.source`
    if params.source.is_empty() {
        raw_changes.retain(|c| c.source != ChangeSource::Initial);
    }

    let mut groups = group_changes(&raw_changes, pinned_change_ids, deploy_change_ids, params);

    if groups.len() > limit {
        groups.truncate(limit);
        let cursor = groups.last().map(|g| g.start_change_id.to_string());
        (groups, cursor)
    } else if raw_has_more {
        if groups.len() > 1 {
            // Drop potentially incomplete trailing group at fetch buffer edge
            groups.pop();
        }
        let cursor = groups.last().map(|g| g.start_change_id.to_string());
        (groups, cursor)
    } else {
        (groups, None)
    }
}

fn build_change_group(slice: &[Change]) -> ChangeGroup {
    // slice is newest-first: slice[0] is end, slice[last] is start
    let newest = &slice[0];
    let oldest = &slice[slice.len() - 1];

    let mut sources = Vec::new();
    let mut authors = Vec::new();
    let mut seen_authors = HashSet::new();
    let mut stat_added = 0u64;
    let mut stat_removed = 0u64;

    for change in slice {
        if !sources.contains(&change.source) {
            sources.push(change.source);
        }
        for author in &change.authors {
            if seen_authors.insert(*author) {
                authors.push(*author);
            }
        }
        stat_added = stat_added.saturating_add(change.stat_added);
        stat_removed = stat_removed.saturating_add(change.stat_removed);
    }

    let (summary, auto_summary, description, auto_description) = if slice.len() == 1 {
        (
            newest.summary.clone(),
            newest.auto_summary.clone(),
            newest.description.clone(),
            newest.auto_description.clone(),
        )
    } else {
        (
            slice.iter().find_map(|c| c.summary.clone()),
            slice.iter().find_map(|c| c.auto_summary.clone()),
            slice.iter().find_map(|c| c.description.clone()),
            slice.iter().find_map(|c| c.auto_description.clone()),
        )
    };

    ChangeGroup {
        start_change_id: oldest.id,
        end_change_id: newest.id,
        start_time: oldest.created_at,
        end_time: newest.created_at,
        sources,
        authors,
        stat_added,
        stat_removed,
        change_count: slice.len() as u32,
        summary,
        auto_summary,
        description,
        auto_description,
    }
}

fn sorted_authors(change: &Change) -> Vec<UserId> {
    let mut authors = change.authors.clone();
    authors.sort();
    authors.dedup();
    authors
}

fn parse_cursor(cursor: &Option<String>) -> Result<Option<ChangeId>> {
    match cursor {
        None => Ok(None),
        Some(raw) => {
            let id: ChangeId = raw.parse().map_err(|_| {
                Error::ApiError(ApiError::with_message(
                    ErrorCode::InvalidData,
                    "invalid history cursor".to_string(),
                ))
            })?;
            Ok(Some(id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::v1::types::util::Time;
    use std::time::Duration;

    fn make_change(
        repo_id: RepoId,
        source: ChangeSource,
        authors: Vec<UserId>,
        created_at: Time,
        added: u64,
        removed: u64,
    ) -> Change {
        Change {
            id: ChangeId::new(),
            repo_id,
            parents: vec![],
            source,
            authors,
            creator_id: None,
            summary: None,
            auto_summary: None,
            description: None,
            auto_description: None,
            stat_added: added,
            stat_removed: removed,
            entrypoint_id: None,
            created_at,
        }
    }

    #[test]
    fn groups_by_author_time_tag_deploy_and_count() {
        let repo_id = RepoId::new();
        let alice = UserId::new();
        let bob = UserId::new();
        let t0 = Time::now_utc();

        // Newest-first: c4 (alice, +100s), c3 (alice, +60s, tagged), c2 (alice, +30s), c1 (bob, 0s)
        let c4 = make_change(
            repo_id,
            ChangeSource::Auto,
            vec![alice],
            t0 + Duration::from_secs(100),
            4,
            1,
        );
        let c3 = make_change(
            repo_id,
            ChangeSource::Auto,
            vec![alice],
            t0 + Duration::from_secs(60),
            3,
            0,
        );
        let c2 = make_change(
            repo_id,
            ChangeSource::Auto,
            vec![alice],
            t0 + Duration::from_secs(30),
            2,
            1,
        );
        let c1 = make_change(repo_id, ChangeSource::Auto, vec![bob], t0, 1, 0);

        let mut pinned = HashSet::new();
        pinned.insert(c3.id);

        let groups = group_changes(
            &[c4.clone(), c3.clone(), c2.clone(), c1.clone()],
            &pinned,
            &HashSet::new(),
            &HistoryParams::default(),
        );

        // Expect 3 groups: [c4], [c3..c2] (tag ends at c3!), [c1] (different author)
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].start_change_id, c4.id);
        assert_eq!(groups[0].end_change_id, c4.id);

        assert_eq!(groups[1].end_change_id, c3.id);
        assert_eq!(groups[1].start_change_id, c2.id);
        assert_eq!(groups[1].change_count, 2);
        assert_eq!(groups[1].stat_added, 5);
        assert_eq!(groups[1].stat_removed, 1);

        assert_eq!(groups[2].start_change_id, c1.id);
        assert_eq!(groups[2].end_change_id, c1.id);
    }

    #[test]
    fn respects_disabling_author_and_tag_splits_and_enforces_deploy_split() {
        let repo_id = RepoId::new();
        let alice = UserId::new();
        let bob = UserId::new();
        let t0 = Time::now_utc();

        let c3 = make_change(
            repo_id,
            ChangeSource::Auto,
            vec![alice],
            t0 + Duration::from_secs(20),
            2,
            0,
        );
        let c2 = make_change(
            repo_id,
            ChangeSource::Deploy,
            vec![bob],
            t0 + Duration::from_secs(10),
            1,
            0,
        );
        let c1 = make_change(repo_id, ChangeSource::Manual, vec![alice], t0, 5, 2);

        let params = HistoryParams {
            by_author: Some(false),
            by_tag: Some(false),
            by_deploy: Some(true),
            by_time: Some(3600),
            by_changes: Some(100),
            ..Default::default()
        };

        let groups = group_changes(
            &[c3.clone(), c2.clone(), c1.clone()],
            &HashSet::new(),
            &HashSet::new(),
            &params,
        );
        // Splits at c2 (Deploy): [c3], [c2..c1]
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].end_change_id, c3.id);
        assert_eq!(groups[1].end_change_id, c2.id);
        assert_eq!(groups[1].start_change_id, c1.id);
        assert_eq!(groups[1].authors.len(), 2);
        assert_eq!(
            groups[1].sources,
            vec![ChangeSource::Deploy, ChangeSource::Manual]
        );
    }
}
