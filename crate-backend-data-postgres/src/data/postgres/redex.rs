use std::str::FromStr;

use async_trait::async_trait;
use common::v1::types::redex::{
    Deploy, Eval, EvalInputSummary, EvalLogEntry, EvalLogLevel, EvalOutcome, EvalResult, Redex,
    RedexFormat, RedexHandler, RedexMetadata, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{
    ChannelId, DeployId, EvalId, PaginationDirection, PaginationQuery, PaginationResponse, RedexId,
    RepoId, UserId,
};
use lamprey_backend_core::data::DataRedex;
use sqlx::{query, query_as, query_scalar};
use time::PrimitiveDateTime;
use tracing::warn;
use uuid::Uuid;

use crate::{
    data::postgres::Pagination,
    error::{Error, Result},
    gen_paginate,
};

use super::Postgres;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbRedexDeploy {
    pub id: Uuid,
    pub redex_id: Uuid,
    pub change_id: Uuid,
    pub format: String,
    pub metadata: serde_json::Value,
    pub status: serde_json::Value,
    pub handlers: serde_json::Value,
    pub creator_id: Uuid,
    pub created_at: PrimitiveDateTime,
    pub deleted_at: Option<PrimitiveDateTime>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbRedexWithLatestDeploy {
    pub id: Uuid,
    pub shortname: String,
    pub channel_id: Uuid,
    pub repo_id: Uuid,
    pub default_bookmark_id: Uuid,
    pub format: String,
    pub creator_id: Uuid,
    pub created_at: PrimitiveDateTime,
    pub deleted_at: Option<PrimitiveDateTime>,
    pub deploy_id: Option<Uuid>,
    pub deploy_change_id: Option<Uuid>,
    pub deploy_format: Option<String>,
    pub deploy_metadata: Option<serde_json::Value>,
    pub deploy_status: Option<serde_json::Value>,
    pub deploy_handlers: Option<serde_json::Value>,
    pub deploy_creator_id: Option<Uuid>,
    pub deploy_created_at: Option<PrimitiveDateTime>,
    pub deploy_deleted_at: Option<PrimitiveDateTime>,
    pub active_handlers: Option<serde_json::Value>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbEval {
    pub id: Uuid,
    pub redex_id: Uuid,
    pub deploy_id: Uuid,
    pub created_at: PrimitiveDateTime,
    pub started_at: Option<PrimitiveDateTime>,
    pub ended_at: Option<PrimitiveDateTime>,
    pub outcome: Option<i16>,
    pub input: serde_json::Value,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbEvalLog {
    pub line_id: i64,
    pub created_at: PrimitiveDateTime,
    pub level: i16,
    pub source: serde_json::Value,
    pub content: String,
    pub attributes: serde_json::Value,
}

impl From<DbEval> for Eval {
    fn from(row: DbEval) -> Self {
        let result = match (row.ended_at, row.outcome) {
            (Some(ended_at), Some(outcome)) => Some(EvalResult {
                ended_at: ended_at.into(),
                outcome: eval_outcome_from_i16(outcome),
            }),
            (None, None) => None,
            (ended_at, outcome) => {
                warn!(
                    "inconsistent redex_eval result columns for {}: ended_at={ended_at:?}, outcome={outcome:?}",
                    row.id
                );
                ended_at.map(|ended_at| EvalResult {
                    ended_at: ended_at.into(),
                    outcome: outcome.map_or(EvalOutcome::Crashed, eval_outcome_from_i16),
                })
            }
        };
        let input = serde_json::from_value(row.input).unwrap_or(EvalInputSummary::Extraction);
        Eval {
            id: row.id.into(),
            redex_id: row.redex_id.into(),
            deploy_id: row.deploy_id.into(),
            created_at: row.created_at.into(),
            started_at: row.started_at.map(Into::into),
            result,
            input,
        }
    }
}

impl From<DbRedexDeploy> for Deploy {
    fn from(row: DbRedexDeploy) -> Self {
        let format = parse_format(&row.format);
        let metadata = serde_json::from_value(row.metadata)
            .unwrap_or_else(|_| RedexMetadata::new("unnamed".to_owned()));
        let status = serde_json::from_value(row.status).unwrap_or(RedexStatus::Processing);
        let handlers = serde_json::from_value(row.handlers).unwrap_or_default();

        Deploy {
            id: row.id.into(),
            redex_id: row.redex_id.into(),
            change_id: row.change_id.into(),
            format,
            metadata,
            status,
            handlers,
            creator_id: row.creator_id.into(),
            created_at: row.created_at.into(),
            deleted_at: row.deleted_at.map(Into::into),
        }
    }
}

impl From<DbRedexWithLatestDeploy> for Redex {
    fn from(row: DbRedexWithLatestDeploy) -> Self {
        let format = parse_format(&row.format);
        let latest_deploy = match (
            row.deploy_id,
            row.deploy_change_id,
            row.deploy_format,
            row.deploy_metadata,
            row.deploy_status,
            row.deploy_handlers,
            row.deploy_creator_id,
            row.deploy_created_at,
        ) {
            (
                Some(id),
                Some(change_id),
                Some(deploy_format),
                Some(metadata),
                Some(status),
                Some(handlers),
                Some(creator_id),
                Some(created_at),
            ) => Some(Deploy::from(DbRedexDeploy {
                id,
                redex_id: row.id,
                change_id,
                format: deploy_format,
                metadata,
                status,
                handlers,
                creator_id,
                created_at,
                deleted_at: row.deploy_deleted_at,
            })),
            _ => None,
        };

        let handlers = row
            .active_handlers
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();

        Redex {
            id: row.id.into(),
            shortname: row.shortname,
            channel_id: row.channel_id.into(),
            repo_id: row.repo_id.into(),
            default_bookmark_id: row.default_bookmark_id.into(),
            format,
            creator_id: row.creator_id.into(),
            created_at: row.created_at.into(),
            deleted_at: row.deleted_at.map(Into::into),
            latest_deploy,
            permissions: vec![],
            handlers,
        }
    }
}

#[async_trait]
impl DataRedex for Postgres {
    async fn redex_create(
        &mut self,
        redex_id: RedexId,
        shortname: &str,
        channel_id: ChannelId,
        repo_id: RepoId,
        format: RedexFormat,
        creator_id: UserId,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;

        query!(
            r#"
            INSERT INTO redex (id, shortname, channel_id, repo_id, format, creator_id, created_at, deleted_at)
            VALUES ($1, $2, $3, $4, $5, $6, (now() AT TIME ZONE 'UTC'), NULL)
            "#,
            *redex_id,
            shortname,
            *channel_id,
            *repo_id,
            format.as_str(),
            *creator_id,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_update_format(&mut self, redex_id: RedexId, format: RedexFormat) -> Result<()> {
        let mut conn = self.acquire().await?;

        query!(
            "UPDATE redex SET format = $2 WHERE id = $1 AND deleted_at IS NULL",
            *redex_id,
            format.as_str(),
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_delete(&mut self, redex_id: RedexId) -> Result<()> {
        let mut tx = self.begin_tx().await?;

        query!(
            "UPDATE redex SET deleted_at = (now() AT TIME ZONE 'UTC') WHERE id = $1 AND deleted_at IS NULL",
            *redex_id,
        )
        .execute(tx.ext())
        .await?;

        query!(
            r#"
            UPDATE repo_bookmark
            SET deleted_at = (now() AT TIME ZONE 'UTC')
            WHERE repo_id = (SELECT repo_id FROM redex WHERE id = $1)
              AND deleted_at IS NULL
            "#,
            *redex_id,
        )
        .execute(tx.ext())
        .await?;

        query!(
            r#"
            UPDATE document
            SET read_only = true
            WHERE repo_id = (SELECT repo_id FROM redex WHERE id = $1)
              AND NOT read_only
            "#,
            *redex_id,
        )
        .execute(tx.ext())
        .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn redex_get(&mut self, redex_id: RedexId) -> Result<Option<Redex>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRedexWithLatestDeploy,
            r#"
            SELECT
                rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                d.id AS "deploy_id?", d.change_id AS "deploy_change_id?", d.format AS "deploy_format?",
                d.metadata AS "deploy_metadata?", d.status AS "deploy_status?", d.handlers AS "deploy_handlers?",
                d.creator_id AS "deploy_creator_id?", d.created_at AS "deploy_created_at?",
                d.deleted_at AS "deploy_deleted_at?",
                vd.handlers AS "active_handlers?"
            FROM redex rx
            JOIN repo r ON r.id = rx.repo_id
            LEFT JOIN LATERAL (
                SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) d ON true
            LEFT JOIN LATERAL (
                SELECT handlers
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL AND status->>'type' = 'Valid'
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) vd ON true
            WHERE rx.id = $1 AND rx.deleted_at IS NULL
            "#,
            *redex_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Redex::from))
    }

    async fn redex_get_by_shortname(&mut self, shortname: &str) -> Result<Option<Redex>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRedexWithLatestDeploy,
            r#"
            SELECT
                rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                d.id AS "deploy_id?", d.change_id AS "deploy_change_id?", d.format AS "deploy_format?",
                d.metadata AS "deploy_metadata?", d.status AS "deploy_status?", d.handlers AS "deploy_handlers?",
                d.creator_id AS "deploy_creator_id?", d.created_at AS "deploy_created_at?",
                d.deleted_at AS "deploy_deleted_at?",
                vd.handlers AS "active_handlers?"
            FROM redex rx
            JOIN repo r ON r.id = rx.repo_id
            LEFT JOIN LATERAL (
                SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) d ON true
            LEFT JOIN LATERAL (
                SELECT handlers
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL AND status->>'type' = 'Valid'
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) vd ON true
            WHERE rx.shortname = $1 AND rx.deleted_at IS NULL
            "#,
            shortname,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Redex::from))
    }

    async fn redex_list_by_channel(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<RedexId>,
    ) -> Result<PaginationResponse<Redex>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_as!(
                DbRedexWithLatestDeploy,
                r#"
                SELECT
                    rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                    r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                    d.id AS "deploy_id?", d.change_id AS "deploy_change_id?", d.format AS "deploy_format?",
                    d.metadata AS "deploy_metadata?", d.status AS "deploy_status?", d.handlers AS "deploy_handlers?",
                    d.creator_id AS "deploy_creator_id?", d.created_at AS "deploy_created_at?",
                    d.deleted_at AS "deploy_deleted_at?",
                    vd.handlers AS "active_handlers?"
                FROM redex rx
                JOIN repo r ON r.id = rx.repo_id
                LEFT JOIN LATERAL (
                    SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                    FROM redex_deploy
                    WHERE redex_id = rx.id AND deleted_at IS NULL
                    ORDER BY created_at DESC, id DESC
                    LIMIT 1
                ) d ON true
                LEFT JOIN LATERAL (
                    SELECT handlers
                    FROM redex_deploy
                    WHERE redex_id = rx.id AND deleted_at IS NULL AND status->>'type' = 'Valid'
                    ORDER BY created_at DESC, id DESC
                    LIMIT 1
                ) vd ON true
                WHERE rx.channel_id = $1 AND rx.deleted_at IS NULL
                  AND rx.id > $2 AND rx.id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN rx.id END), rx.id DESC
                LIMIT $5
                "#,
                *channel_id,
                *p.after,
                *p.before,
                p.dir.to_string(),
                (p.limit + 1) as i64,
            ),
            query_scalar!(
                "SELECT count(*) FROM redex WHERE channel_id = $1 AND deleted_at IS NULL",
                *channel_id,
            ),
            |row: DbRedexWithLatestDeploy| Redex::from(row),
            |s: &Redex| s.id.to_string()
        )
    }

    async fn redex_list_all(
        &mut self,
        pagination: PaginationQuery<RedexId>,
    ) -> Result<PaginationResponse<Redex>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_as!(
                DbRedexWithLatestDeploy,
                r#"
                SELECT
                    rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                    r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                    d.id AS "deploy_id?", d.change_id AS "deploy_change_id?", d.format AS "deploy_format?",
                    d.metadata AS "deploy_metadata?", d.status AS "deploy_status?", d.handlers AS "deploy_handlers?",
                    d.creator_id AS "deploy_creator_id?", d.created_at AS "deploy_created_at?",
                    d.deleted_at AS "deploy_deleted_at?",
                    vd.handlers AS "active_handlers?"
                FROM redex rx
                JOIN repo r ON r.id = rx.repo_id
                LEFT JOIN LATERAL (
                    SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                    FROM redex_deploy
                    WHERE redex_id = rx.id AND deleted_at IS NULL
                    ORDER BY created_at DESC, id DESC
                    LIMIT 1
                ) d ON true
                LEFT JOIN LATERAL (
                    SELECT handlers
                    FROM redex_deploy
                    WHERE redex_id = rx.id AND deleted_at IS NULL AND status->>'type' = 'Valid'
                    ORDER BY created_at DESC, id DESC
                    LIMIT 1
                ) vd ON true
                WHERE rx.deleted_at IS NULL
                  AND rx.id > $1 AND rx.id < $2
                ORDER BY (CASE WHEN $3 = 'f' THEN rx.id END), rx.id DESC
                LIMIT $4
                "#,
                *p.after,
                *p.before,
                p.dir.to_string(),
                (p.limit + 1) as i64,
            ),
            query_scalar!(
                "SELECT count(*) FROM redex WHERE deleted_at IS NULL",
            ),
            |row: DbRedexWithLatestDeploy| Redex::from(row),
            |s: &Redex| s.id.to_string()
        )
    }

    async fn redex_deploy_create(&mut self, deploy: &Deploy) -> Result<()> {
        let mut conn = self.acquire().await?;

        let metadata_json = serde_json::to_value(&deploy.metadata)?;
        let status_json = serde_json::to_value(&deploy.status)?;
        let handlers_json = serde_json::to_value(&deploy.handlers)?;

        query!(
            r#"
            INSERT INTO redex_deploy (
                id, redex_id, repo_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
            )
            VALUES ($1, $2, (SELECT repo_id FROM redex WHERE id = $2), $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            *deploy.id,
            *deploy.redex_id,
            *deploy.change_id,
            deploy.format.as_str(),
            metadata_json,
            status_json,
            handlers_json,
            *deploy.creator_id,
            PrimitiveDateTime::from(deploy.created_at),
            deploy.deleted_at.map(PrimitiveDateTime::from),
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_deploy_update(
        &mut self,
        deploy_id: DeployId,
        status: RedexStatus,
        metadata: RedexMetadata,
        handlers: &[RedexHandler],
    ) -> Result<()> {
        let mut conn = self.acquire().await?;

        let status_json = serde_json::to_value(&status)?;
        let metadata_json = serde_json::to_value(&metadata)?;
        let handlers_json = serde_json::to_value(handlers)?;

        query!(
            "UPDATE redex_deploy SET status = $2, metadata = $3, handlers = $4 WHERE id = $1 AND deleted_at IS NULL",
            *deploy_id,
            status_json,
            metadata_json,
            handlers_json,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_deploy_delete(&mut self, redex_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let mut conn = self.acquire().await?;

        query!(
            "UPDATE redex_deploy SET deleted_at = (now() AT TIME ZONE 'UTC') WHERE id = $1 AND redex_id = $2 AND deleted_at IS NULL",
            *deploy_id,
            *redex_id,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_deploy_get(
        &mut self,
        redex_id: RedexId,
        deploy_id: DeployId,
    ) -> Result<Option<Deploy>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRedexDeploy,
            r#"
            SELECT id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
            FROM redex_deploy
            WHERE redex_id = $1 AND id = $2 AND deleted_at IS NULL
            "#,
            *redex_id,
            *deploy_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Deploy::from))
    }

    async fn redex_deploy_get_latest_valid(&mut self, redex_id: RedexId) -> Result<Option<Deploy>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbRedexDeploy,
            r#"
            SELECT id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
            FROM redex_deploy
            WHERE redex_id = $1 AND deleted_at IS NULL AND status->>'type' = 'Valid'
            ORDER BY created_at DESC, id DESC
            LIMIT 1
            "#,
            *redex_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Deploy::from))
    }

    async fn redex_deploy_list(
        &mut self,
        redex_id: RedexId,
        pagination: PaginationQuery<DeployId>,
    ) -> Result<PaginationResponse<Deploy>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_as!(
                DbRedexDeploy,
                r#"
                SELECT id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = $1 AND deleted_at IS NULL
                  AND id > $2 AND id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN id END), id DESC
                LIMIT $5
                "#,
                *redex_id,
                *p.after,
                *p.before,
                p.dir.to_string(),
                (p.limit + 1) as i64,
            ),
            query_scalar!(
                "SELECT count(*) FROM redex_deploy WHERE redex_id = $1 AND deleted_at IS NULL",
                *redex_id,
            ),
            |row: DbRedexDeploy| Deploy::from(row),
            |d: &Deploy| d.id.to_string()
        )
    }

    async fn redex_log_insert(&mut self, eval_id: EvalId, entry: &EvalLogEntry) -> Result<()> {
        let mut conn = self.acquire().await?;
        let level_int = i16::from(entry.level);
        let source_json = serde_json::to_value(&entry.source)?;
        let attrs = serde_json::to_value(&entry.attributes)?;

        query!(
            r#"
            INSERT INTO redex_log (eval_id, line_id, created_at, level, source, content, attributes)
            VALUES ($1, (SELECT COALESCE(MAX(line_id), -1) + 1 FROM redex_log WHERE eval_id = $1), (now() AT TIME ZONE 'UTC'), $2, $3, $4, $5)
            "#,
            *eval_id,
            level_int,
            source_json,
            entry.content,
            attrs,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_log_insert_batch(
        &mut self,
        eval_id: EvalId,
        entries: &[EvalLogEntry],
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }

        let mut conn = self.acquire().await?;
        let mut line_ids = Vec::with_capacity(entries.len());
        let mut created_ats = Vec::with_capacity(entries.len());
        let mut levels = Vec::with_capacity(entries.len());
        let mut sources = Vec::with_capacity(entries.len());
        let mut contents: Vec<String> = Vec::with_capacity(entries.len());
        let mut attributes = Vec::with_capacity(entries.len());

        for entry in entries {
            let line_id = i64::try_from(entry.id)
                .map_err(|_| Error::BadStatic("eval log line id exceeds i64::MAX"))?;
            line_ids.push(line_id);
            created_ats.push(PrimitiveDateTime::from(entry.created_at));
            levels.push(i16::from(entry.level));
            sources.push(serde_json::to_value(&entry.source)?);
            contents.push(entry.content.clone());
            attributes.push(serde_json::to_value(&entry.attributes)?);
        }

        query!(
            r#"
            INSERT INTO redex_log (eval_id, line_id, created_at, level, source, content, attributes)
            SELECT
                $1,
                t.line_id,
                t.created_at,
                t.level,
                t.source,
                t.content,
                t.attributes
            FROM UNNEST($2::bigint[], $3::timestamp[], $4::smallint[], $5::jsonb[], $6::text[], $7::jsonb[])
                AS t(line_id, created_at, level, source, content, attributes)
            "#,
            *eval_id,
            &line_ids,
            &created_ats,
            &levels,
            &sources,
            &contents,
            &attributes,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_log_list(
        &mut self,
        eval_id: EvalId,
        pagination: PaginationQuery<u64>,
    ) -> Result<PaginationResponse<EvalLogEntry>> {
        let p: Pagination<_> = pagination.try_into()?;
        let eval_id_uuid = *eval_id;

        gen_paginate!(
            p,
            self,
            query_as!(
                DbEvalLog,
                r#"
                SELECT line_id, created_at, level, source, content, attributes
                FROM redex_log
                WHERE eval_id = $1
                  AND line_id > (CASE WHEN $2 = 0 AND $4 = 'f' THEN -1 ELSE $2 END)
                  AND line_id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN line_id END), line_id DESC
                LIMIT $5
                "#,
                eval_id_uuid,
                p.after as i64,
                p.before.min(i64::MAX as u64) as i64,
                p.dir.to_string(),
                (p.limit + 1) as i32,
            ),
            query_scalar!(
                "SELECT COUNT(*) FROM redex_log WHERE eval_id = $1",
                eval_id_uuid,
            ),
            |row: DbEvalLog| {
                let level = EvalLogLevel::try_from(row.level).unwrap_or(EvalLogLevel::Info);
                EvalLogEntry {
                    id: row.line_id as u64,
                    created_at: row.created_at.into(),
                    level,
                    source: serde_json::from_value(row.source).expect("invalid data in db"),
                    content: row.content,
                    attributes: serde_json::from_value(row.attributes).unwrap_or_default(),
                }
            },
            |v: &EvalLogEntry| v.id.to_string()
        )
    }

    async fn redex_eval_create(&mut self, eval: &Eval) -> Result<()> {
        let mut conn = self.acquire().await?;
        let input_json = serde_json::to_value(&eval.input).unwrap_or(serde_json::Value::Null);

        query!(
            r#"
            INSERT INTO redex_eval (id, redex_id, deploy_id, created_at, started_at, ended_at, outcome, input)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
            *eval.id,
            *eval.redex_id,
            *eval.deploy_id,
            PrimitiveDateTime::from(eval.created_at),
            eval.started_at.map(PrimitiveDateTime::from),
            eval.result.map(|r| PrimitiveDateTime::from(r.ended_at)),
            eval.result.map(|r| eval_outcome_to_i16(r.outcome)),
            input_json,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn redex_eval_get(&mut self, eval_id: EvalId) -> Result<Option<Eval>> {
        let mut conn = self.acquire().await?;
        let row = query_as!(
            DbEval,
            "SELECT id, redex_id, deploy_id, created_at, started_at, ended_at, outcome, input FROM redex_eval WHERE id = $1",
            *eval_id,
        )
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Into::into))
    }

    async fn redex_eval_list(
        &mut self,
        redex_id: RedexId,
        pagination: PaginationQuery<EvalId>,
    ) -> Result<PaginationResponse<Eval>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            query_as!(
                DbEval,
                r#"
                SELECT id, redex_id, deploy_id, created_at, started_at, ended_at, outcome, input
                FROM redex_eval
                WHERE redex_id = $1
                  AND id > $2 AND id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN id END), id DESC
                LIMIT $5
                "#,
                *redex_id,
                *p.after,
                *p.before,
                p.dir.to_string(),
                (p.limit + 1) as i64,
            ),
            query_scalar!(
                "SELECT COUNT(*) FROM redex_eval WHERE redex_id = $1",
                *redex_id,
            ),
            |row: DbEval| Eval::from(row),
            |r: &Eval| r.id.to_string()
        )
    }

    async fn redex_eval_mark_started(&mut self, eval_id: EvalId) -> Result<Option<Time>> {
        let mut conn = self.acquire().await?;
        let started_at = query_scalar!(
            r#"
            UPDATE redex_eval
            SET started_at = (now() AT TIME ZONE 'UTC')
            WHERE id = $1 AND started_at IS NULL AND ended_at IS NULL
            RETURNING started_at
            "#,
            *eval_id,
        )
        .fetch_optional(conn.ext())
        .await?
        .flatten();

        Ok(started_at.map(Into::into))
    }

    async fn redex_eval_finish(&mut self, eval_id: EvalId, outcome: EvalOutcome) -> Result<bool> {
        let mut conn = self.acquire().await?;
        let outcome_int = eval_outcome_to_i16(outcome);

        let res = query!(
            r#"
            UPDATE redex_eval
            SET outcome = $2, ended_at = (now() AT TIME ZONE 'UTC')
            WHERE id = $1 AND ended_at IS NULL
            "#,
            *eval_id,
            outcome_int,
        )
        .execute(conn.ext())
        .await?;

        Ok(res.rows_affected() > 0)
    }

    async fn redex_eval_update_input(
        &mut self,
        eval_id: EvalId,
        input: &EvalInputSummary,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        let input_json = serde_json::to_value(input).unwrap_or(serde_json::Value::Null);

        query!(
            "UPDATE redex_eval SET input = $2 WHERE id = $1",
            *eval_id,
            input_json,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }
}

fn parse_format(s: &str) -> RedexFormat {
    RedexFormat::from_str(s).unwrap_or_else(|_| {
        warn!("unknown redex format in db: {s}");
        RedexFormat::Javascript
    })
}

fn eval_outcome_to_i16(outcome: EvalOutcome) -> i16 {
    match outcome {
        EvalOutcome::Succeeded => 0,
        EvalOutcome::Crashed => 1,
        EvalOutcome::Killed => 2,
        EvalOutcome::Replaced => 3,
        EvalOutcome::Timeout => 4,
    }
}

fn eval_outcome_from_i16(value: i16) -> EvalOutcome {
    match value {
        0 => EvalOutcome::Succeeded,
        1 => EvalOutcome::Crashed,
        2 => EvalOutcome::Killed,
        3 => EvalOutcome::Replaced,
        4 => EvalOutcome::Timeout,
        other => {
            warn!("unknown redex_eval outcome in db: {other}");
            EvalOutcome::Crashed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::v1::types::redex::RedexHandlerType;

    fn sample_row(
        deploy_status: RedexStatus,
        deploy_handlers: Vec<RedexHandler>,
        active_handlers: Option<Vec<RedexHandler>>,
    ) -> DbRedexWithLatestDeploy {
        let now = PrimitiveDateTime::from(common::v1::types::util::Time::now_utc());
        DbRedexWithLatestDeploy {
            id: Uuid::now_v7(),
            shortname: "demo".to_string(),
            channel_id: Uuid::now_v7(),
            repo_id: Uuid::now_v7(),
            default_bookmark_id: Uuid::now_v7(),
            format: "Javascript".to_string(),
            creator_id: Uuid::now_v7(),
            created_at: now,
            deleted_at: None,
            deploy_id: Some(Uuid::now_v7()),
            deploy_change_id: Some(Uuid::now_v7()),
            deploy_format: Some("Javascript".to_string()),
            deploy_metadata: Some(serde_json::to_value(RedexMetadata::new("demo".into())).unwrap()),
            deploy_status: Some(serde_json::to_value(deploy_status).unwrap()),
            deploy_handlers: Some(serde_json::to_value(deploy_handlers).unwrap()),
            deploy_creator_id: Some(Uuid::now_v7()),
            deploy_created_at: Some(now),
            deploy_deleted_at: None,
            active_handlers: active_handlers.map(|h| serde_json::to_value(h).unwrap()),
        }
    }

    #[test]
    fn failed_or_processing_latest_deploy_keeps_active_valid_handlers() {
        let live_handler = RedexHandler {
            id: "run".to_string(),
            label: "Run".to_string(),
            ty: RedexHandlerType::Manual,
            capibilities: vec![],
        };

        let processing = Redex::from(sample_row(
            RedexStatus::Processing,
            vec![],
            Some(vec![live_handler.clone()]),
        ));
        assert_eq!(
            processing.latest_deploy.as_ref().unwrap().status,
            RedexStatus::Processing
        );
        assert_eq!(processing.handlers.len(), 1);
        assert_eq!(processing.handlers[0].id, "run");

        let invalid = Redex::from(sample_row(
            RedexStatus::Invalid {
                code: "SYNTAX".to_string(),
                message: "bad js".to_string(),
            },
            vec![],
            Some(vec![live_handler]),
        ));
        assert!(matches!(
            invalid.latest_deploy.as_ref().unwrap().status,
            RedexStatus::Invalid { .. }
        ));
        assert_eq!(invalid.handlers.len(), 1);

        let never_valid = Redex::from(sample_row(RedexStatus::Processing, vec![], None));
        assert!(never_valid.handlers.is_empty());
    }

    #[test]
    fn db_eval_maps_lifecycle_states_and_outcomes() {
        let now = PrimitiveDateTime::from(Time::now_utc());
        let base = |started_at, ended_at, outcome| DbEval {
            id: Uuid::now_v7(),
            redex_id: Uuid::now_v7(),
            deploy_id: Uuid::now_v7(),
            created_at: now,
            started_at,
            ended_at,
            outcome,
            input: serde_json::json!({ "type": "Extraction" }),
        };

        let creating = Eval::from(base(None, None, None));
        assert!(creating.started_at.is_none());
        assert!(!creating.is_terminal());

        let active = Eval::from(base(Some(now), None, None));
        assert!(active.started_at.is_some());
        assert!(!active.is_terminal());

        let pre_start_crash = Eval::from(base(
            None,
            Some(now),
            Some(eval_outcome_to_i16(EvalOutcome::Crashed)),
        ));
        assert!(pre_start_crash.started_at.is_none());
        assert_eq!(pre_start_crash.outcome(), Some(EvalOutcome::Crashed));

        for outcome in [
            EvalOutcome::Succeeded,
            EvalOutcome::Crashed,
            EvalOutcome::Killed,
            EvalOutcome::Replaced,
            EvalOutcome::Timeout,
        ] {
            let code = eval_outcome_to_i16(outcome);
            let eval = Eval::from(base(Some(now), Some(now), Some(code)));
            assert_eq!(eval.outcome(), Some(outcome));
            assert!(eval.is_terminal());
        }
    }
}
