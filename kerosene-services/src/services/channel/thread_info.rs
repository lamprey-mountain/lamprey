use std::collections::{HashMap, HashSet};

use common::v1::types::thread::{ThreadEnrichment, ThreadInclude, ThreadList};
use common::v1::types::{Channel, ChannelId, ChannelType, PaginationResponse, Permission, UserId};

use super::ServiceChannels;
use crate::prelude::*;

impl ServiceChannels {
    /// Keep pins outside pagination: an old pinned thread must neither displace
    /// page results nor become the cursor for the next page.
    pub async fn thread_page(
        &self,
        user_id: UserId,
        page: PaginationResponse<Channel>,
        include: ThreadInclude,
        pins_for: Option<ChannelId>,
    ) -> Result<ThreadList> {
        let mut threads = page.items;
        let mut ids: Vec<_> = threads.iter().map(|t| t.id).collect();
        self.populate_private(&mut threads, user_id).await?;
        self.populate_online(&mut threads, &ids).await?;
        let mut pinned_threads = Vec::new();
        if let Some(parent_id) = pins_for {
            let parent = self.get(parent_id, None).await?;
            let on_page: HashSet<_> = ids.drain(..).collect();
            let pins: Vec<_> = parent
                .pinned_thread_ids
                .into_iter()
                .filter(|id| !on_page.contains(id))
                .collect();
            pinned_threads = self.get_many(&pins, Some(user_id)).await?;
            pinned_threads.retain(|t| {
                t.parent_id == Some(parent_id) && t.is_thread() && t.deleted_at.is_none()
            });
        }
        let enrichment = self
            .enrich_threads(user_id, threads.iter().chain(&pinned_threads), include)
            .await?;
        pinned_threads.retain(|t| enrichment.thread_info.contains_key(&t.id));
        Ok(ThreadList {
            threads,
            pinned_threads,
            total: page.total,
            // The shared paginator also returns an item ID on the last nonempty page.
            cursor: page.cursor.filter(|_| page.has_more),
            enrichment,
        })
    }

    /// Never trust a search index hit, a pinned id or a cached summary as
    /// evidence of visibility. Resolve permissions against current membership.
    pub async fn enrich_threads<'a>(
        &self,
        user_id: UserId,
        channels: impl Iterator<Item = &'a Channel> + Send,
        include: ThreadInclude,
    ) -> Result<ThreadEnrichment> {
        let srv = self.globals.services();
        let mut rooms = HashMap::new();
        let mut visible = HashMap::new();
        let mut dm_parents = HashMap::new();
        for channel in channels.filter(|c| c.is_thread()) {
            let perms = if let Some(room_id) = channel.room_id {
                if let std::collections::hash_map::Entry::Vacant(entry) = rooms.entry(room_id) {
                    entry.insert(srv.rooms.load(room_id).ready(true).await?);
                }
                rooms[&room_id]
                    .permissions()
                    .query(Some(user_id), Some(&channel.clone().into()))
            } else {
                let Some(parent_id) = channel.parent_id else {
                    continue;
                };
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    dm_parents.entry(parent_id)
                {
                    entry.insert(srv.perms.for_channel3(Some(user_id), parent_id).await?);
                }
                if !dm_parents[&parent_id].visible
                    || channel.deleted_at.is_some()
                    || (channel.ty == ChannelType::ThreadPrivate && channel.thread_member.is_none())
                {
                    continue;
                }
                visible.insert(channel.id, channel);
                continue;
            };
            if perms.visible
                && (channel.deleted_at.is_none() || perms.has(Permission::ThreadManage))
            {
                visible.insert(channel.id, channel);
            }
        }
        let mut out = ThreadEnrichment::default();
        let mut missing = Vec::new();
        for &id in visible.keys() {
            if let Some(info) = self.summaries.get(&id).await {
                out.thread_info.insert(id, info);
            } else {
                missing.push(id);
            }
        }
        if !missing.is_empty() {
            let summaries = self
                .globals
                .begin_read()
                .await?
                .thread_info(&missing)
                .await?;
            for (id, info) in summaries {
                self.summaries.insert(id, info.clone()).await;
                out.thread_info.insert(id, info);
            }
        }
        // No message bodies or viewer-specific reaction state in the shared cache.
        if include.include_posts == Some(true) {
            let mut posts = Vec::new();
            for (&id, info) in &out.thread_info {
                if let Some(first) = info.first_message_id {
                    posts.push((id, first));
                }
                if let Some(last) = info
                    .last_message_id
                    .filter(|m| Some(*m) != info.first_message_id)
                {
                    posts.push((id, last));
                }
            }
            out.messages = srv.messages.thread_posts(user_id, &posts).await?;
        }
        if include.include_users == Some(true) {
            let mut profiles = HashSet::new();
            for (id, info) in &out.thread_info {
                let channel = visible[id];
                profiles.insert((channel.room_id, channel.creator_id));
                for member in &info.preview_members {
                    profiles.insert((channel.room_id, member.user_id));
                }
            }
            for message in &out.messages {
                profiles.insert((message.room_id, message.author_id));
            }
            let mut ids = HashSet::new();
            for (room_id, id) in profiles {
                ids.insert(id);
                if let Some(member) = room_id
                    .and_then(|rid| rooms.get(&rid))
                    .and_then(|r| r.members.get(&id))
                {
                    out.room_members.push(member.member.clone());
                }
            }
            out.users = srv
                .users
                .get_many(&ids.into_iter().collect::<Vec<_>>())
                .await?;
        }
        Ok(out)
    }
}
