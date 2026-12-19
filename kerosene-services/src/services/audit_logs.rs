use common::v1::types::{
    AuditLogEntryId, AuditLogFilter, AuditLogPaginationResponse, PaginationDirection,
    PaginationQuery, RoomId, audit_logs::resolve::AuditLogResolve,
};

use crate::prelude::*;

pub struct ServiceAuditLogs {
    state: Globals,
}

impl ServiceAuditLogs {
    pub fn new(state: Globals) -> Self {
        Self { state }
    }

    pub async fn list(
        &self,
        room_id: RoomId,
        mut paginate: PaginationQuery<AuditLogEntryId>,
        filter: AuditLogFilter,
    ) -> Result<AuditLogPaginationResponse> {
        // an unpaginated request should start at the newest entries, not the
        // oldest ones (the generic pagination default is forwards)
        if paginate.dir.is_none() && paginate.from.is_none() && paginate.to.is_none() {
            paginate.dir = Some(PaginationDirection::B);
        }

        let mut data = self.state.begin().await?;

        let entries = data
            .audit_logs_room_fetch(room_id, paginate, filter.clone())
            .await?;

        let mut resolve = AuditLogResolve::default();

        for entry in &entries.items {
            resolve.add(entry);
        }

        let srv = self.state.services();
        let cached_room = srv.cache.load_room(room_id, false).await.ok();

        let mut threads = Vec::new();
        let mut missing_threads = Vec::new();

        if let Some(snapshot) = cached_room.as_ref().and_then(|r| r.get_data()) {
            for thread_id in &resolve.threads {
                if let Some(chan) = snapshot.channels.get(thread_id) {
                    threads.push(chan.inner.clone());
                } else if let Some(thread) =
                    snapshot.threads.as_ref().and_then(|t| t.get(thread_id))
                {
                    threads.push(thread.thread.clone());
                } else {
                    missing_threads.push(*thread_id);
                }
            }
        } else {
            // no cached room (e.g., user audit logs), treat all threads as missing
            missing_threads.extend(resolve.threads.iter().cloned());
        }

        if !missing_threads.is_empty() {
            let mut more_threads = srv.channels.get_many(&missing_threads, None).await?;
            threads.append(&mut more_threads);
        }

        // NOTE: will this always remove everything?
        threads.retain(|chan| !chan.is_archived() || chan.is_thread());

        let user_ids: Vec<_> = resolve.users.iter().cloned().collect();
        let users = srv.users.get_many(&user_ids).await?;

        let mut room_members = Vec::new();
        if let Some(cached_room) = cached_room.as_ref().and_then(|r| r.get_data()) {
            for user_id in &resolve.users {
                if let Some(member) = cached_room.members.get(user_id) {
                    room_members.push(member.member.clone());
                }
            }
        }

        let mut webhooks = Vec::new();
        for webhook_id in &resolve.webhooks {
            if let Ok(webhook) = data.webhook_get(*webhook_id).await {
                webhooks.push(webhook);
            }
        }

        let tags = if resolve.tags.is_empty() {
            vec![]
        } else {
            let tag_ids: Vec<_> = resolve.tags.into_iter().collect();
            data.tag_get_for_room(room_id, &tag_ids).await?
        };

        // PERF: dont require awaiting for rollback
        data.rollback().await?;

        Ok(AuditLogPaginationResponse {
            audit_log_entries: entries.items,
            threads,
            users,
            room_members,
            webhooks,
            tags,
            has_more: entries.has_more,
            cursor: entries.cursor,
        })
    }
}
