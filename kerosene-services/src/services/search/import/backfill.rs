use std::collections::HashMap;
use std::{sync::Arc, time::Duration};

use common::v1::types::{
    AuditLogFilter, ChannelId, MediaVerId, MessageId, PaginationDirection, PaginationQuery, RedexId,
    RoomId, User, UserId, error::ErrorCode,
};
use dashmap::DashSet;
use kerosene_search::transform::{
    SearchAuditLogEntry, SearchChannel, SearchMedia, SearchMessage, SearchRedex, SearchRoom,
    SearchRoomMember, SearchUser,
};
use lamprey_backend_core::types::data::{SearchReindexQueue, SearchReindexQueueTarget};
use tantivy::Term;
use tokio::task::JoinSet;
use tracing::error;
use uuid::Uuid;

use crate::prelude::*;
use crate::services::channel::calculate_hotness;
use crate::services::search::{index::AsyncIndexHandle, util::SCHEMA};

const BATCH_SIZE: usize = 100;

#[derive(Clone)]
pub struct BackfillEtl {
    inner: Arc<BackfillEtlInner>,
}

pub struct BackfillEtlInner {
    s: Globals,
    index: AsyncIndexHandle,
    active: DashSet<SearchReindexQueueTarget>,
}

struct ActiveTargetGuard {
    inner: Arc<BackfillEtlInner>,
    target: SearchReindexQueueTarget,
}

impl BackfillEtl {
    pub fn new(s: Globals, index: AsyncIndexHandle) -> Self {
        BackfillEtl {
            inner: Arc::new(BackfillEtlInner {
                s,
                index,
                active: DashSet::new(),
            }),
        }
    }

    pub async fn spawn(self) {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        let mut workers = JoinSet::new();

        loop {
            interval.tick().await;

            // clean up completed workers
            while let Some(res) = workers.try_join_next() {
                if let Err(e) = res {
                    error!("Backfill worker panicked: {e}");
                }
            }

            // (re)start workers
            let concurrency_limit = self.inner.s.config().search.import_concurrency;
            let available_slots = concurrency_limit.saturating_sub(workers.len());
            if available_slots == 0 {
                continue;
            }

            let mut data = match self.inner.s.begin_read().await {
                Ok(d) => d,
                Err(e) => {
                    error!("Failed to begin read: {e}");
                    continue;
                }
            };
            // poll enough rows to skip targets already running in active workers
            let poll_limit = available_slots.saturating_add(self.inner.active.len()) as u32;
            let queues = match data.search_reindex_queue_poll(poll_limit).await {
                Ok(q) => q,
                Err(e) => {
                    error!("Failed to list reindex queue: {e}");
                    continue;
                }
            };

            let mut spawned = 0;
            for queue in queues {
                if spawned >= available_slots {
                    break;
                }
                if !self.inner.active.insert(queue.target.clone()) {
                    continue;
                }
                let guard = ActiveTargetGuard {
                    inner: Arc::clone(&self.inner),
                    target: queue.target.clone(),
                };
                workers.spawn(Arc::clone(&self.inner).spawn_worker(queue, guard));
                spawned += 1;
            }
        }
    }
}

impl BackfillEtlInner {
    async fn spawn_worker(self: Arc<Self>, queue: SearchReindexQueue, _guard: ActiveTargetGuard) {
        let res = match &queue.target {
            SearchReindexQueueTarget::Messages(id) => self.spawn_messages(*id).await,
            SearchReindexQueueTarget::Channels => self.spawn_channels().await,
            SearchReindexQueueTarget::Rooms => self.spawn_rooms().await,
            SearchReindexQueueTarget::Users => self.spawn_users().await,
            SearchReindexQueueTarget::Media => self.spawn_media().await,
            SearchReindexQueueTarget::AuditLogEntries(id) => self.spawn_audit_logs(*id).await,
            SearchReindexQueueTarget::RoomMembers(id) => self.spawn_room_members(*id).await,
            SearchReindexQueueTarget::Redexes => self.spawn_redexes().await,
        };

        if let Err(err) = res {
            error!(
                target = ?queue.target,
                "Backfill worker failed, keeping queue entry for retry: {err}"
            );
            return;
        }

        match self.s.begin().await {
            Ok(mut data) => {
                if let Err(e) = data.search_reindex_queue_delete(queue.target.clone()).await {
                    error!("Failed to delete reindex queue entry: {e}");
                }
                if let Err(e) = data.commit().await {
                    error!("Failed to commit reindex queue deletion: {e}");
                }
            }
            Err(e) => error!("Failed to begin transaction: {e}"),
        }
    }

    async fn spawn_audit_logs(&self, room_id: RoomId) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<Uuid> = None;

        loop {
            let entries = data
                .audit_logs_room_fetch(
                    room_id,
                    PaginationQuery {
                        from: last_id.map(|id| id.into()),
                        to: None,
                        dir: Some(PaginationDirection::B),
                        limit: Some(BATCH_SIZE as u16),
                    },
                    AuditLogFilter::default(),
                )
                .await?;

            if entries.items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(entries.items.len());
            for entry in &entries.items {
                let doc = SearchAuditLogEntry::transform(entry);
                let term = Term::from_field_text(SCHEMA.id, &entry.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            // `gen_paginate!` reverses `PaginationDirection::B` pages into
            // chronological (oldest-first) order, so `first()` is the oldest
            // item on the page and the next backwards cursor.
            if let Some(oldest) = entries.items.first() {
                last_id = Some(*oldest.id);
            }

            if !entries.has_more {
                break;
            }

            // avoid blocking the executor for too long
            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_users(&self) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<UserId> = None;

        loop {
            let res = data
                .user_list(
                    PaginationQuery {
                        from: last_id,
                        to: None,
                        dir: None,
                        limit: Some(BATCH_SIZE as u16),
                    },
                    None,
                )
                .await?;

            if res.items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(res.items.len());
            for user in &res.items {
                let doc = SearchUser::transform(user);
                let term = Term::from_field_text(SCHEMA.id, &user.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = res.items.last() {
                last_id = Some(last.id);
            }

            if !res.has_more {
                break;
            }

            // avoid blocking the executor for too long
            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_media(&self) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_version_id: Option<MediaVerId> = None;

        loop {
            let media_list = data
                .media_list_indexed(last_version_id, BATCH_SIZE as u32)
                .await?;

            if media_list.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(media_list.len());
            for media in &media_list {
                let doc = SearchMedia::transform(media);
                let term = Term::from_field_text(SCHEMA.id, &media.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = media_list.last() {
                last_version_id = Some(last.version_id);
            }

            if media_list.len() < BATCH_SIZE {
                break;
            }

            // avoid blocking the executor for too long
            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_messages(&self, channel_id: ChannelId) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let chan = match data.channel_get(channel_id).await {
            Ok(chan) => chan,
            Err(Error::ApiError(err)) if err.code == ErrorCode::UnknownChannel => {
                // channel was deleted after being queued; clear the queue entry
                return Ok(());
            }
            Err(err) => return Err(err),
        };

        let mut last_id: Option<MessageId> = None;

        loop {
            // lightweight single-query fetch returning messages in descending id order
            // with raw mention ids and `has_thread`, avoiding `populate_all` (per-message
            // thread lookups, room actor loading, and reaction/component queries).
            let items = data
                .message_list_indexed(channel_id, last_id, BATCH_SIZE as u32)
                .await?;

            if items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(items.len());
            for (message, has_thread) in &items {
                let term = Term::from_field_text(SCHEMA.id, &message.id.to_string());
                let doc = SearchMessage::transform_with_thread(
                    message,
                    chan.room_id,
                    chan.parent_id,
                    *has_thread,
                );
                batch.push((term, doc));
            }

            self.index.update_documents(batch).await?;

            // `message_list_indexed` orders by `m.id DESC`, so `last()` is the oldest id
            if let Some((oldest, _)) = items.last() {
                last_id = Some(oldest.id);
            }

            if items.len() < BATCH_SIZE {
                break;
            }

            // avoid blocking the executor for too long
            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_channels(&self) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<ChannelId> = None;

        loop {
            let res = data
                .channel_list_all(PaginationQuery {
                    from: last_id,
                    to: None,
                    dir: None,
                    limit: Some(BATCH_SIZE as u16),
                })
                .await?;

            if res.items.is_empty() {
                break;
            }

            let srv = self.s.services();
            let mut batch = Vec::with_capacity(res.items.len());
            for channel in &res.items {
                let first_message = srv.messages.get_first(channel.id, None).await.ok();
                let doc = SearchChannel::transform(
                    channel,
                    first_message.as_ref(),
                    first_message
                        .as_ref()
                        .map(|m| calculate_hotness(channel, m)),
                );
                let term = Term::from_field_text(SCHEMA.id, &channel.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = res.items.last() {
                last_id = Some(last.id);
            }

            if !res.has_more {
                break;
            }

            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_rooms(&self) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<RoomId> = None;

        loop {
            let res = data
                .room_list_all(PaginationQuery {
                    from: last_id,
                    to: None,
                    dir: None,
                    limit: Some(BATCH_SIZE as u16),
                })
                .await?;

            if res.items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(res.items.len());
            for room in &res.items {
                let doc = SearchRoom::transform(room);
                let term = Term::from_field_text(SCHEMA.id, &room.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = res.items.last() {
                last_id = Some(last.id);
            }

            if !res.has_more {
                break;
            }

            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_redexes(&self) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<RedexId> = None;

        loop {
            let res = data
                .redex_list_all(PaginationQuery {
                    from: last_id,
                    to: None,
                    dir: None,
                    limit: Some(BATCH_SIZE as u16),
                })
                .await?;

            if res.items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(res.items.len());
            for redex in &res.items {
                let doc = SearchRedex::transform(redex);
                let term = Term::from_field_text(SCHEMA.id, &redex.id.to_string());
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = res.items.last() {
                last_id = Some(last.id);
            }

            if !res.has_more {
                break;
            }

            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }

    async fn spawn_room_members(&self, room_id: RoomId) -> Result<()> {
        let mut data = self.s.begin_read().await?;
        let mut last_id: Option<UserId> = None;

        loop {
            let members = data
                .room_member_list(
                    room_id,
                    PaginationQuery {
                        from: last_id,
                        to: None,
                        dir: None,
                        limit: Some(BATCH_SIZE as u16),
                    },
                )
                .await?;

            if members.items.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(members.items.len());
            let user_ids: Vec<UserId> = members.items.iter().map(|m| m.user_id).collect();
            let users = data.user_get_many(&user_ids).await?;
            let user_map: HashMap<UserId, User> = users.into_iter().map(|u| (u.id, u)).collect();

            for member in &members.items {
                let user = match user_map.get(&member.user_id) {
                    Some(u) => u,
                    None => {
                        error!("failed to find user {} in batch", member.user_id);
                        continue;
                    }
                };
                let doc = SearchRoomMember::transform(member, user);
                let term = Term::from_field_text(
                    SCHEMA.id,
                    &format!("{}:{}", member.user_id, member.room_id),
                );
                batch.push((term, doc));
            }

            if !batch.is_empty() {
                self.index.update_documents(batch).await?;
            }

            if let Some(last) = members.items.last() {
                last_id = Some(last.user_id);
            }

            if !members.has_more {
                break;
            }

            tokio::task::yield_now().await;
        }

        let _ = self.index.lazy_commit().await;
        Ok(())
    }
}

impl Drop for ActiveTargetGuard {
    fn drop(&mut self) {
        self.inner.active.remove(&self.target);
    }
}
