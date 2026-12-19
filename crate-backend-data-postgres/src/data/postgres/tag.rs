use std::str::FromStr;

use async_trait::async_trait;
use common::v1::types::{
    ChannelId, RoomId, TagId,
    misc::Color,
    tag::{Tag, TagCreate, TagPatch},
};
use sqlx::{query, query_as, query_scalar};
use uuid::Uuid;

use crate::{data::DataTag, error::Result};

use crate::{
    gen_paginate,
    types::{PaginationDirection, PaginationQuery, PaginationResponse},
};

use super::{Pagination, Postgres};

struct DbTag {
    id: Uuid,
    channel_id: Uuid,
    name: String,
    description: Option<String>,
    color: Option<String>,
    is_archived: bool,
    is_restricted: bool,
    is_spoiler: bool,
    active_thread_count: i64,
    total_thread_count: i64,
}

impl From<DbTag> for Tag {
    fn from(tag: DbTag) -> Self {
        Self {
            id: tag.id.into(),
            channel_id: tag.channel_id.into(),
            name: tag.name,
            description: tag.description,
            color: tag.color.as_ref().and_then(|c| Color::from_str(c).ok()),
            archived: tag.is_archived,
            restricted: tag.is_restricted,
            spoiler: tag.is_spoiler,
            active_thread_count: tag.active_thread_count as u64,
            total_thread_count: tag.total_thread_count as u64,
        }
    }
}

#[async_trait]
impl DataTag for Postgres {
    async fn tag_create(&mut self, forum_channel_id: ChannelId, create: TagCreate) -> Result<Tag> {
        let tag_id = TagId::new();
        let mut tx = self.begin_tx().await?;

        let color = create.color.map(|c| c.to_string());

        let tag = query_as!(
            DbTag,
            r#"
            WITH t AS (
                INSERT INTO tag (id, version_id, channel_id, name, description, color, is_archived, is_restricted, is_spoiler)
                VALUES ($1, $1, $2, $3, $4, $5, false, $6, $7)
                RETURNING id, channel_id, name, description, color, is_archived, is_restricted, is_spoiler
            )
            SELECT t.*, 0 as "active_thread_count!", 0 as "total_thread_count!" FROM t
            "#,
            *tag_id,
            *forum_channel_id,
            create.name,
            create.description,
            color,
            create.restricted,
            create.spoiler,
        )
        .fetch_one(tx.ext())
        .await?;

        tx.commit().await?;

        Ok(tag.into())
    }

    async fn tag_update(&mut self, tag_id: TagId, patch: TagPatch) -> Result<Tag> {
        let old_tag = self.tag_get(tag_id).await?;
        let mut tx = self.begin_tx().await?;

        let color = patch.color.map(|c| c.map(|c| c.to_string()));

        let tag = query_as!(
            DbTag,
            r#"
            WITH t AS (
                UPDATE tag
                SET
                    name = $2,
                    description = $3,
                    color = $4,
                    is_archived = $5,
                    is_restricted = $6,
                    is_spoiler = $7
                WHERE id = $1
                RETURNING id, channel_id, name, description, color, is_archived, is_restricted, is_spoiler
            ),
            active_threads AS (
                SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = $1 AND c.archived_at IS NULL
            ),
            total_threads AS (
                SELECT count(*) FROM channel_tag WHERE tag_id = $1
            )
            SELECT t.*, (SELECT count FROM active_threads) as "active_thread_count!", (SELECT count FROM total_threads) as "total_thread_count!" FROM t
            "#,
            *tag_id,
            patch.name.unwrap_or(old_tag.name),
            patch.description.unwrap_or(old_tag.description),
            color.unwrap_or(old_tag.color.map(|c| c.to_string())),
            patch.archived.unwrap_or(old_tag.archived),
            patch.restricted.unwrap_or(old_tag.restricted),
            patch.spoiler.unwrap_or(old_tag.spoiler),
        )
        .fetch_one(tx.ext())
        .await?;

        tx.commit().await?;

        Ok(tag.into())
    }

    async fn tag_delete(&mut self, tag_id: TagId) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!("DELETE FROM tag WHERE id = $1", *tag_id)
            .execute(conn.ext())
            .await?;
        Ok(())
    }

    async fn tag_get(&mut self, tag_id: TagId) -> Result<Tag> {
        let mut conn = self.acquire().await?;
        let tag = query_as!(
            DbTag,
            r#"
            WITH active_threads AS (
                SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = $1 AND c.archived_at IS NULL
            ),
            total_threads AS (
                SELECT count(*) FROM channel_tag WHERE tag_id = $1
            )
            SELECT
                t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                (SELECT count FROM active_threads) as "active_thread_count!",
                (SELECT count FROM total_threads) as "total_thread_count!"
            FROM tag t
            WHERE t.id = $1
            "#,
            *tag_id
        )
        .fetch_one(conn.ext())
        .await?;

        Ok(tag.into())
    }

    async fn tag_get_many(&mut self, channel_id: ChannelId, tag_ids: &[TagId]) -> Result<Vec<Tag>> {
        let mut conn = self.acquire().await?;
        let ids: Vec<Uuid> = tag_ids.iter().map(|id| **id).collect();
        let tags = query_as!(
            DbTag,
            r#"
            SELECT
                t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
            FROM tag t
            WHERE t.channel_id = $1 AND t.id = ANY($2)
            "#,
            *channel_id,
            &ids
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(tags.into_iter().map(Into::into).collect())
    }

    async fn tag_get_for_room(&mut self, room_id: RoomId, tag_ids: &[TagId]) -> Result<Vec<Tag>> {
        let mut conn = self.acquire().await?;
        let ids: Vec<_> = tag_ids.iter().map(|id| **id).collect();
        let tags = sqlx::query_file_as!(DbTag, "sql/audit_log_tags.sql", *room_id, &ids)
            .fetch_all(conn.ext())
            .await?;
        Ok(tags.into_iter().map(Into::into).collect())
    }

    async fn tag_get_forum_id(&mut self, tag_id: TagId) -> Result<ChannelId> {
        let mut conn = self.acquire().await?;
        let forum_id = sqlx::query_scalar!("SELECT channel_id FROM tag WHERE id = $1", *tag_id)
            .fetch_one(conn.ext())
            .await?;
        Ok(forum_id.into())
    }

    async fn tag_search(
        &mut self,
        forum_channel_id: ChannelId,
        query: String,
        archived: Option<bool>,
        pagination: PaginationQuery<TagId>,
    ) -> Result<PaginationResponse<Tag>> {
        let p: Pagination<_> = pagination.try_into()?;
        let query_str = format!("%{}%", query);

        match archived {
            Some(true) => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1 AND t.name ILIKE $2 AND t.is_archived = true
                        AND t.id > $3 AND t.id < $4
                        ORDER BY (CASE WHEN $5 = 'f' THEN t.id END), t.id DESC LIMIT $6
                        "#,
                        *forum_channel_id,
                        query_str,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1 AND name ILIKE $2 AND is_archived = true",
                        *forum_channel_id,
                        query_str
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
            Some(false) => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1 AND t.name ILIKE $2 AND t.is_archived = false
                        AND t.id > $3 AND t.id < $4
                        ORDER BY (CASE WHEN $5 = 'f' THEN t.id END), t.id DESC LIMIT $6
                        "#,
                        *forum_channel_id,
                        query_str,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1 AND name ILIKE $2 AND is_archived = false",
                        *forum_channel_id,
                        query_str
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
            None => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1 AND t.name ILIKE $2
                        AND t.id > $3 AND t.id < $4
                        ORDER BY (CASE WHEN $5 = 'f' THEN t.id END), t.id DESC LIMIT $6
                        "#,
                        *forum_channel_id,
                        query_str,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1 AND name ILIKE $2",
                        *forum_channel_id,
                        query_str
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
        }
    }

    async fn tag_list(
        &mut self,
        forum_channel_id: ChannelId,
        archived: Option<bool>,
        pagination: PaginationQuery<TagId>,
    ) -> Result<PaginationResponse<Tag>> {
        let p: Pagination<_> = pagination.try_into()?;

        match archived {
            Some(true) => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1 AND t.is_archived = true
                        AND t.id > $2 AND t.id < $3
                        ORDER BY (CASE WHEN $4 = 'f' THEN t.id END), t.id DESC LIMIT $5
                        "#,
                        *forum_channel_id,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1 AND is_archived = true",
                        *forum_channel_id
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
            Some(false) => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1 AND t.is_archived = false
                        AND t.id > $2 AND t.id < $3
                        ORDER BY (CASE WHEN $4 = 'f' THEN t.id END), t.id DESC LIMIT $5
                        "#,
                        *forum_channel_id,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1 AND is_archived = false",
                        *forum_channel_id
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
            None => {
                gen_paginate!(
                    p,
                    self,
                    query_as!(
                        DbTag,
                        r#"
                        SELECT
                            t.id, t.channel_id, t.name, t.description, t.color, t.is_archived, t.is_restricted, t.is_spoiler,
                            (SELECT count(*) FROM channel_tag ct JOIN channel c ON ct.channel_id = c.id WHERE ct.tag_id = t.id AND c.archived_at IS NULL) as "active_thread_count!",
                            (SELECT count(*) FROM channel_tag WHERE tag_id = t.id) as "total_thread_count!"
                        FROM tag t
                        WHERE t.channel_id = $1
                        AND t.id > $2 AND t.id < $3
                        ORDER BY (CASE WHEN $4 = 'f' THEN t.id END), t.id DESC LIMIT $5
                        "#,
                        *forum_channel_id,
                        *p.after,
                        *p.before,
                        p.dir.to_string(),
                        (p.limit + 1) as i32
                    ),
                    query_scalar!(
                        "SELECT count(*) FROM tag WHERE channel_id = $1",
                        *forum_channel_id
                    ),
                    |i: &Tag| i.id.to_string()
                )
            }
        }
    }
}
