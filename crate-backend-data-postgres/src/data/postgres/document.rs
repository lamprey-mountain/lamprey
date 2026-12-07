use async_trait::async_trait;
use common::v1::types::document::{Document, DocumentKind};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::util::Time;
use common::v1::types::{BookmarkId, DocumentId, RepoId};
use sqlx::{query, query_as, query_scalar};
use time::PrimitiveDateTime;
use uuid::Uuid;

use crate::data::DataDocument;
use crate::data::postgres::Postgres;
use crate::error::{Error, Result};
use crate::types::{DbDocumentKind, DbDocumentSnapshot};

#[derive(sqlx::FromRow)]
struct DbDocumentRow {
    id: Uuid,
    kind: DbDocumentKind,
    repo_id: Uuid,
    bookmark_id: Uuid,
    read_only: bool,
    created_at: PrimitiveDateTime,
}

#[derive(sqlx::FromRow)]
struct DbSnapshotRow {
    id: Uuid,
    document_id: Uuid,
    snapshot: Vec<u8>,
    created_at: PrimitiveDateTime,
}

impl From<DbDocumentRow> for Document {
    fn from(row: DbDocumentRow) -> Self {
        Self {
            id: row.id.into(),
            kind: row.kind.into(),
            repo_id: row.repo_id.into(),
            bookmark_id: row.bookmark_id.into(),
            read_only: row.read_only,
            created_at: Time::from(row.created_at),
        }
    }
}

impl From<DbSnapshotRow> for DbDocumentSnapshot {
    fn from(row: DbSnapshotRow) -> Self {
        Self {
            id: row.id,
            document_id: row.document_id.into(),
            snapshot: row.snapshot,
            created_at: Time::from(row.created_at),
        }
    }
}

#[async_trait]
impl DataDocument for Postgres {
    async fn document_create(
        &mut self,
        id: DocumentId,
        kind: DocumentKind,
        repo_id: RepoId,
        bookmark_id: BookmarkId,
        initial_snapshot: Option<Vec<u8>>,
    ) -> Result<Document> {
        let mut tx = self.begin_tx().await?;
        let db_kind: DbDocumentKind = kind.into();

        let row = query_as!(
            DbDocumentRow,
            r#"
            INSERT INTO document (id, kind, repo_id, bookmark_id, read_only)
            VALUES ($1, $2, $3, $4, false)
            RETURNING id, kind AS "kind: DbDocumentKind", repo_id, bookmark_id, read_only, created_at
            "#,
            *id,
            db_kind as DbDocumentKind,
            *repo_id,
            *bookmark_id,
        )
        .fetch_one(tx.ext())
        .await?;

        if let Some(snapshot) = initial_snapshot {
            let snapshot_id = Uuid::now_v7();
            query!(
                r#"
                INSERT INTO document_snapshot (id, document_id, snapshot)
                VALUES ($1, $2, $3)
                "#,
                snapshot_id,
                *id,
                snapshot,
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;
        Ok(row.into())
    }

    async fn document_get(&mut self, document_id: DocumentId) -> Result<Document> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbDocumentRow,
            r#"
            SELECT id, kind AS "kind: DbDocumentKind", repo_id, bookmark_id, read_only, created_at
            FROM document
            WHERE id = $1
            "#,
            *document_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownDocument)))?;

        Ok(row.into())
    }

    async fn document_set_read_only(
        &mut self,
        document_id: DocumentId,
        read_only: bool,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        let res = query!(
            "UPDATE document SET read_only = $2 WHERE id = $1",
            *document_id,
            read_only,
        )
        .execute(conn.ext())
        .await?;

        if res.rows_affected() == 0 {
            return Err(Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownDocument,
            )));
        }

        Ok(())
    }

    async fn document_set_read_only_by_bookmark(
        &mut self,
        bookmark_id: BookmarkId,
        read_only: bool,
    ) -> Result<Vec<DocumentId>> {
        let mut conn = self.acquire().await?;
        let ids = query_scalar!(
            "UPDATE document SET read_only = $2 WHERE bookmark_id = $1 RETURNING id",
            *bookmark_id,
            read_only,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(ids.into_iter().map(Into::into).collect())
    }

    async fn document_snapshot_latest(
        &mut self,
        document_id: DocumentId,
    ) -> Result<Option<DbDocumentSnapshot>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbSnapshotRow,
            r#"
            SELECT id, document_id, snapshot, created_at
            FROM document_snapshot
            WHERE document_id = $1
            ORDER BY id DESC
            LIMIT 1
            "#,
            *document_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Into::into))
    }

    async fn document_snapshot_get(&mut self, snapshot_id: Uuid) -> Result<DbDocumentSnapshot> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbSnapshotRow,
            r#"
            SELECT id, document_id, snapshot, created_at
            FROM document_snapshot
            WHERE id = $1
            "#,
            snapshot_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownChange)))?;

        Ok(row.into())
    }

    async fn document_snapshot_create(
        &mut self,
        document_id: DocumentId,
        snapshot: Vec<u8>,
    ) -> Result<Uuid> {
        let mut conn = self.acquire().await?;
        let snapshot_id = Uuid::now_v7();
        query!(
            r#"
            INSERT INTO document_snapshot (id, document_id, snapshot)
            VALUES ($1, $2, $3)
            "#,
            snapshot_id,
            *document_id,
            snapshot,
        )
        .execute(conn.ext())
        .await?;

        Ok(snapshot_id)
    }

    async fn document_legacy_updates_list(
        &mut self,
        document_id: DocumentId,
    ) -> Result<Vec<Vec<u8>>> {
        let mut conn = self.acquire().await?;
        let rows = query_scalar!(
            r#"
            SELECT data
            FROM document_legacy_update
            WHERE document_id = $1
            ORDER BY seq ASC
            "#,
            *document_id,
        )
        .fetch_all(conn.ext())
        .await?;

        Ok(rows)
    }

    async fn document_legacy_updates_delete(&mut self, document_id: DocumentId) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "DELETE FROM document_legacy_update WHERE document_id = $1",
            *document_id,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }
}
