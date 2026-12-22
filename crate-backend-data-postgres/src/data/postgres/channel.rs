use std::str::FromStr;

use async_trait::async_trait;
use common::v1::types::calendar::{Calendar, CalendarPatch, Timezone};
use common::v1::types::document::{
    ChannelDocument, DocumentArchived, DocumentPatch, DocumentPublished, Wiki, WikiPatch,
};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::federation::RemoteReq;
use common::v1::types::misc::Color;
use common::v1::types::repo::BookmarkSource;
use common::v1::types::util::Time;
use common::v1::types::{Channel, ChannelReorder, RoomVerId};
use sqlx::{query, query_file_as, query_scalar};
use time::PrimitiveDateTime;
use tracing::{info, warn};
use uuid::Uuid;

use crate::error::Result;
use crate::types::{
    ChannelId, ChannelPatch, ChannelVerId, DbChannel, DbChannelCreate, DbChannelPrivate,
    DbChannelType, PaginationDirection, PaginationQuery, PaginationResponse, RoomId, UserId,
};
use crate::{Error, gen_paginate};

use crate::data::DataChannel;

use super::{Pagination, Postgres};

// keep in sync with ChannelType::is_thread
const THREAD_TYPES: &[DbChannelType] = &[
    DbChannelType::ThreadPublic,
    DbChannelType::ThreadPrivate,
    DbChannelType::ThreadForum2,
    DbChannelType::DocumentComment,
];

enum Admission {
    Create,
    Reactivate,
}

async fn check_capacity(
    tx: &mut sqlx::PgConnection,
    room_id: Uuid,
    ty: DbChannelType,
    admission: Admission,
) -> Result<Option<ChannelId>> {
    // don't combine the lock and count. two creates can both see 1023 if the
    // second takes its snapshot before it waits for the lock.
    query!(
        "SELECT id FROM room WHERE id = $1 FOR NO KEY UPDATE",
        room_id
    )
    .fetch_one(&mut *tx)
    .await?;

    let is_thread = THREAD_TYPES.contains(&ty);
    let (code, limit) = if is_thread {
        (ErrorCode::TooManyThreads, crate::consts::MAX_THREAD_COUNT)
    } else {
        (ErrorCode::TooManyChannels, crate::consts::MAX_CHANNEL_COUNT)
    };
    let active = query_scalar!(
        r#"SELECT count(*) AS "count!" FROM channel
           WHERE room_id = $1 AND archived_at IS NULL AND deleted_at IS NULL
             AND (type = ANY($2)) = $3"#,
        room_id,
        THREAD_TYPES as &[DbChannelType],
        is_thread,
    )
    .fetch_one(&mut *tx)
    .await?;

    if active < i64::from(limit) {
        return Ok(None);
    }
    if is_thread && matches!(admission, Admission::Create) {
        // don't immediately re-archive a thread someone just reopened.
        // unarchiving bumps last_activity_at; empty threads only have their id.
        // A forum pin is stored on the parent. Serialize with pin edits there;
        // skip a busy parent instead of waiting while holding the room lock.
        let archived = query_scalar!(
            r#"UPDATE channel SET archived_at = now(), version_id = $3
               WHERE id = (
                   SELECT t.id FROM channel t
                   WHERE t.room_id = $1 AND t.archived_at IS NULL AND t.deleted_at IS NULL
                     AND t.type = ANY($2)
                     AND coalesce(t.last_activity_at, extract_timestamp_from_uuid_v7(t.id))
                         <= now() - interval '5 minutes'
                     AND (t.parent_id IS NULL OR EXISTS (
                         SELECT 1 FROM channel p WHERE p.id = t.parent_id
                           AND NOT (t.id = ANY(p.pinned_thread_ids))
                         FOR SHARE SKIP LOCKED
                     ))
                   ORDER BY coalesce(t.last_activity_at, extract_timestamp_from_uuid_v7(t.id)), t.id
                   LIMIT 1 FOR NO KEY UPDATE
               ) RETURNING id AS "id!""#,
            room_id,
            THREAD_TYPES as &[DbChannelType],
            *ChannelVerId::new(),
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = archived {
            return Ok(Some(id.into()));
        }
    }
    let message = format!("{code} (max {limit})");
    Err(ApiError::with_message(code, message).into())
}

#[async_trait]
impl DataChannel for Postgres {
    async fn channel_get_remote(&mut self, remote: &RemoteReq<ChannelId>) -> Result<Channel> {
        let mut conn = self.acquire().await?;
        let channel = query_file_as!(
            DbChannel,
            "sql/channel_get_remote.sql",
            remote.hostname.0,
            *remote.origin_id
        )
        .fetch_one(conn.ext())
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => {
                Error::ApiError(ApiError::from_code(ErrorCode::UnknownChannel))
            }
            e => Error::Sqlx(e),
        })?;
        Ok(channel.into())
    }

    async fn channel_create(&mut self, create: DbChannelCreate) -> Result<ChannelId> {
        let channel_id = ChannelId::new();
        self.channel_create_with_id(channel_id, create).await?;
        Ok(channel_id)
    }

    async fn channel_create_with_id(
        &mut self,
        channel_id: ChannelId,
        create: DbChannelCreate,
    ) -> Result<Option<ChannelId>> {
        let mut tx = self.begin_tx().await?;

        let archived = if let Some(room_id) = create.room_id {
            check_capacity(tx.ext(), room_id, create.ty, Admission::Create).await?
        } else {
            None
        };

        query!(
            "
			INSERT INTO channel (id, version_id, creator_id, room_id, name, description, type, nsfw, locked, bitrate, user_limit, parent_id, owner_id, icon, invitable, auto_archive_duration, default_auto_archive_duration, slowmode_thread, slowmode_message, default_slowmode_message, url, locked_until, locked_roles, last_message_id, last_version_id, auto_name, auto_description)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $21, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, null, $22, null, null, $23, $24)
        ",
            channel_id.into_inner(),
            channel_id.into_inner(),
            create.creator_id.into_inner(),
            create.room_id,
            create.name,
            create.description,
            create.ty as _,
            create.nsfw,
            create.bitrate,
            create.user_limit,
            create.parent_id,
            create.owner_id,
            create.icon,
            create.invitable,
            create.auto_archive_duration,
            create.default_auto_archive_duration,
            create.slowmode_thread.map(|s| s as i32),
            create.slowmode_message.map(|s| s as i32),
            create.default_slowmode_message.map(|s| s as i32),
            create.url,
            create.locked,
            &[],
            create.auto_name,
            create.auto_description,
        )
        .execute(tx.ext())
        .await?;

        if let Some(tags) = &create.tags {
            if !tags.is_empty() {
                let tag_ids: Vec<_> = tags.iter().map(|t| t.into_inner()).collect();
                query!(
                    "INSERT INTO channel_tag (channel_id, tag_id) SELECT $1, * FROM UNNEST($2::uuid[])",
                    channel_id.into_inner(),
                    &tag_ids
                )
                .execute(tx.ext())
                .await?;
            }
        }

        tx.commit().await?;
        info!("inserted channel");
        Ok(archived)
    }

    async fn channel_get(&mut self, channel_id: ChannelId) -> Result<Channel> {
        let mut conn = self.acquire().await?;
        let thread = query_file_as!(DbChannel, "sql/channel_get.sql", channel_id.into_inner())
            .fetch_one(conn.ext())
            .await
            .map_err(|e| match e {
                sqlx::Error::RowNotFound => {
                    Error::ApiError(ApiError::from_code(ErrorCode::UnknownChannel))
                }
                e => Error::Sqlx(e),
            })?;
        Ok(thread.into())
    }

    async fn channel_get_many(&mut self, channel_ids: &[ChannelId]) -> Result<Vec<Channel>> {
        let mut conn = self.acquire().await?;
        let ids: Vec<uuid::Uuid> = channel_ids.iter().map(|id| id.into_inner()).collect();
        let threads = query_file_as!(DbChannel, "sql/channel_get_many.sql", &ids)
            .fetch_all(conn.ext())
            .await?;
        Ok(threads.into_iter().map(Into::into).collect())
    }

    async fn channel_list(&mut self, room_id: RoomId) -> Result<Vec<Channel>> {
        let mut conn = self.acquire().await?;
        let channels = query_file_as!(DbChannel, "sql/channel_list.sql", *room_id)
            .fetch_all(conn.ext())
            .await?;
        Ok(channels.into_iter().map(Into::into).collect())
    }

    async fn channel_list_all(
        &mut self,
        pagination: PaginationQuery<ChannelId>,
    ) -> Result<PaginationResponse<Channel>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_file_as!(
                DbChannel,
                "sql/channel_paginate_all.sql",
                p.after.into_inner(),
                p.before.into_inner(),
                p.dir.to_string(),
                (p.limit + 1) as i32,
            ),
            query_scalar!(r#"SELECT count(*) FROM channel"#),
            |i: &Channel| i.id.to_string()
        )
    }

    async fn channel_list_removed(
        &mut self,
        room_id: RoomId,
        pagination: PaginationQuery<ChannelId>,
        parent_id: Option<ChannelId>,
    ) -> Result<PaginationResponse<Channel>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_file_as!(
                DbChannel,
                "sql/channel_paginate_removed.sql",
                *room_id,
                p.after.into_inner(),
                p.before.into_inner(),
                p.dir.to_string(),
                (p.limit + 1) as i32,
                parent_id.map(|id| *id),
            ),
            query_scalar!(
                r#"SELECT count(*) FROM channel WHERE room_id = $1 AND deleted_at IS NOT NULL AND ($2::uuid IS NULL OR parent_id = $2)"#,
                room_id.into_inner(),
                parent_id.map(|id| *id)
            ),
            |i: &Channel| i.id.to_string()
        )
    }

    async fn channel_get_private(
        &mut self,
        thread_id: ChannelId,
        user_id: UserId,
    ) -> Result<DbChannelPrivate> {
        let mut conn = self.acquire().await?;
        let thread_private = query_file_as!(
            DbChannelPrivate,
            "sql/channel_get_private.sql",
            *thread_id,
            *user_id,
        )
        .fetch_one(conn.ext())
        .await?;
        Ok(thread_private)
    }

    async fn channel_get_private_many(
        &mut self,
        user_id: UserId,
        channel_ids: &[ChannelId],
    ) -> Result<Vec<DbChannelPrivate>> {
        let mut conn = self.acquire().await?;
        let ids: Vec<uuid::Uuid> = channel_ids.iter().map(|id| id.into_inner()).collect();
        let thread_privates = query_file_as!(
            DbChannelPrivate,
            "sql/channel_get_private_many.sql",
            &ids,
            *user_id,
        )
        .fetch_all(conn.ext())
        .await?;
        Ok(thread_privates)
    }

    async fn channel_update(
        &mut self,
        thread_id: ChannelId,
        patch: ChannelPatch,
    ) -> Result<ChannelVerId> {
        let mut tx = self.begin_tx().await?;
        // otherwise e.g. renaming a thread could undo a concurrent archive
        query!(
            "SELECT id FROM channel WHERE id = $1 FOR NO KEY UPDATE",
            *thread_id
        )
        .fetch_one(tx.ext())
        .await?;
        let db_chan = query_file_as!(DbChannel, "sql/channel_get.sql", *thread_id)
            .fetch_one(tx.ext())
            .await?;
        let mut last_activity_at = db_chan.last_activity_at;
        let thread: Channel = db_chan.into();

        if patch.archived == Some(false) && thread.is_archived() && thread.deleted_at.is_none() {
            if let Some(room_id) = thread.room_id {
                check_capacity(tx.ext(), *room_id, thread.ty.into(), Admission::Reactivate).await?;
            }
        }

        if let Some(tags) = &patch.tags {
            query!(
                "DELETE FROM channel_tag WHERE channel_id = $1",
                thread_id.into_inner()
            )
            .execute(tx.ext())
            .await?;

            if !tags.is_empty() {
                let tag_ids: Vec<_> = tags.iter().map(|t| t.into_inner()).collect();
                query!(
                    "INSERT INTO channel_tag (channel_id, tag_id) SELECT $1, * FROM UNNEST($2::uuid[])",
                    thread_id.into_inner(),
                    &tag_ids
                )
                .execute(tx.ext())
                .await?;
            }
        }

        let version_id = ChannelVerId::new();

        let pinned_thread_ids: Vec<_> = patch
            .pinned_thread_ids
            .clone()
            .unwrap_or_else(|| thread.pinned_thread_ids.clone())
            .into_iter()
            .map(|i| i.into_inner())
            .collect();

        // The service may have checked the thread before waiting on this
        // forum's row lock. Recheck new pins against committed archives.
        if patch.pinned_thread_ids.is_some() && !pinned_thread_ids.is_empty() {
            let archived = query_scalar!(
                r#"SELECT EXISTS (
                    SELECT 1 FROM channel t JOIN channel p ON p.id = t.parent_id
                    WHERE p.id = $1 AND t.id = ANY($2) AND NOT (t.id = ANY(p.pinned_thread_ids))
                      AND t.archived_at IS NOT NULL
                ) AS "archived!""#,
                *thread_id,
                &pinned_thread_ids,
            )
            .fetch_one(tx.ext())
            .await?;
            if archived {
                return Err(ApiError::from_code(ErrorCode::ChannelArchived).into());
            }
        }

        let archived_at = match patch.archived {
            Some(true) => Some(time::OffsetDateTime::now_utc()),
            Some(false) => None,
            None => thread.archived_at.map(|t| *t),
        };

        let new_parent_id = match patch.parent_id {
            Some(id) => id.map(|i| i.into_inner()),
            None => thread.parent_id.map(|i| i.into_inner()),
        };

        let new_ty: DbChannelType = patch.ty.map(Into::into).unwrap_or_else(|| thread.ty.into());

        if patch.archived == Some(false)
            || patch
                .auto_archive_duration
                .as_ref()
                .is_some_and(|val| val != &thread.auto_archive_duration)
        {
            let now = time::OffsetDateTime::now_utc();
            let now = PrimitiveDateTime::new(now.date(), now.time());
            last_activity_at = Some(now);
        }

        let locked_val = patch.locked.unwrap_or(thread.locked);
        let locked_bool = locked_val.is_some();
        let locked_until = locked_val.as_ref().and_then(|l| {
            l.until.map(|t| {
                let inner = t.into_inner();
                PrimitiveDateTime::new(inner.date(), inner.time())
            })
        });
        let locked_roles: Vec<uuid::Uuid> = locked_val
            .as_ref()
            .map(|l| l.allow_roles.iter().map(|r| r.into_inner()).collect())
            .unwrap_or_default();

        query!(
            r#"
            UPDATE channel SET
                version_id = $2,
                name = $3,
                description = $4,
                nsfw = $5,
                bitrate = $6,
                user_limit = $7,
                owner_id = $8,
                icon = $9,
                locked = $10,
                archived_at = $11,
                invitable = $12,
                type = $13,
                parent_id = $14,
                auto_archive_duration = $15,
                default_auto_archive_duration = $16,
                slowmode_thread = $17,
                slowmode_message = $18,
                default_slowmode_message = $19,
                last_activity_at = $20,
                url = $21,
                locked_until = $22,
                locked_roles = $23,
                auto_name = $24,
                auto_description = $25,
                pinned_thread_ids = $26
            WHERE id = $1
        "#,
            thread_id.into_inner(),
            version_id.into_inner(),
            patch.name.unwrap_or(thread.name),
            patch.description.unwrap_or(thread.description),
            patch.nsfw.unwrap_or(thread.nsfw),
            patch.bitrate.unwrap_or(thread.bitrate).map(|i| i as i32),
            patch
                .user_limit
                .unwrap_or(thread.user_limit)
                .map(|i| i as i32),
            patch
                .owner_id
                .unwrap_or(thread.owner_id)
                .map(|i| i.into_inner()),
            patch.icon.unwrap_or(thread.icon).map(|id| *id),
            locked_bool,
            archived_at as _,
            patch.invitable.unwrap_or(thread.invitable),
            new_ty as _,
            new_parent_id,
            patch
                .auto_archive_duration
                .unwrap_or(thread.auto_archive_duration)
                .map(|i| i as i64),
            patch
                .default_auto_archive_duration
                .unwrap_or(thread.default_auto_archive_duration)
                .map(|i| i as i64),
            patch
                .slowmode_thread
                .unwrap_or(thread.slowmode_thread)
                .map(|i| i as i32),
            patch
                .slowmode_message
                .unwrap_or(thread.slowmode_message)
                .map(|i| i as i32),
            patch
                .default_slowmode_message
                .unwrap_or(thread.default_slowmode_message)
                .map(|i| i as i32),
            last_activity_at as _,
            patch.url.unwrap_or(thread.url),
            locked_until,
            &locked_roles,
            patch.auto_name.unwrap_or(thread.auto_name),
            patch.auto_description.unwrap_or(thread.auto_description),
            &pinned_thread_ids,
        )
        .execute(tx.ext())
        .await?;

        if let Some(ref document_patch) = patch.document {
            // reborrow tx
            Postgres::channel_document_update_impl(&mut *tx, thread_id, document_patch).await?;
        }

        if let Some(ref wiki_patch) = patch.wiki {
            let wiki_exists = query_scalar!(
                "SELECT EXISTS(SELECT 1 FROM channel_wiki WHERE channel_id = $1)",
                thread_id.into_inner()
            )
            .fetch_one(tx.ext())
            .await?
            .unwrap_or(false);

            if !wiki_exists {
                query!(
                    "INSERT INTO channel_wiki (channel_id) VALUES ($1)",
                    *thread_id
                )
                .execute(tx.ext())
                .await?;
            }

            Postgres::channel_wiki_update_impl(&mut tx, thread_id, wiki_patch).await?;
        }

        if let Some(ref calendar_patch) = patch.calendar {
            let calendar_exists = query_scalar!(
                "SELECT EXISTS(SELECT 1 FROM channel_calendar WHERE channel_id = $1)",
                *thread_id
            )
            .fetch_one(tx.ext())
            .await?
            .unwrap_or(false);

            if !calendar_exists {
                query!(
                    "INSERT INTO channel_calendar (channel_id) VALUES ($1)",
                    thread_id.into_inner()
                )
                .execute(tx.ext())
                .await?;
            }

            Postgres::channel_calendar_update_impl(&mut tx, thread_id, calendar_patch).await?;
        }

        tx.commit().await?;
        Ok(version_id)
    }

    async fn channel_delete(&mut self, thread_id: ChannelId) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        let version_id = ChannelVerId::new();
        let room_version_id = RoomVerId::new();

        query!(
            r#"
            UPDATE room SET
                version_id = $2,
                welcome_channel_id = NULL
            WHERE welcome_channel_id = $1
            "#,
            *thread_id,
            *room_version_id,
        )
        .execute(tx.ext())
        .await?;

        query!(
            r#"
            UPDATE channel SET
                version_id = $2,
                deleted_at = NOW()
            WHERE id = $1
            "#,
            thread_id.into_inner(),
            version_id.into_inner(),
        )
        .execute(tx.ext())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn channel_undelete(&mut self, thread_id: ChannelId) -> Result<()> {
        let mut tx = self.begin_tx().await?;

        let row = query!(
            r#"SELECT room_id, type AS "ty: DbChannelType",
                      deleted_at IS NOT NULL AND archived_at IS NULL AS "reactivating!"
               FROM channel WHERE id = $1 FOR NO KEY UPDATE"#,
            *thread_id,
        )
        .fetch_one(tx.ext())
        .await?;
        if let (Some(room_id), true) = (row.room_id, row.reactivating) {
            check_capacity(tx.ext(), room_id, row.ty, Admission::Reactivate).await?;
        }

        let version_id = ChannelVerId::new();
        query!(
            r#"
            UPDATE channel SET
                version_id = $2,
                deleted_at = NULL
            WHERE id = $1
            "#,
            thread_id.into_inner(),
            version_id.into_inner(),
        )
        .execute(tx.ext())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn channel_reorder(&mut self, data: ChannelReorder) -> Result<()> {
        let mut tx = self.begin_tx().await?;

        for thread in data.channels {
            let old = query!(
                r#"SELECT position, parent_id FROM channel WHERE id = $1"#,
                *thread.id,
            )
            .fetch_one(tx.ext())
            .await?;
            let new_position = thread
                .position
                .map(|i| i.map(|i| i as i32))
                .unwrap_or(old.position);

            let new_parent_id = thread
                .parent_id
                .map(|i| i.map(|i| *i))
                .unwrap_or(old.parent_id);

            if new_position != old.position || new_parent_id != old.parent_id {
                let version_id = ChannelVerId::new();
                query!(
                    r#"UPDATE channel SET version_id = $2, position = $3, parent_id = $4 WHERE id = $1"#,
                    *thread.id,
                    *version_id,
                    thread.position.map(|i| i.map(|i| i as i32)).unwrap_or(old.position),
                    thread.parent_id.map(|i| i.map(|i| *i)).unwrap_or(old.parent_id),
                )
                .execute(tx.ext())
                .await?;
            }
        }

        tx.commit().await?;
        Ok(())
    }

    async fn channel_upgrade_gdm(&mut self, thread_id: ChannelId, room_id: RoomId) -> Result<()> {
        let mut conn = self.acquire().await?;
        let version_id = ChannelVerId::new();
        let ty = DbChannelType::Text;
        query!(
            r#"
            UPDATE channel SET
                version_id = $2,
                room_id = $3,
                type = $4
            WHERE id = $1
            "#,
            *thread_id,
            *version_id,
            *room_id,
            ty as _,
        )
        .execute(conn.ext())
        .await?;
        Ok(())
    }

    async fn channel_get_message_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<Option<Time>> {
        let mut conn = self.acquire().await?;
        let row = query_scalar!(
            "SELECT expires_at FROM channel_slowmode_message WHERE channel_id = $1 AND user_id = $2",
            *channel_id,
            *user_id
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Time::from))
    }

    async fn channel_set_message_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        expires_at: Time,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "INSERT INTO channel_slowmode_message (channel_id, user_id, expires_at)
             VALUES ($1, $2, $3)
             ON CONFLICT (channel_id, user_id)
             DO UPDATE SET expires_at = $3",
            *channel_id,
            *user_id,
            time::PrimitiveDateTime::new(
                expires_at.into_inner().date(),
                expires_at.into_inner().time()
            )
        )
        .execute(conn.ext())
        .await?;
        Ok(())
    }

    async fn channel_get_thread_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
    ) -> Result<Option<Time>> {
        let mut conn = self.acquire().await?;
        let row = query_scalar!(
            "SELECT expires_at FROM channel_slowmode_thread WHERE channel_id = $1 AND user_id = $2",
            *channel_id,
            *user_id
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Time::from))
    }

    async fn channel_set_thread_slowmode_expire_at(
        &mut self,
        channel_id: ChannelId,
        user_id: UserId,
        expires_at: Time,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "INSERT INTO channel_slowmode_thread (channel_id, user_id, expires_at)
             VALUES ($1, $2, $3)
             ON CONFLICT (channel_id, user_id)
             DO UPDATE SET expires_at = $3",
            *channel_id,
            *user_id,
            time::PrimitiveDateTime::new(
                expires_at.into_inner().date(),
                expires_at.into_inner().time()
            )
        )
        .execute(conn.ext())
        .await?;
        Ok(())
    }

    async fn channel_document_insert(
        &mut self,
        channel_id: ChannelId,
        document: &ChannelDocument,
    ) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        Postgres::channel_document_insert_impl(&mut *tx, channel_id, document).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn channel_document_get(
        &mut self,
        channel_id: ChannelId,
    ) -> Result<Option<ChannelDocument>> {
        let mut conn = self.acquire().await?;
        let row = query!(
            r#"
            SELECT cd.repo_id, r.default_bookmark_id, rf.document_id AS "default_document_id!",
                   cd.draft, cd.archived_at, cd.archived_reason, cd.template, cd.slug,
                   cd.published_at, cd.published_revision, cd.published_unlisted
            FROM channel_document cd
            JOIN repo r ON r.id = cd.repo_id
            JOIN repo_file rf ON rf.bookmark_id = r.default_bookmark_id
                AND rf.parent_id IS NULL
                AND rf.document_id IS NOT NULL
            WHERE cd.channel_id = $1
            "#,
            channel_id.into_inner()
        )
        .fetch_optional(conn.ext())
        .await?;

        if let Some(doc) = row {
            let archived = doc.archived_at.map(|archived_at| DocumentArchived {
                archived_at: Time::from(PrimitiveDateTime::new(
                    archived_at.date(),
                    archived_at.time(),
                )),
                reason: doc.archived_reason,
            });

            let published = match (doc.published_at, doc.published_revision) {
                (Some(published_at), Some(revision_json)) => {
                    let revision: BookmarkSource = serde_json::from_value(revision_json)
                        .map_err(|_| Error::Internal("Invalid published revision".to_string()))?;
                    Some(DocumentPublished {
                        time: Time::from(PrimitiveDateTime::new(
                            published_at.date(),
                            published_at.time(),
                        )),
                        revision,
                        unlisted: doc.published_unlisted.unwrap_or(false),
                    })
                }
                _ => None,
            };

            Ok(Some(ChannelDocument {
                repo_id: doc.repo_id.into(),
                default_bookmark_id: doc.default_bookmark_id.into(),
                default_document_id: doc.default_document_id.into(),
                draft: doc.draft,
                archived,
                template: doc.template,
                slug: doc.slug,
                published,
            }))
        } else {
            Ok(None)
        }
    }

    async fn channel_document_update(
        &mut self,
        channel_id: ChannelId,
        document_patch: &DocumentPatch,
    ) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        Postgres::channel_document_update_impl(&mut *tx, channel_id, document_patch).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn channel_wiki_insert(&mut self, channel_id: ChannelId, wiki: &Wiki) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        {
            Postgres::channel_wiki_insert_impl(&mut *tx, channel_id, wiki).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn channel_wiki_get(&mut self, channel_id: ChannelId) -> Result<Option<Wiki>> {
        let mut conn = self.acquire().await?;
        let row = query!(
            r#"
            SELECT allow_indexing, page_index, page_notfound
            FROM channel_wiki
            WHERE channel_id = $1
            "#,
            channel_id.into_inner()
        )
        .fetch_optional(conn.ext())
        .await?;

        if let Some(wiki) = row {
            Ok(Some(Wiki {
                allow_indexing: wiki.allow_indexing,
                page_index: wiki.page_index.map(ChannelId::from),
                page_notfound: wiki.page_notfound.map(ChannelId::from),
            }))
        } else {
            Ok(None)
        }
    }

    async fn channel_wiki_update(
        &mut self,
        channel_id: ChannelId,
        wiki_patch: &WikiPatch,
    ) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        {
            Postgres::channel_wiki_update_impl(&mut *tx, channel_id, wiki_patch).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn channel_calendar_insert(
        &mut self,
        channel_id: ChannelId,
        calendar: &Calendar,
    ) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        {
            Postgres::channel_calendar_insert_impl(&mut *tx, channel_id, calendar).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn channel_calendar_get(&mut self, channel_id: ChannelId) -> Result<Option<Calendar>> {
        let mut conn = self.acquire().await?;
        let row = query!(
            r#"
            SELECT color, default_timezone
            FROM channel_calendar
            WHERE channel_id = $1
            "#,
            *channel_id
        )
        .fetch_optional(conn.ext())
        .await?;

        if let Some(cal) = row {
            Ok(Some(Calendar {
                color: cal.color.as_ref().and_then(|c| Color::from_str(c).ok()),
                default_timezone: Timezone(cal.default_timezone),
            }))
        } else {
            Ok(None)
        }
    }

    async fn channel_calendar_update(
        &mut self,
        channel_id: ChannelId,
        calendar_patch: &CalendarPatch,
    ) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        {
            Postgres::channel_calendar_update_impl(&mut *tx, channel_id, calendar_patch).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn channel_ratelimit_delete_all(&mut self, channel_id: ChannelId) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "DELETE FROM channel_slowmode_message WHERE channel_id = $1",
            *channel_id
        )
        .execute(conn.ext())
        .await?;

        query!(
            "DELETE FROM channel_slowmode_thread WHERE channel_id = $1",
            *channel_id
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }
}

#[cfg(any())]
impl Postgres {
    async fn channel_create2(&mut self, channel: Channel) -> Result<()> {
        let mut tx = self.begin_tx().await?;

        let ty: DbChannelType = channel.ty.into();
        if let Some(room_id) = channel.room_id {
            check_capacity(tx.ext(), *room_id, ty, Admission::Create).await?;
        }

        let locked = todo!("handle locked, locked_until, locked_roles");

        // missing fields: position, deleted_at, archived_at, latest_seq, document, wiki, calendar
        // may need separate query: permission_overwrites, recipients
        // maybe shouldn't be manually inserted: last_version_id, last_message_id, message_count, root_message_count, last_pin_timestamp
        // some more in crate-common/src/v1/types/channel.rs

        query!(
            "
			INSERT INTO channel (id, version_id, creator_id, room_id, name, description, type, nsfw, locked, bitrate, user_limit, parent_id, owner_id, icon, invitable, auto_archive_duration, default_auto_archive_duration, slowmode_thread, slowmode_message, default_slowmode_message, url, locked_until, locked_roles, last_message_id, last_version_id)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $21, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, null, $22, $23, $34)
        ",
            *channel.id,
            *channel.version_id,
            *channel.creator_id,
            channel.room_id.as_deref(),
            channel.name,
            channel.description,
            ty as _,
            channel.nsfw,
            channel.bitrate.map(|s| s as i32),
            channel.user_limit.map(|s| s as i32),
            channel.parent_id.as_deref(),
            channel.owner_id.as_deref(),
            channel.icon.as_deref(),
            channel.invitable,
            channel.auto_archive_duration.map(|s| s as i64),
            channel.default_auto_archive_duration.map(|s| s as i64),
            channel.slowmode_thread.map(|s| s as i32),
            channel.slowmode_message.map(|s| s as i32),
            channel.default_slowmode_message.map(|s| s as i32),
            channel.url,
            locked,
            todo!(),
            todo!(),
            &[],
        )
        .execute(tx.ext())
        .await?;

        if let Some(tags) = &channel.tags {
            if !tags.is_empty() {
                let tag_ids: Vec<_> = tags.iter().map(|t| t.into_inner()).collect();
                query!(
                    "INSERT INTO channel_tag (channel_id, tag_id) SELECT $1, * FROM UNNEST($2::uuid[])",
                    *channel.id,
                    &tag_ids
                )
                .execute(tx.ext())
                .await?;
            }
        }

        tx.commit().await?;
        Ok(())
    }
}

impl Postgres {
    async fn channel_document_insert_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        document: &ChannelDocument,
    ) -> Result<()> {
        let published_revision = document
            .published
            .as_ref()
            .map(|p| serde_json::to_value(&p.revision))
            .transpose()?;

        query!(
            r#"
            INSERT INTO channel_document (
                channel_id, repo_id, draft, archived_at, archived_reason, template, slug,
                published_at, published_revision, published_unlisted
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            *channel_id,
            *document.repo_id,
            document.draft,
            document
                .archived
                .as_ref()
                .map(|a| time::PrimitiveDateTime::new(
                    a.archived_at.into_inner().date(),
                    a.archived_at.into_inner().time()
                )),
            document.archived.as_ref().and_then(|a| a.reason.as_deref()),
            document.template,
            document.slug.as_deref(),
            document
                .published
                .as_ref()
                .map(|p| time::PrimitiveDateTime::new(
                    p.time.into_inner().date(),
                    p.time.into_inner().time()
                )),
            published_revision,
            document.published.as_ref().map(|p| p.unlisted)
        )
        .execute(tx)
        .await?;

        Ok(())
    }

    async fn channel_document_update_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        document_patch: &DocumentPatch,
    ) -> Result<()> {
        let current_doc = query!(
            r#"
            SELECT draft, archived_at, archived_reason, template, slug,
                   published_at, published_revision, published_unlisted
            FROM channel_document
            WHERE channel_id = $1
            "#,
            channel_id.into_inner()
        )
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(current) = current_doc {
            let archived_at = match document_patch.archived {
                Some(Some(_)) => current.archived_at.or_else(|| {
                    let t = Time::now_utc();
                    Some(PrimitiveDateTime::new(
                        t.into_inner().date(),
                        t.into_inner().time(),
                    ))
                }),
                Some(None) => None,
                None => current.archived_at,
            };

            let published_at = match document_patch.published {
                Some(Some(_)) => current.published_at.or_else(|| {
                    let t = Time::now_utc();
                    Some(PrimitiveDateTime::new(
                        t.into_inner().date(),
                        t.into_inner().time(),
                    ))
                }),
                Some(None) => None,
                None => current.published_at,
            };

            let archived_reason: Option<String> = match &document_patch.archived {
                Some(Some(patch)) => patch
                    .reason
                    .clone()
                    .unwrap_or_else(|| current.archived_reason.clone()),
                Some(None) => None,
                None => current.archived_reason.clone(),
            };

            let published_revision: Option<serde_json::Value> = match &document_patch.published {
                Some(Some(patch)) => match &patch.revision {
                    Some(rev) => Some(serde_json::to_value(rev)?),
                    None => current.published_revision.clone(),
                },
                Some(None) => None,
                None => current.published_revision.clone(),
            };

            let published_unlisted: Option<bool> = match &document_patch.published {
                Some(Some(patch)) => patch.unlisted.or(current.published_unlisted),
                Some(None) => None,
                None => current.published_unlisted,
            };

            query!(
                r#"
                UPDATE channel_document
                SET
                    draft = $2,
                    archived_at = $3,
                    archived_reason = $4,
                    template = $5,
                    slug = $6,
                    published_at = $7,
                    published_revision = $8,
                    published_unlisted = $9
                WHERE channel_id = $1
                "#,
                *channel_id,
                document_patch.draft.unwrap_or(current.draft),
                archived_at as Option<PrimitiveDateTime>,
                archived_reason,
                document_patch.template.unwrap_or(current.template),
                document_patch.slug.clone().unwrap_or(current.slug),
                published_at as Option<PrimitiveDateTime>,
                published_revision,
                published_unlisted,
            )
            .execute(&mut *tx)
            .await?;
        } else {
            warn!("channel_document not found");
        }

        Ok(())
    }

    async fn channel_wiki_insert_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        wiki: &Wiki,
    ) -> Result<()> {
        query!(
            r#"
            INSERT INTO channel_wiki (
                channel_id, allow_indexing, page_index, page_notfound
            )
            VALUES ($1, $2, $3, $4)
            "#,
            *channel_id,
            wiki.allow_indexing,
            wiki.page_index.map(|id| *id),
            wiki.page_notfound.map(|id| *id)
        )
        .execute(tx)
        .await?;

        Ok(())
    }

    async fn channel_wiki_update_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        wiki_patch: &WikiPatch,
    ) -> Result<()> {
        let current_wiki = query!(
            r#"
            SELECT allow_indexing, page_index, page_notfound
            FROM channel_wiki
            WHERE channel_id = $1
            "#,
            channel_id.into_inner()
        )
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(current) = current_wiki {
            query!(
                r#"
                UPDATE channel_wiki
                SET
                    allow_indexing = $2,
                    page_index = $3,
                    page_notfound = $4
                WHERE channel_id = $1
                "#,
                channel_id.into_inner(),
                wiki_patch.allow_indexing.unwrap_or(current.allow_indexing),
                wiki_patch
                    .page_index
                    .map(|p| p.map(|p| *p))
                    .unwrap_or(current.page_index),
                wiki_patch
                    .page_notfound
                    .map(|p| p.map(|p| *p))
                    .unwrap_or(current.page_notfound),
            )
            .execute(&mut *tx)
            .await?;
        }

        Ok(())
    }

    async fn channel_calendar_insert_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        calendar: &Calendar,
    ) -> Result<()> {
        query!(
            r#"
            INSERT INTO channel_calendar (
                channel_id, color, default_timezone
            )
            VALUES ($1, $2, $3)
            "#,
            channel_id.into_inner(),
            calendar.color.as_ref().map(|c| c.to_string()),
            calendar.default_timezone.0
        )
        .execute(tx)
        .await?;

        Ok(())
    }

    async fn channel_calendar_update_impl(
        tx: &mut sqlx::PgConnection,
        channel_id: ChannelId,
        calendar_patch: &CalendarPatch,
    ) -> Result<()> {
        let current_cal = query!(
            r#"
            SELECT color, default_timezone
            FROM channel_calendar
            WHERE channel_id = $1
            "#,
            *channel_id,
        )
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(current) = current_cal {
            let new_color: Option<String> = match &calendar_patch.color {
                Some(Some(c)) => Some(c.to_string()),
                Some(None) => None,
                None => current.color,
            };

            let new_default_timezone = calendar_patch
                .default_timezone
                .as_ref()
                .map(|tz| tz.0.clone())
                .unwrap_or(current.default_timezone.clone());

            query!(
                r#"
                UPDATE channel_calendar
                SET
                    color = $2,
                    default_timezone = $3
                WHERE channel_id = $1
                "#,
                *channel_id,
                new_color,
                new_default_timezone
            )
            .execute(&mut *tx)
            .await?;
        }

        Ok(())
    }
}
