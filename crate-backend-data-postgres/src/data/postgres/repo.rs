use async_trait::async_trait;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::pagination::{PaginationDirection, PaginationQuery, PaginationResponse};
use common::v1::types::repo::{
    Bookmark, BookmarkListParams, BookmarkPatch, BookmarkState, Change, ChangeSource, Repo,
    RepoOwner,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DocumentId, FileId, RedexId, RepoId, UserId,
};
use sqlx::{query, query_as, query_scalar};
use time::PrimitiveDateTime;
use uuid::Uuid;

use crate::data::DataRepo;
use crate::data::postgres::{Pagination, Postgres};
use crate::error::{Error, Result};
use crate::gen_paginate;
use crate::types::{
    DbBookmarkCreate, DbBookmarkState, DbChangeCreate, DbChangeFile, DbChangeFileContent,
    DbChangeSource, DbFileKind, DbFileUpdate, DbRepoCreate, DbRepoFile, DbRepoFileContent,
    DbRepoKind, DbRepoOwnerKind,
};

#[derive(sqlx::FromRow)]
struct DbRepoRow {
    id: Uuid,
    kind: DbRepoKind,
    owner_kind: DbRepoOwnerKind,
    owner_channel_id: Uuid,
    owner_redex_id: Option<Uuid>,
    default_bookmark_id: Uuid,
    created_at: PrimitiveDateTime,
}

#[derive(sqlx::FromRow)]
struct DbBookmarkRow {
    id: Uuid,
    repo_id: Uuid,
    creator_id: Uuid,
    name: Option<String>,
    auto_name: Option<String>,
    description: Option<String>,
    auto_description: Option<String>,
    head_id: Uuid,
    parent_id: Option<Uuid>,
    private: bool,
    state: DbBookmarkState,
    entrypoint_id: Option<Uuid>,
    thread_id: Option<Uuid>,
    root_document_id: Option<Uuid>,
    created_at: PrimitiveDateTime,
}

#[derive(sqlx::FromRow)]
struct DbRepoFileRow {
    id: Uuid,
    bookmark_id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    kind: DbFileKind,
    document_id: Option<Uuid>,
    media_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct DbChangeRow {
    id: Uuid,
    repo_id: Uuid,
    parents: Vec<Uuid>,
    source: DbChangeSource,
    authors: Vec<Uuid>,
    creator_id: Option<Uuid>,
    summary: Option<String>,
    auto_summary: Option<String>,
    description: Option<String>,
    auto_description: Option<String>,
    stat_added: i64,
    stat_removed: i64,
    entrypoint_id: Option<Uuid>,
    created_at: PrimitiveDateTime,
}

#[derive(sqlx::FromRow)]
struct DbChangeFileRow {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    kind: DbFileKind,
    document_id: Option<Uuid>,
    snapshot_id: Option<Uuid>,
    media_id: Option<Uuid>,
}

impl From<DbRepoRow> for Repo {
    fn from(row: DbRepoRow) -> Self {
        let owner = match row.owner_kind {
            DbRepoOwnerKind::Channel => RepoOwner::Channel {
                channel_id: row.owner_channel_id.into(),
            },
            DbRepoOwnerKind::Redex => RepoOwner::Redex {
                channel_id: row.owner_channel_id.into(),
                redex_id: row
                    .owner_redex_id
                    .expect("redex-owned repo must have owner_redex_id")
                    .into(),
            },
        };

        Self {
            id: row.id.into(),
            kind: row.kind.into(),
            owner,
            default_bookmark_id: row.default_bookmark_id.into(),
            created_at: Time::from(row.created_at),
        }
    }
}

impl From<DbBookmarkRow> for Bookmark {
    fn from(row: DbBookmarkRow) -> Self {
        Self {
            id: row.id.into(),
            repo_id: row.repo_id.into(),
            creator_id: row.creator_id.into(),
            name: row.name,
            auto_name: row.auto_name,
            description: row.description,
            auto_description: row.auto_description,
            head_id: row.head_id.into(),
            parent_id: row.parent_id.map(Into::into),
            private: row.private,
            state: row.state.into(),
            entrypoint_id: row.entrypoint_id.map(Into::into),
            thread_id: row.thread_id.map(Into::into),
            root_document_id: row.root_document_id.map(Into::into),
            created_at: Time::from(row.created_at),
        }
    }
}

impl From<DbRepoFileRow> for DbRepoFile {
    fn from(row: DbRepoFileRow) -> Self {
        let content = match row.kind {
            DbFileKind::Document => DbRepoFileContent::Document {
                document_id: row
                    .document_id
                    .expect("document file must have document_id")
                    .into(),
            },
            DbFileKind::Media => DbRepoFileContent::Media {
                media_id: row.media_id.expect("media file must have media_id").into(),
            },
            DbFileKind::Directory => DbRepoFileContent::Directory,
        };

        Self {
            id: row.id.into(),
            bookmark_id: row.bookmark_id.into(),
            parent_id: row.parent_id.map(Into::into),
            name: row.name,
            content,
        }
    }
}

impl From<DbChangeRow> for Change {
    fn from(row: DbChangeRow) -> Self {
        Self {
            id: row.id.into(),
            repo_id: row.repo_id.into(),
            parents: row.parents.into_iter().map(Into::into).collect(),
            source: row.source.into(),
            authors: row.authors.into_iter().map(Into::into).collect(),
            creator_id: row.creator_id.map(Into::into),
            summary: row.summary,
            auto_summary: row.auto_summary,
            description: row.description,
            auto_description: row.auto_description,
            stat_added: row.stat_added.max(0) as u64,
            stat_removed: row.stat_removed.max(0) as u64,
            entrypoint_id: row.entrypoint_id.map(Into::into),
            created_at: Time::from(row.created_at),
        }
    }
}

impl From<DbChangeFileRow> for DbChangeFile {
    fn from(row: DbChangeFileRow) -> Self {
        let content = match row.kind {
            DbFileKind::Document => DbChangeFileContent::Document {
                document_id: row
                    .document_id
                    .expect("document change file must have document_id")
                    .into(),
                snapshot_id: row
                    .snapshot_id
                    .expect("document change file must have snapshot_id"),
            },
            DbFileKind::Media => DbChangeFileContent::Media {
                media_id: row
                    .media_id
                    .expect("media change file must have media_id")
                    .into(),
            },
            DbFileKind::Directory => DbChangeFileContent::Directory,
        };

        Self {
            id: row.id.into(),
            parent_id: row.parent_id.map(Into::into),
            name: row.name,
            content,
        }
    }
}

impl Postgres {
    async fn bookmark_get_conn(
        conn: &mut sqlx::PgConnection,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<Bookmark> {
        let row = query_as!(
            DbBookmarkRow,
            r#"
            SELECT
                rb.id, rb.repo_id, rb.creator_id, rb.name, rb.auto_name,
                rb.description, rb.auto_description, rb.head_id, rb.parent_id,
                rb.private, rb.state AS "state: DbBookmarkState",
                rb.entrypoint_id, rb.thread_id,
                CASE WHEN r.kind = 'Prose'::repo_kind AND rb.state = 'Active'::bookmark_state THEN
                    (SELECT rf.document_id FROM repo_file rf WHERE rf.bookmark_id = rb.id AND rf.parent_id IS NULL LIMIT 1)
                ELSE NULL END AS root_document_id,
                rb.created_at
            FROM repo_bookmark rb
            JOIN repo r ON r.id = rb.repo_id
            WHERE rb.id = $1 AND rb.repo_id = $2 AND rb.deleted_at IS NULL
            "#,
            *bookmark_id,
            *repo_id,
        )
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownBookmark)))?;

        Ok(row.into())
    }
}

#[async_trait]
impl DataRepo for Postgres {
    async fn repo_create(&mut self, create: DbRepoCreate) -> Result<(Repo, Bookmark, Change)> {
        let mut tx = self.begin_tx().await?;

        let db_kind: DbRepoKind = create.kind.into();
        let (owner_kind, owner_channel_id, owner_redex_id) = match create.owner {
            RepoOwner::Channel { channel_id } => (DbRepoOwnerKind::Channel, *channel_id, None),
            RepoOwner::Redex {
                channel_id,
                redex_id,
            } => (DbRepoOwnerKind::Redex, *channel_id, Some(*redex_id)),
        };

        let repo_row = query_as!(
            DbRepoRow,
            r#"
            INSERT INTO repo (id, kind, owner_kind, owner_channel_id, owner_redex_id, default_bookmark_id)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING
                id, kind AS "kind: DbRepoKind", owner_kind AS "owner_kind: DbRepoOwnerKind",
                owner_channel_id, owner_redex_id, default_bookmark_id, created_at
            "#,
            *create.id,
            db_kind as DbRepoKind,
            owner_kind as DbRepoOwnerKind,
            owner_channel_id,
            owner_redex_id,
            *create.default_bookmark_id,
        )
        .fetch_one(tx.ext())
        .await?;

        let initial_change_id = ChangeId::new();
        let initial_source = DbChangeSource::Initial;
        let change_row = query_as!(
            DbChangeRow,
            r#"
            INSERT INTO repo_change (id, repo_id, source, authors, creator_id)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING
                id, repo_id, '{}'::uuid[] AS "parents!", source AS "source: DbChangeSource",
                authors, creator_id, summary, auto_summary, description, auto_description,
                stat_added, stat_removed, entrypoint_id, created_at
            "#,
            *initial_change_id,
            *create.id,
            initial_source as DbChangeSource,
            &[] as &[Uuid],
            Some(*create.creator_id),
        )
        .fetch_one(tx.ext())
        .await?;

        let active_state = DbBookmarkState::Active;
        let bookmark_row = query_as!(
            DbBookmarkRow,
            r#"
            INSERT INTO repo_bookmark (id, repo_id, creator_id, name, head_id, private, state)
            VALUES ($1, $2, $3, $4, $5, false, $6)
            RETURNING
                id, repo_id, creator_id, name, auto_name, description, auto_description,
                head_id, parent_id, private, state AS "state: DbBookmarkState",
                entrypoint_id, thread_id, NULL::uuid AS root_document_id, created_at
            "#,
            *create.default_bookmark_id,
            *create.id,
            *create.creator_id,
            create.default_bookmark_name,
            *initial_change_id,
            active_state as DbBookmarkState,
        )
        .fetch_one(tx.ext())
        .await?;

        tx.commit().await?;
        Ok((repo_row.into(), bookmark_row.into(), change_row.into()))
    }

    async fn repo_get(&mut self, repo_id: RepoId) -> Result<Repo> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRepoRow,
            r#"
            SELECT
                id, kind AS "kind: DbRepoKind", owner_kind AS "owner_kind: DbRepoOwnerKind",
                owner_channel_id, owner_redex_id, default_bookmark_id, created_at
            FROM repo
            WHERE id = $1
            "#,
            *repo_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRepo)))?;

        Ok(row.into())
    }

    async fn repo_get_by_channel(&mut self, channel_id: ChannelId) -> Result<Option<Repo>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRepoRow,
            r#"
            SELECT
                id, kind AS "kind: DbRepoKind", owner_kind AS "owner_kind: DbRepoOwnerKind",
                owner_channel_id, owner_redex_id, default_bookmark_id, created_at
            FROM repo
            WHERE owner_kind = 'Channel'::repo_owner_kind AND owner_channel_id = $1
            LIMIT 1
            "#,
            *channel_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Into::into))
    }

    async fn repo_get_by_redex(&mut self, redex_id: RedexId) -> Result<Option<Repo>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRepoRow,
            r#"
            SELECT
                id, kind AS "kind: DbRepoKind", owner_kind AS "owner_kind: DbRepoOwnerKind",
                owner_channel_id, owner_redex_id, default_bookmark_id, created_at
            FROM repo
            WHERE owner_kind = 'Redex'::repo_owner_kind AND owner_redex_id = $1
            LIMIT 1
            "#,
            *redex_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Into::into))
    }

    async fn repo_update_default_bookmark(
        &mut self,
        repo_id: RepoId,
        default_bookmark_id: BookmarkId,
    ) -> Result<Repo> {
        let mut tx = self.begin_tx().await?;

        let target = query!(
            r#"
            SELECT state AS "state: DbBookmarkState", private
            FROM repo_bookmark
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            "#,
            *default_bookmark_id,
            *repo_id,
        )
        .fetch_optional(tx.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownBookmark)))?;

        if target.state != DbBookmarkState::Active {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        if target.private {
            return Err(Error::BadRequest(
                "default bookmark cannot be private".to_string(),
            ));
        }

        let row = query_as!(
            DbRepoRow,
            r#"
            UPDATE repo
            SET default_bookmark_id = $2
            WHERE id = $1
            RETURNING
                id, kind AS "kind: DbRepoKind", owner_kind AS "owner_kind: DbRepoOwnerKind",
                owner_channel_id, owner_redex_id, default_bookmark_id, created_at
            "#,
            *repo_id,
            *default_bookmark_id,
        )
        .fetch_optional(tx.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRepo)))?;

        tx.commit().await?;
        Ok(row.into())
    }

    async fn bookmark_create(&mut self, create: DbBookmarkCreate) -> Result<Bookmark> {
        let mut tx = self.begin_tx().await?;

        if create.state == BookmarkState::Active {
            let count: i64 = query_scalar!(
                r#"
                SELECT count(*)
                FROM repo_bookmark
                WHERE repo_id = $1 AND state = 'Active'::bookmark_state AND deleted_at IS NULL
                "#,
                *create.repo_id,
            )
            .fetch_one(tx.ext())
            .await?
            .unwrap_or(0);

            if count as usize >= crate::consts::MAX_DOCUMENT_BRANCHES {
                return Err(Error::BadRequest(format!(
                    "too many active bookmarks (max {})",
                    crate::consts::MAX_DOCUMENT_BRANCHES
                )));
            }
        }

        let db_state: DbBookmarkState = create.state.into();
        query!(
            r#"
            INSERT INTO repo_bookmark (
                id, repo_id, creator_id, name, auto_name, description, auto_description,
                head_id, parent_id, private, state, entrypoint_id, thread_id
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
            "#,
            *create.id,
            *create.repo_id,
            *create.creator_id,
            create.name,
            create.auto_name,
            create.description,
            create.auto_description,
            *create.head_id,
            create.parent_id.map(|id| *id),
            create.private,
            db_state as DbBookmarkState,
            create.entrypoint_id.map(|id| *id),
            create.thread_id.map(|id| *id),
        )
        .execute(tx.ext())
        .await?;

        let bookmark = Postgres::bookmark_get_conn(tx.ext(), create.repo_id, create.id).await?;
        tx.commit().await?;
        Ok(bookmark)
    }

    async fn bookmark_get(&mut self, repo_id: RepoId, bookmark_id: BookmarkId) -> Result<Bookmark> {
        let mut conn = self.acquire().await?;
        Postgres::bookmark_get_conn(conn.ext(), repo_id, bookmark_id).await
    }

    async fn bookmark_get_by_id(&mut self, bookmark_id: BookmarkId) -> Result<Bookmark> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbBookmarkRow,
            r#"
            SELECT
                rb.id, rb.repo_id, rb.creator_id, rb.name, rb.auto_name,
                rb.description, rb.auto_description, rb.head_id, rb.parent_id,
                rb.private, rb.state AS "state: DbBookmarkState",
                rb.entrypoint_id, rb.thread_id,
                CASE WHEN r.kind = 'Prose'::repo_kind AND rb.state = 'Active'::bookmark_state AND rb.deleted_at IS NULL THEN
                    (SELECT rf.document_id FROM repo_file rf WHERE rf.bookmark_id = rb.id AND rf.parent_id IS NULL LIMIT 1)
                ELSE NULL END AS root_document_id,
                rb.created_at
            FROM repo_bookmark rb
            JOIN repo r ON r.id = rb.repo_id
            WHERE rb.id = $1
            "#,
            *bookmark_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownBookmark)))?;

        Ok(row.into())
    }

    async fn bookmark_list(
        &mut self,
        repo_id: RepoId,
        viewer_id: UserId,
        filter: BookmarkListParams,
        pagination: PaginationQuery<BookmarkId>,
    ) -> Result<PaginationResponse<Bookmark>> {
        let p: Pagination<BookmarkId> = pagination.try_into()?;

        let states: Vec<DbBookmarkState> = if filter.state.is_empty() {
            vec![DbBookmarkState::Active]
        } else {
            filter.state.into_iter().map(Into::into).collect()
        };

        let dir_str = match p.dir {
            PaginationDirection::F => "f",
            PaginationDirection::B => "b",
        };

        let q_list = query_as!(
            DbBookmarkRow,
            r#"
            SELECT
                rb.id, rb.repo_id, rb.creator_id, rb.name, rb.auto_name,
                rb.description, rb.auto_description, rb.head_id, rb.parent_id,
                rb.private, rb.state AS "state: DbBookmarkState",
                rb.entrypoint_id, rb.thread_id,
                CASE WHEN r.kind = 'Prose'::repo_kind AND rb.state = 'Active'::bookmark_state THEN
                    (SELECT rf.document_id FROM repo_file rf WHERE rf.bookmark_id = rb.id AND rf.parent_id IS NULL LIMIT 1)
                ELSE NULL END AS root_document_id,
                rb.created_at
            FROM repo_bookmark rb
            JOIN repo r ON r.id = rb.repo_id
            WHERE rb.repo_id = $1
              AND rb.deleted_at IS NULL
              AND rb.state = ANY($2::bookmark_state[])
              AND (rb.private = false OR rb.creator_id = $3)
              AND rb.id > $4 AND rb.id < $5
            ORDER BY (CASE WHEN $6 = 'f' THEN rb.id END) ASC, rb.id DESC
            LIMIT $7
            "#,
            *repo_id,
            &states as &[DbBookmarkState],
            *viewer_id,
            *p.after,
            *p.before,
            dir_str,
            (p.limit + 1) as i64,
        );

        let q_total = query_scalar!(
            r#"
            SELECT count(*)
            FROM repo_bookmark
            WHERE repo_id = $1
              AND deleted_at IS NULL
              AND state = ANY($2::bookmark_state[])
              AND (private = false OR creator_id = $3)
            "#,
            *repo_id,
            &states as &[DbBookmarkState],
            *viewer_id,
        );

        gen_paginate!(
            p,
            self,
            q_list,
            q_total,
            |row: DbBookmarkRow| Bookmark::from(row),
            |item: &Bookmark| item.id.to_string()
        )
    }

    async fn bookmark_update(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        patch: BookmarkPatch,
    ) -> Result<Bookmark> {
        let mut tx = self.begin_tx().await?;

        let current = query!(
            r#"
            SELECT name, auto_name, description, auto_description, private,
                   state AS "state: DbBookmarkState", entrypoint_id
            FROM repo_bookmark
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            FOR UPDATE
            "#,
            *bookmark_id,
            *repo_id,
        )
        .fetch_optional(tx.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownBookmark)))?;

        if let Some(true) = patch.private {
            if !current.private {
                return Err(Error::BadRequest(
                    "cannot make a public bookmark private".to_string(),
                ));
            }
        }

        if patch.entrypoint_id.is_some() && BookmarkState::from(current.state).is_immutable() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::BookmarkImmutable,
            )));
        }

        let name = patch.name.unwrap_or(current.name);
        let auto_name = patch.auto_name.unwrap_or(current.auto_name);
        let description = patch.description.unwrap_or(current.description);
        let auto_description = patch.auto_description.unwrap_or(current.auto_description);
        let private = patch.private.unwrap_or(current.private);
        let entrypoint_id = match patch.entrypoint_id {
            Some(v) => v.map(|id| *id),
            None => current.entrypoint_id,
        };

        query!(
            r#"
            UPDATE repo_bookmark
            SET name = $3,
                auto_name = $4,
                description = $5,
                auto_description = $6,
                private = $7,
                entrypoint_id = $8
            WHERE id = $1 AND repo_id = $2
            "#,
            *bookmark_id,
            *repo_id,
            name,
            auto_name,
            description,
            auto_description,
            private,
            entrypoint_id,
        )
        .execute(tx.ext())
        .await?;

        let bookmark = Postgres::bookmark_get_conn(tx.ext(), repo_id, bookmark_id).await?;
        tx.commit().await?;
        Ok(bookmark)
    }

    async fn bookmark_set_state(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        state: BookmarkState,
    ) -> Result<Bookmark> {
        let mut tx = self.begin_tx().await?;
        let db_state: DbBookmarkState = state.into();

        let updated = query!(
            r#"
            UPDATE repo_bookmark
            SET state = $3
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            RETURNING id
            "#,
            *bookmark_id,
            *repo_id,
            db_state as DbBookmarkState,
        )
        .fetch_optional(tx.ext())
        .await?;

        if updated.is_none() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        let bookmark = Postgres::bookmark_get_conn(tx.ext(), repo_id, bookmark_id).await?;
        tx.commit().await?;
        Ok(bookmark)
    }

    async fn bookmark_advance_head(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        head_id: ChangeId,
    ) -> Result<Bookmark> {
        let mut tx = self.begin_tx().await?;

        let updated = query!(
            r#"
            UPDATE repo_bookmark
            SET head_id = $3
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            RETURNING id
            "#,
            *bookmark_id,
            *repo_id,
            *head_id,
        )
        .fetch_optional(tx.ext())
        .await?;

        if updated.is_none() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        let bookmark = Postgres::bookmark_get_conn(tx.ext(), repo_id, bookmark_id).await?;
        tx.commit().await?;
        Ok(bookmark)
    }

    async fn bookmark_set_thread_id(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        thread_id: Option<ChannelId>,
    ) -> Result<Bookmark> {
        let mut tx = self.begin_tx().await?;

        let updated = query!(
            r#"
            UPDATE repo_bookmark
            SET thread_id = $3
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            RETURNING id
            "#,
            *bookmark_id,
            *repo_id,
            thread_id.map(|id| *id),
        )
        .fetch_optional(tx.ext())
        .await?;

        if updated.is_none() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        let bookmark = Postgres::bookmark_get_conn(tx.ext(), repo_id, bookmark_id).await?;
        tx.commit().await?;
        Ok(bookmark)
    }

    async fn bookmark_delete(
        &mut self,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
    ) -> Result<Vec<DocumentId>> {
        let mut tx = self.begin_tx().await?;

        let default_bookmark_id = query_scalar!(
            "SELECT default_bookmark_id FROM repo WHERE id = $1 FOR UPDATE",
            *repo_id,
        )
        .fetch_optional(tx.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRepo)))?;

        if default_bookmark_id == *bookmark_id {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::CannotDeleteDefaultBookmark,
            )));
        }

        let deleted = query!(
            r#"
            UPDATE repo_bookmark
            SET deleted_at = now()
            WHERE id = $1 AND repo_id = $2 AND deleted_at IS NULL
            RETURNING id
            "#,
            *bookmark_id,
            *repo_id,
        )
        .fetch_optional(tx.ext())
        .await?;

        if deleted.is_none() {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownBookmark,
            )));
        }

        query!(
            "UPDATE repo_bookmark SET parent_id = NULL WHERE parent_id = $1",
            *bookmark_id,
        )
        .execute(tx.ext())
        .await?;

        let doc_ids = query_scalar!(
            "UPDATE document SET read_only = true WHERE bookmark_id = $1 RETURNING id",
            *bookmark_id,
        )
        .fetch_all(tx.ext())
        .await?;

        tx.commit().await?;
        Ok(doc_ids.into_iter().map(Into::into).collect())
    }

    async fn bookmark_pinned_change_ids(
        &mut self,
        repo_id: RepoId,
        viewer_id: UserId,
    ) -> Result<Vec<ChangeId>> {
        let mut conn = self.acquire().await?;
        let ids = query_scalar!(
            r#"
            SELECT DISTINCT head_id
            FROM repo_bookmark
            WHERE repo_id = $1
              AND deleted_at IS NULL
              AND state = 'Pinned'::bookmark_state
              AND (private = false OR creator_id = $2)
            "#,
            *repo_id,
            *viewer_id,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(ids.into_iter().map(Into::into).collect())
    }

    async fn file_list(&mut self, bookmark_id: BookmarkId) -> Result<Vec<DbRepoFile>> {
        let mut conn = self.acquire().await?;
        let rows = query_as!(
            DbRepoFileRow,
            r#"
            SELECT id, bookmark_id, parent_id, name, kind AS "kind: DbFileKind", document_id, media_id
            FROM repo_file
            WHERE bookmark_id = $1
            ORDER BY parent_id NULLS FIRST, name ASC, id ASC
            "#,
            *bookmark_id,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn file_get(&mut self, bookmark_id: BookmarkId, file_id: FileId) -> Result<DbRepoFile> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRepoFileRow,
            r#"
            SELECT id, bookmark_id, parent_id, name, kind AS "kind: DbFileKind", document_id, media_id
            FROM repo_file
            WHERE bookmark_id = $1 AND id = $2
            "#,
            *bookmark_id,
            *file_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)))?;

        Ok(row.into())
    }

    async fn file_create(&mut self, file: DbRepoFile) -> Result<DbRepoFile> {
        let mut conn = self.acquire().await?;
        let (kind, document_id, media_id) = split_repo_file_content(&file.content);

        let row = query_as!(
            DbRepoFileRow,
            r#"
            INSERT INTO repo_file (id, bookmark_id, parent_id, name, kind, document_id, media_id)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id, bookmark_id, parent_id, name, kind AS "kind: DbFileKind", document_id, media_id
            "#,
            *file.id,
            *file.bookmark_id,
            file.parent_id.map(|id| *id),
            file.name,
            kind as DbFileKind,
            document_id,
            media_id,
        )
        .fetch_one(conn.ext())
        .await
        .map_err(map_file_db_err)?;

        Ok(row.into())
    }

    async fn file_update(
        &mut self,
        bookmark_id: BookmarkId,
        file_id: FileId,
        update: DbFileUpdate,
    ) -> Result<DbRepoFile> {
        let mut tx = self.begin_tx().await?;

        let current = query_as!(
            DbRepoFileRow,
            r#"
            SELECT id, bookmark_id, parent_id, name, kind AS "kind: DbFileKind", document_id, media_id
            FROM repo_file
            WHERE bookmark_id = $1 AND id = $2
            FOR UPDATE
            "#,
            *bookmark_id,
            *file_id,
        )
        .fetch_optional(tx.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)))?;

        let new_parent_id = match update.parent_id {
            Some(Some(target_parent_id)) => {
                if target_parent_id == file_id {
                    return Err(Error::ApiError(ApiError::from_code(ErrorCode::FileCycle)));
                }

                let parent_exists = query_scalar!(
                    "SELECT EXISTS(SELECT 1 FROM repo_file WHERE bookmark_id = $1 AND id = $2)",
                    *bookmark_id,
                    *target_parent_id,
                )
                .fetch_one(tx.ext())
                .await?
                .unwrap_or(false);

                if !parent_exists {
                    return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
                }

                let creates_cycle = query_scalar!(
                    r#"
                    WITH RECURSIVE ancestors AS (
                        SELECT id, parent_id
                        FROM repo_file
                        WHERE bookmark_id = $1 AND id = $2
                        UNION ALL
                        SELECT rf.id, rf.parent_id
                        FROM repo_file rf
                        JOIN ancestors a ON rf.bookmark_id = $1 AND rf.id = a.parent_id
                    )
                    SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = $3)
                    "#,
                    *bookmark_id,
                    *target_parent_id,
                    *file_id,
                )
                .fetch_one(tx.ext())
                .await?
                .unwrap_or(false);

                if creates_cycle {
                    return Err(Error::ApiError(ApiError::from_code(ErrorCode::FileCycle)));
                }

                Some(*target_parent_id)
            }
            Some(None) => None,
            None => current.parent_id,
        };

        let new_name = update.name.unwrap_or(current.name);
        let (new_kind, new_doc_id, new_media_id) = match &update.content {
            Some(content) => split_repo_file_content(content),
            None => (current.kind, current.document_id, current.media_id),
        };

        let row = query_as!(
            DbRepoFileRow,
            r#"
            UPDATE repo_file
            SET parent_id = $3,
                name = $4,
                kind = $5,
                document_id = $6,
                media_id = $7
            WHERE bookmark_id = $1 AND id = $2
            RETURNING id, bookmark_id, parent_id, name, kind AS "kind: DbFileKind", document_id, media_id
            "#,
            *bookmark_id,
            *file_id,
            new_parent_id,
            new_name,
            new_kind as DbFileKind,
            new_doc_id,
            new_media_id,
        )
        .fetch_one(tx.ext())
        .await
        .map_err(map_file_db_err)?;

        if let Some(old_doc_id) = current.document_id {
            if new_doc_id != Some(old_doc_id) {
                query!(
                    "UPDATE document SET read_only = true WHERE id = $1",
                    old_doc_id,
                )
                .execute(tx.ext())
                .await?;
            }
        }

        tx.commit().await?;
        Ok(row.into())
    }

    async fn file_delete(
        &mut self,
        bookmark_id: BookmarkId,
        file_id: FileId,
    ) -> Result<Vec<DocumentId>> {
        let mut tx = self.begin_tx().await?;

        let subtree = query!(
            r#"
            WITH RECURSIVE subtree AS (
                SELECT id, document_id
                FROM repo_file
                WHERE bookmark_id = $1 AND id = $2
                UNION ALL
                SELECT rf.id, rf.document_id
                FROM repo_file rf
                JOIN subtree s ON rf.bookmark_id = $1 AND rf.parent_id = s.id
            )
            SELECT id AS "id!", document_id FROM subtree
            "#,
            *bookmark_id,
            *file_id,
        )
        .fetch_all(tx.ext())
        .await?;

        if subtree.is_empty() {
            return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)));
        }

        let deleted_file_ids: Vec<Uuid> = subtree.iter().map(|r| r.id).collect();
        let deleted_doc_ids: Vec<Uuid> = subtree.iter().filter_map(|r| r.document_id).collect();

        query!(
            r#"
            UPDATE repo_bookmark
            SET entrypoint_id = NULL
            WHERE id = $1 AND entrypoint_id = ANY($2)
            "#,
            *bookmark_id,
            &deleted_file_ids,
        )
        .execute(tx.ext())
        .await?;

        query!(
            "DELETE FROM repo_file WHERE bookmark_id = $1 AND id = $2",
            *bookmark_id,
            *file_id,
        )
        .execute(tx.ext())
        .await?;

        if !deleted_doc_ids.is_empty() {
            query!(
                "UPDATE document SET read_only = true WHERE id = ANY($1)",
                &deleted_doc_ids,
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;
        Ok(deleted_doc_ids.into_iter().map(Into::into).collect())
    }

    async fn change_create(&mut self, create: DbChangeCreate) -> Result<Change> {
        let mut tx = self.begin_tx().await?;
        let db_source: DbChangeSource = create.source.into();
        let authors: Vec<Uuid> = create.authors.iter().map(|id| **id).collect();
        let parent_uuids: Vec<Uuid> = create.parents.iter().map(|id| **id).collect();

        let row = query_as!(
            DbChangeRow,
            r#"
            INSERT INTO repo_change (
                id, repo_id, source, authors, creator_id, summary, auto_summary,
                description, auto_description, stat_added, stat_removed, entrypoint_id
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING
                id, repo_id, '{}'::uuid[] AS "parents!", source AS "source: DbChangeSource",
                authors, creator_id, summary, auto_summary, description, auto_description,
                stat_added, stat_removed, entrypoint_id, created_at
            "#,
            *create.id,
            *create.repo_id,
            db_source as DbChangeSource,
            &authors,
            create.creator_id.map(|id| *id),
            create.summary,
            create.auto_summary,
            create.description,
            create.auto_description,
            create.stat_added as i64,
            create.stat_removed as i64,
            create.entrypoint_id.map(|id| *id),
        )
        .fetch_one(tx.ext())
        .await?;

        for (ord, parent_id) in parent_uuids.iter().enumerate() {
            query!(
                r#"
                INSERT INTO repo_change_parent (change_id, parent_change_id, ord)
                VALUES ($1, $2, $3)
                "#,
                *create.id,
                parent_id,
                ord as i16,
            )
            .execute(tx.ext())
            .await?;
        }

        for file in &create.files {
            let (kind, document_id, snapshot_id, media_id) =
                split_change_file_content(&file.content);
            query!(
                r#"
                INSERT INTO repo_change_file (
                    change_id, id, parent_id, name, kind, document_id, snapshot_id, media_id
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                "#,
                *create.id,
                *file.id,
                file.parent_id.map(|id| *id),
                file.name,
                kind as DbFileKind,
                document_id,
                snapshot_id,
                media_id,
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;

        let mut change: Change = row.into();
        change.parents = create.parents;
        Ok(change)
    }

    async fn change_get(&mut self, repo_id: RepoId, change_id: ChangeId) -> Result<Change> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbChangeRow,
            r#"
            SELECT
                c.id, c.repo_id,
                COALESCE(
                    (SELECT array_agg(rcp.parent_change_id ORDER BY rcp.ord)
                     FROM repo_change_parent rcp
                     WHERE rcp.change_id = c.id),
                    '{}'::uuid[]
                ) AS "parents!",
                c.source AS "source: DbChangeSource",
                c.authors, c.creator_id, c.summary, c.auto_summary,
                c.description, c.auto_description, c.stat_added, c.stat_removed,
                c.entrypoint_id, c.created_at
            FROM repo_change c
            WHERE c.id = $1 AND c.repo_id = $2
            "#,
            *change_id,
            *repo_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownChange)))?;

        Ok(row.into())
    }

    async fn change_is_visible_to_user(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
        user_id: UserId,
    ) -> Result<bool> {
        let mut conn = self.acquire().await?;
        let visible = sqlx::query_scalar::<_, bool>(
            r#"
            WITH RECURSIVE descendants AS (
                SELECT id FROM repo_change WHERE id = $2 AND repo_id = $1
                UNION
                SELECT rcp.change_id
                FROM repo_change_parent rcp
                JOIN descendants d ON rcp.parent_change_id = d.id
            )
            SELECT EXISTS (
                SELECT 1
                FROM repo_bookmark rb
                JOIN descendants d ON d.id = rb.head_id
                WHERE rb.repo_id = $1
                  AND rb.deleted_at IS NULL
                  AND (rb.private = false OR rb.creator_id = $3)
            ) OR EXISTS (
                SELECT 1
                FROM redex_deploy rd
                WHERE rd.repo_id = $1
                  AND rd.change_id = $2
                  AND rd.deleted_at IS NULL
            )
            "#,
        )
        .bind(*repo_id)
        .bind(*change_id)
        .bind(*user_id)
        .fetch_one(conn.ext())
        .await?;

        Ok(visible)
    }

    async fn change_files(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
    ) -> Result<Vec<DbChangeFile>> {
        let mut conn = self.acquire().await?;
        let rows = query_as!(
            DbChangeFileRow,
            r#"
            SELECT cf.id, cf.parent_id, cf.name, cf.kind AS "kind: DbFileKind",
                   cf.document_id, cf.snapshot_id, cf.media_id
            FROM repo_change_file cf
            JOIN repo_change c ON c.id = cf.change_id
            WHERE cf.change_id = $1 AND c.repo_id = $2
            ORDER BY cf.parent_id NULLS FIRST, cf.name ASC, cf.id ASC
            "#,
            *change_id,
            *repo_id,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn change_file_get(
        &mut self,
        repo_id: RepoId,
        change_id: ChangeId,
        file_id: FileId,
    ) -> Result<DbChangeFile> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbChangeFileRow,
            r#"
            SELECT cf.id, cf.parent_id, cf.name, cf.kind AS "kind: DbFileKind",
                   cf.document_id, cf.snapshot_id, cf.media_id
            FROM repo_change_file cf
            JOIN repo_change c ON c.id = cf.change_id
            WHERE cf.change_id = $1 AND c.repo_id = $2 AND cf.id = $3
            "#,
            *change_id,
            *repo_id,
            *file_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile)))?;

        Ok(row.into())
    }

    async fn change_list(
        &mut self,
        repo_id: RepoId,
        head_id: ChangeId,
        file_id: Option<FileId>,
        sources: &[ChangeSource],
        pagination: PaginationQuery<ChangeId>,
    ) -> Result<PaginationResponse<Change>> {
        let p: Pagination<ChangeId> = pagination.try_into()?;
        let db_sources: Vec<DbChangeSource> = sources.iter().copied().map(Into::into).collect();
        let file_uuid = file_id.map(|id| *id);
        let dir_str = match p.dir {
            PaginationDirection::F => "f",
            PaginationDirection::B => "b",
        };

        let q_list = query_as!(
            DbChangeRow,
            r#"
            WITH RECURSIVE reachable AS (
                SELECT id FROM repo_change WHERE id = $2 AND repo_id = $1
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN reachable r ON r.id = rcp.change_id
            )
            SELECT
                c.id, c.repo_id,
                COALESCE(
                    (SELECT array_agg(rcp.parent_change_id ORDER BY rcp.ord)
                     FROM repo_change_parent rcp
                     WHERE rcp.change_id = c.id),
                    '{}'::uuid[]
                ) AS "parents!",
                c.source AS "source: DbChangeSource",
                c.authors, c.creator_id, c.summary, c.auto_summary,
                c.description, c.auto_description, c.stat_added, c.stat_removed,
                c.entrypoint_id, c.created_at
            FROM reachable r
            JOIN repo_change c ON c.id = r.id
            WHERE c.repo_id = $1
              AND (cardinality($4::change_source[]) = 0 OR c.source = ANY($4::change_source[]))
              AND (
                  $3::uuid IS NULL
                  OR EXISTS (
                      SELECT 1
                      FROM repo_change_parent rcp
                      LEFT JOIN repo_change_file cur ON cur.change_id = c.id AND cur.id = $3
                      LEFT JOIN repo_change_file par ON par.change_id = rcp.parent_change_id AND par.id = $3
                      WHERE rcp.change_id = c.id
                        AND (
                            (cur.id IS NULL) <> (par.id IS NULL)
                            OR cur.parent_id IS DISTINCT FROM par.parent_id
                            OR cur.name IS DISTINCT FROM par.name
                            OR cur.kind IS DISTINCT FROM par.kind
                            OR cur.snapshot_id IS DISTINCT FROM par.snapshot_id
                            OR cur.media_id IS DISTINCT FROM par.media_id
                        )
                  )
                  OR (
                      NOT EXISTS (SELECT 1 FROM repo_change_parent rcp WHERE rcp.change_id = c.id)
                      AND EXISTS (SELECT 1 FROM repo_change_file cur WHERE cur.change_id = c.id AND cur.id = $3)
                  )
              )
              AND c.id > $5 AND c.id < $6
            ORDER BY (CASE WHEN $7 = 'f' THEN c.id END) ASC, c.id DESC
            LIMIT $8
            "#,
            *repo_id,
            *head_id,
            file_uuid,
            &db_sources as &[DbChangeSource],
            *p.after,
            *p.before,
            dir_str,
            (p.limit + 1) as i64,
        );

        let q_total = query_scalar!(
            r#"
            WITH RECURSIVE reachable AS (
                SELECT id FROM repo_change WHERE id = $2 AND repo_id = $1
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN reachable r ON r.id = rcp.change_id
            )
            SELECT count(*)
            FROM reachable r
            JOIN repo_change c ON c.id = r.id
            WHERE c.repo_id = $1
              AND (cardinality($4::change_source[]) = 0 OR c.source = ANY($4::change_source[]))
              AND (
                  $3::uuid IS NULL
                  OR EXISTS (
                      SELECT 1
                      FROM repo_change_parent rcp
                      LEFT JOIN repo_change_file cur ON cur.change_id = c.id AND cur.id = $3
                      LEFT JOIN repo_change_file par ON par.change_id = rcp.parent_change_id AND par.id = $3
                      WHERE rcp.change_id = c.id
                        AND (
                            (cur.id IS NULL) <> (par.id IS NULL)
                            OR cur.parent_id IS DISTINCT FROM par.parent_id
                            OR cur.name IS DISTINCT FROM par.name
                            OR cur.kind IS DISTINCT FROM par.kind
                            OR cur.snapshot_id IS DISTINCT FROM par.snapshot_id
                            OR cur.media_id IS DISTINCT FROM par.media_id
                        )
                  )
                  OR (
                      NOT EXISTS (SELECT 1 FROM repo_change_parent rcp WHERE rcp.change_id = c.id)
                      AND EXISTS (SELECT 1 FROM repo_change_file cur WHERE cur.change_id = c.id AND cur.id = $3)
                  )
              )
            "#,
            *repo_id,
            *head_id,
            file_uuid,
            &db_sources as &[DbChangeSource],
        );

        gen_paginate!(
            p,
            self,
            q_list,
            q_total,
            |row: DbChangeRow| Change::from(row),
            |item: &Change| item.id.to_string()
        )
    }

    async fn change_ancestors(
        &mut self,
        repo_id: RepoId,
        head_id: ChangeId,
        file_id: Option<FileId>,
        sources: &[ChangeSource],
        before_change_id: Option<ChangeId>,
        limit: u32,
    ) -> Result<Vec<Change>> {
        let mut conn = self.acquire().await?;
        let db_sources: Vec<DbChangeSource> = sources.iter().copied().map(Into::into).collect();
        let file_uuid = file_id.map(|id| *id);
        let before_uuid = before_change_id.map(|id| *id);

        let rows = query_as!(
            DbChangeRow,
            r#"
            WITH RECURSIVE reachable AS (
                SELECT id FROM repo_change WHERE id = $2 AND repo_id = $1
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN reachable r ON r.id = rcp.change_id
            )
            SELECT
                c.id, c.repo_id,
                COALESCE(
                    (SELECT array_agg(rcp.parent_change_id ORDER BY rcp.ord)
                     FROM repo_change_parent rcp
                     WHERE rcp.change_id = c.id),
                    '{}'::uuid[]
                ) AS "parents!",
                c.source AS "source: DbChangeSource",
                c.authors, c.creator_id, c.summary, c.auto_summary,
                c.description, c.auto_description, c.stat_added, c.stat_removed,
                c.entrypoint_id, c.created_at
            FROM reachable r
            JOIN repo_change c ON c.id = r.id
            WHERE c.repo_id = $1
              AND ($5::uuid IS NULL OR c.id < $5)
              AND (cardinality($4::change_source[]) = 0 OR c.source = ANY($4::change_source[]))
              AND (
                  $3::uuid IS NULL
                  OR EXISTS (
                      SELECT 1
                      FROM repo_change_parent rcp
                      LEFT JOIN repo_change_file cur ON cur.change_id = c.id AND cur.id = $3
                      LEFT JOIN repo_change_file par ON par.change_id = rcp.parent_change_id AND par.id = $3
                      WHERE rcp.change_id = c.id
                        AND (
                            (cur.id IS NULL) <> (par.id IS NULL)
                            OR cur.parent_id IS DISTINCT FROM par.parent_id
                            OR cur.name IS DISTINCT FROM par.name
                            OR cur.kind IS DISTINCT FROM par.kind
                            OR cur.snapshot_id IS DISTINCT FROM par.snapshot_id
                            OR cur.media_id IS DISTINCT FROM par.media_id
                        )
                  )
                  OR (
                      NOT EXISTS (SELECT 1 FROM repo_change_parent rcp WHERE rcp.change_id = c.id)
                      AND EXISTS (SELECT 1 FROM repo_change_file cur WHERE cur.change_id = c.id AND cur.id = $3)
                  )
              )
            ORDER BY c.id DESC
            LIMIT $6
            "#,
            *repo_id,
            *head_id,
            file_uuid,
            &db_sources as &[DbChangeSource],
            before_uuid,
            limit as i64,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn change_lca(
        &mut self,
        repo_id: RepoId,
        a: ChangeId,
        b: ChangeId,
    ) -> Result<Option<ChangeId>> {
        let mut conn = self.acquire().await?;
        let id = query_scalar!(
            r#"
            WITH RECURSIVE anc_a(id) AS (
                SELECT $2::uuid
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN anc_a ON anc_a.id = rcp.change_id
            ),
            anc_b(id) AS (
                SELECT $3::uuid
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN anc_b ON anc_b.id = rcp.change_id
            ),
            common AS (
                SELECT anc_a.id
                FROM anc_a
                JOIN anc_b ON anc_a.id = anc_b.id
                JOIN repo_change rc ON rc.id = anc_a.id AND rc.repo_id = $1
            )
            SELECT c.id AS "id!"
            FROM common c
            WHERE NOT EXISTS (
                SELECT 1
                FROM repo_change_parent rcp
                JOIN common other ON other.id = rcp.change_id
                WHERE rcp.parent_change_id = c.id
            )
            ORDER BY c.id DESC
            LIMIT 1
            "#,
            *repo_id,
            *a,
            *b,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(id.map(Into::into))
    }

    async fn wiki_changes(
        &mut self,
        wiki_id: ChannelId,
        sources: &[ChangeSource],
        before_change_id: Option<ChangeId>,
        limit: u32,
    ) -> Result<Vec<Change>> {
        let mut conn = self.acquire().await?;
        let db_sources: Vec<DbChangeSource> = sources.iter().copied().map(Into::into).collect();
        let before_uuid = before_change_id.map(|id| *id);

        let rows = query_as!(
            DbChangeRow,
            r#"
            WITH RECURSIVE wiki_heads AS (
                SELECT rb.head_id AS id
                FROM channel ch
                JOIN channel_document cd ON cd.channel_id = ch.id AND cd.draft = false
                JOIN repo r ON r.id = cd.repo_id
                JOIN repo_bookmark rb ON rb.id = r.default_bookmark_id AND rb.deleted_at IS NULL
                WHERE ch.parent_id = $1
                  AND ch.type = 'Document'::channel_type
                  AND ch.deleted_at IS NULL
            ),
            reachable AS (
                SELECT id FROM wiki_heads
                UNION
                SELECT rcp.parent_change_id
                FROM repo_change_parent rcp
                JOIN reachable r ON r.id = rcp.change_id
            )
            SELECT
                c.id, c.repo_id,
                COALESCE(
                    (SELECT array_agg(rcp.parent_change_id ORDER BY rcp.ord)
                     FROM repo_change_parent rcp
                     WHERE rcp.change_id = c.id),
                    '{}'::uuid[]
                ) AS "parents!",
                c.source AS "source: DbChangeSource",
                c.authors, c.creator_id, c.summary, c.auto_summary,
                c.description, c.auto_description, c.stat_added, c.stat_removed,
                c.entrypoint_id, c.created_at
            FROM reachable r
            JOIN repo_change c ON c.id = r.id
            WHERE ($3::uuid IS NULL OR c.id < $3)
              AND (cardinality($2::change_source[]) = 0 OR c.source = ANY($2::change_source[]))
            ORDER BY c.id DESC
            LIMIT $4
            "#,
            *wiki_id,
            &db_sources as &[DbChangeSource],
            before_uuid,
            limit as i64,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn wiki_pinned_change_ids(&mut self, wiki_id: ChannelId) -> Result<Vec<ChangeId>> {
        let mut conn = self.acquire().await?;
        let ids = query_scalar!(
            r#"
            SELECT DISTINCT rb.head_id
            FROM channel ch
            JOIN channel_document cd ON cd.channel_id = ch.id AND cd.draft = false
            JOIN repo_bookmark rb ON rb.repo_id = cd.repo_id
            WHERE ch.parent_id = $1
              AND ch.type = 'Document'::channel_type
              AND ch.deleted_at IS NULL
              AND rb.deleted_at IS NULL
              AND rb.state = 'Pinned'::bookmark_state
              AND rb.private = false
            "#,
            *wiki_id,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(ids.into_iter().map(Into::into).collect())
    }
}

fn split_repo_file_content(
    content: &DbRepoFileContent,
) -> (DbFileKind, Option<Uuid>, Option<Uuid>) {
    match content {
        DbRepoFileContent::Document { document_id } => {
            (DbFileKind::Document, Some(**document_id), None)
        }
        DbRepoFileContent::Media { media_id } => (DbFileKind::Media, None, Some(**media_id)),
        DbRepoFileContent::Directory => (DbFileKind::Directory, None, None),
    }
}

fn split_change_file_content(
    content: &DbChangeFileContent,
) -> (DbFileKind, Option<Uuid>, Option<Uuid>, Option<Uuid>) {
    match content {
        DbChangeFileContent::Document {
            document_id,
            snapshot_id,
        } => (
            DbFileKind::Document,
            Some(**document_id),
            Some(*snapshot_id),
            None,
        ),
        DbChangeFileContent::Media { media_id } => {
            (DbFileKind::Media, None, None, Some(**media_id))
        }
        DbChangeFileContent::Directory => (DbFileKind::Directory, None, None, None),
    }
}

fn map_file_db_err(err: sqlx::Error) -> Error {
    if let sqlx::Error::Database(db_err) = &err {
        match db_err.code().as_deref() {
            Some("23505") => {
                return Error::BadRequest(
                    "a file with that name already exists in this folder".to_string(),
                );
            }
            Some("23503") => {
                return Error::ApiError(ApiError::from_code(ErrorCode::UnknownFile));
            }
            _ => {}
        }
    }
    Error::Sqlx(err)
}
