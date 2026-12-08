use std::str::FromStr;

use async_trait::async_trait;
use common::v1::types::redex::{
    Deploy, Eval, EvalInputSummary, EvalLogEntry, EvalLogLevel, EvalStatus, Redex, RedexFormat,
    RedexHandler, RedexMetadata, RedexStatus,
};
use common::v1::types::{
    ChannelId, DeployId, EvalId, PaginationDirection, PaginationQuery, PaginationResponse, RedexId,
    RepoId, UserId,
};
use lamprey_backend_core::data::DataScript;
use sqlx::{query, query_file, query_file_scalar};
use time::PrimitiveDateTime;
use tracing::warn;
use uuid::Uuid;

use crate::{data::postgres::Pagination, error::Result, gen_paginate};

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
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DbRun {
    pub id: Uuid,
    pub script_id: Uuid,
    pub deploy_id: Uuid,
    pub created_at: PrimitiveDateTime,
    pub stopped_at: Option<PrimitiveDateTime>,
    pub status: i16,
    pub input: serde_json::Value,
}

impl From<DbRun> for Eval {
    fn from(row: DbRun) -> Self {
        let status = match row.status {
            0 => EvalStatus::Creating,
            1 => EvalStatus::Active,
            2 => EvalStatus::Sleeping,
            3 => EvalStatus::Waking,
            4 => EvalStatus::Exited,
            5 => EvalStatus::Borked,
            6 => EvalStatus::Crashed,
            7 => EvalStatus::Stopped,
            _ => EvalStatus::Crashed,
        };
        let input = serde_json::from_value(row.input).unwrap_or(EvalInputSummary::Extraction);
        Eval {
            id: row.id.into(),
            redex_id: row.script_id.into(),
            deploy_id: row.deploy_id.into(),
            created_at: row.created_at.into(),
            stopped_at: row.stopped_at.map(Into::into),
            status,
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

        let handlers = latest_deploy
            .as_ref()
            .map(|d| d.handlers.clone())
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
impl DataScript for Postgres {
    async fn script_create(
        &mut self,
        redex_id: RedexId,
        shortname: &str,
        channel_id: ChannelId,
        repo_id: RepoId,
        format: RedexFormat,
        creator_id: UserId,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;

        sqlx::query(
            r#"
            INSERT INTO redex (id, shortname, channel_id, repo_id, format, creator_id, created_at, deleted_at)
            VALUES ($1, $2, $3, $4, $5, $6, CURRENT_TIMESTAMP, NULL)
            "#,
        )
        .bind(*redex_id)
        .bind(shortname)
        .bind(*channel_id)
        .bind(*repo_id)
        .bind(format.as_str())
        .bind(*creator_id)
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_update_format(&mut self, script_id: RedexId, format: RedexFormat) -> Result<()> {
        let mut conn = self.acquire().await?;

        sqlx::query("UPDATE redex SET format = $2 WHERE id = $1 AND deleted_at IS NULL")
            .bind(*script_id)
            .bind(format.as_str())
            .execute(conn.ext())
            .await?;

        Ok(())
    }

    async fn script_delete(&mut self, script_id: RedexId) -> Result<()> {
        let mut conn = self.acquire().await?;

        sqlx::query("UPDATE redex SET deleted_at = now() WHERE id = $1")
            .bind(*script_id)
            .execute(conn.ext())
            .await?;

        Ok(())
    }

    async fn script_get(&mut self, script_id: RedexId) -> Result<Option<Redex>> {
        let mut conn = self.acquire().await?;
        let row = sqlx::query_as::<_, DbRedexWithLatestDeploy>(
            r#"
            SELECT
                rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                d.id AS deploy_id, d.change_id AS deploy_change_id, d.format AS deploy_format,
                d.metadata AS deploy_metadata, d.status AS deploy_status, d.handlers AS deploy_handlers,
                d.creator_id AS deploy_creator_id, d.created_at AS deploy_created_at,
                d.deleted_at AS deploy_deleted_at
            FROM redex rx
            JOIN repo r ON r.id = rx.repo_id
            LEFT JOIN LATERAL (
                SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) d ON true
            WHERE rx.id = $1 AND rx.deleted_at IS NULL
            "#,
        )
        .bind(*script_id)
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Redex::from))
    }

    async fn script_get_by_shortname(&mut self, shortname: &str) -> Result<Option<Redex>> {
        let mut conn = self.acquire().await?;
        let row = sqlx::query_as::<_, DbRedexWithLatestDeploy>(
            r#"
            SELECT
                rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                d.id AS deploy_id, d.change_id AS deploy_change_id, d.format AS deploy_format,
                d.metadata AS deploy_metadata, d.status AS deploy_status, d.handlers AS deploy_handlers,
                d.creator_id AS deploy_creator_id, d.created_at AS deploy_created_at,
                d.deleted_at AS deploy_deleted_at
            FROM redex rx
            JOIN repo r ON r.id = rx.repo_id
            LEFT JOIN LATERAL (
                SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = rx.id AND deleted_at IS NULL
                ORDER BY created_at DESC, id DESC
                LIMIT 1
            ) d ON true
            WHERE rx.shortname = $1 AND rx.deleted_at IS NULL
            "#,
        )
        .bind(shortname)
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Redex::from))
    }

    async fn script_list_by_channel(
        &mut self,
        channel_id: ChannelId,
        pagination: PaginationQuery<RedexId>,
    ) -> Result<PaginationResponse<Redex>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            sqlx::query_as::<_, DbRedexWithLatestDeploy>(
                r#"
                SELECT
                    rx.id, rx.shortname, rx.channel_id, rx.repo_id,
                    r.default_bookmark_id, rx.format, rx.creator_id, rx.created_at, rx.deleted_at,
                    d.id AS deploy_id, d.change_id AS deploy_change_id, d.format AS deploy_format,
                    d.metadata AS deploy_metadata, d.status AS deploy_status, d.handlers AS deploy_handlers,
                    d.creator_id AS deploy_creator_id, d.created_at AS deploy_created_at,
                    d.deleted_at AS deploy_deleted_at
                FROM redex rx
                JOIN repo r ON r.id = rx.repo_id
                LEFT JOIN LATERAL (
                    SELECT id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                    FROM redex_deploy
                    WHERE redex_id = rx.id AND deleted_at IS NULL
                    ORDER BY created_at DESC, id DESC
                    LIMIT 1
                ) d ON true
                WHERE rx.channel_id = $1 AND rx.deleted_at IS NULL
                  AND rx.id > $2 AND rx.id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN rx.id END), rx.id DESC
                LIMIT $5
                "#,
            )
            .bind(*channel_id)
            .bind(*p.after)
            .bind(*p.before)
            .bind(p.dir.to_string())
            .bind((p.limit + 1) as i32),
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT count(*) FROM redex WHERE channel_id = $1 AND deleted_at IS NULL",
            )
            .bind(*channel_id),
            |row: DbRedexWithLatestDeploy| Redex::from(row),
            |s: &Redex| s.id.to_string()
        )
    }

    async fn script_deploy_create(&mut self, deploy: &Deploy) -> Result<()> {
        let mut conn = self.acquire().await?;

        let metadata_json = serde_json::to_value(&deploy.metadata)?;
        let status_json = serde_json::to_value(&deploy.status)?;
        let handlers_json = serde_json::to_value(&deploy.handlers)?;

        sqlx::query(
            r#"
            INSERT INTO redex_deploy (
                id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
        )
        .bind(*deploy.id)
        .bind(*deploy.redex_id)
        .bind(*deploy.change_id)
        .bind(deploy.format.as_str())
        .bind(metadata_json)
        .bind(status_json)
        .bind(handlers_json)
        .bind(*deploy.creator_id)
        .bind(PrimitiveDateTime::from(deploy.created_at))
        .bind(deploy.deleted_at.map(PrimitiveDateTime::from))
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_deploy_update(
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

        sqlx::query(
            "UPDATE redex_deploy SET status = $2, metadata = $3, handlers = $4 WHERE id = $1",
        )
        .bind(*deploy_id)
        .bind(status_json)
        .bind(metadata_json)
        .bind(handlers_json)
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_deploy_delete(&mut self, script_id: RedexId, deploy_id: DeployId) -> Result<()> {
        let mut conn = self.acquire().await?;

        sqlx::query(
            "UPDATE redex_deploy SET deleted_at = now() WHERE id = $1 AND redex_id = $2",
        )
        .bind(*deploy_id)
        .bind(*script_id)
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_deploy_get(
        &mut self,
        script_id: RedexId,
        deploy_id: DeployId,
    ) -> Result<Option<Deploy>> {
        let mut conn = self.acquire().await?;
        let row = sqlx::query_as::<_, DbRedexDeploy>(
            r#"
            SELECT id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
            FROM redex_deploy
            WHERE redex_id = $1 AND id = $2 AND deleted_at IS NULL
            "#,
        )
        .bind(*script_id)
        .bind(*deploy_id)
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Deploy::from))
    }

    async fn script_deploy_list(
        &mut self,
        script_id: RedexId,
        pagination: PaginationQuery<DeployId>,
    ) -> Result<PaginationResponse<Deploy>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            sqlx::query_as::<_, DbRedexDeploy>(
                r#"
                SELECT id, redex_id, change_id, format, metadata, status, handlers, creator_id, created_at, deleted_at
                FROM redex_deploy
                WHERE redex_id = $1 AND deleted_at IS NULL
                  AND id > $2 AND id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN id END), id DESC
                LIMIT $5
                "#,
            )
            .bind(*script_id)
            .bind(*p.after)
            .bind(*p.before)
            .bind(p.dir.to_string())
            .bind((p.limit + 1) as i32),
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT count(*) FROM redex_deploy WHERE redex_id = $1 AND deleted_at IS NULL",
            )
            .bind(*script_id),
            |row: DbRedexDeploy| Deploy::from(row),
            |d: &Deploy| d.id.to_string()
        )
    }

    async fn script_log_insert(&mut self, run_id: EvalId, entry: &EvalLogEntry) -> Result<()> {
        let mut conn = self.acquire().await?;

        let level_int = match entry.level {
            EvalLogLevel::Trace => 0,
            EvalLogLevel::Debug => 1,
            EvalLogLevel::Info => 2,
            EvalLogLevel::Warning => 3,
            EvalLogLevel::Error => 4,
        };

        let source_json = serde_json::to_value(&entry.source)?;
        let attrs = serde_json::to_value(&entry.attributes)?;

        query!(
            r#"
            INSERT INTO redex_log (run_id, line_id, created_at, level, source, content, attributes)
            VALUES ($1, (SELECT COALESCE(MAX(line_id), -1) + 1 FROM redex_log WHERE run_id = $1), CURRENT_TIMESTAMP, $2, $3, $4, $5)
            "#,
            *run_id,
            level_int,
            &source_json,
            &entry.content,
            attrs,
        )
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_log_list(
        &mut self,
        run_id: EvalId,
        pagination: PaginationQuery<u64>,
    ) -> Result<PaginationResponse<EvalLogEntry>> {
        let p: Pagination<_> = pagination.try_into()?;
        let run_id_uuid = *run_id;

        gen_paginate!(
            p,
            self,
            query_file!(
                "sql/redex_log_list.sql",
                run_id_uuid,
                p.after as i64,
                p.before.min(i64::MAX as u64) as i64,
                p.dir.to_string(),
                (p.limit + 1) as i32
            ),
            query_file_scalar!("sql/redex_log_count.sql", run_id_uuid),
            |row| {
                let level_int: i16 = row.level;
                let level = match level_int {
                    0 => EvalLogLevel::Trace,
                    1 => EvalLogLevel::Debug,
                    2 => EvalLogLevel::Info,
                    3 => EvalLogLevel::Warning,
                    4 => EvalLogLevel::Error,
                    _ => EvalLogLevel::Info,
                };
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

    async fn script_run_create(&mut self, run: &Eval) -> Result<()> {
        let mut conn = self.acquire().await?;
        let status_int = eval_status_to_i16(&run.status);
        let input_json = serde_json::to_value(&run.input).unwrap_or(serde_json::Value::Null);

        sqlx::query(
            r#"
            INSERT INTO redex_eval (id, script_id, deploy_id, created_at, stopped_at, status, input)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(*run.id)
        .bind(*run.redex_id)
        .bind(*run.deploy_id)
        .bind(PrimitiveDateTime::from(run.created_at))
        .bind(run.stopped_at.map(PrimitiveDateTime::from))
        .bind(status_int)
        .bind(input_json)
        .execute(conn.ext())
        .await?;

        Ok(())
    }

    async fn script_run_get(&mut self, run_id: EvalId) -> Result<Option<Eval>> {
        let mut conn = self.acquire().await?;
        let row = sqlx::query_as::<_, DbRun>(
            "SELECT id, script_id, deploy_id, created_at, stopped_at, status, input FROM redex_eval WHERE id = $1",
        )
        .bind(*run_id)
        .fetch_optional(conn.ext())
        .await?;

        Ok(row.map(Into::into))
    }

    async fn script_run_list(
        &mut self,
        script_id: RedexId,
        pagination: PaginationQuery<EvalId>,
    ) -> Result<PaginationResponse<Eval>> {
        let p: Pagination<_> = pagination.try_into()?;
        gen_paginate!(
            p,
            self,
            sqlx::query_as::<_, DbRun>(
                r#"
                SELECT id, script_id, deploy_id, created_at, stopped_at, status, input
                FROM redex_eval
                WHERE script_id = $1
                  AND id > $2 AND id < $3
                ORDER BY (CASE WHEN $4 = 'f' THEN id END), id DESC
                LIMIT $5
                "#,
            )
            .bind(*script_id)
            .bind(*p.after)
            .bind(*p.before)
            .bind(p.dir.to_string())
            .bind((p.limit + 1) as i32),
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT COUNT(*) FROM redex_eval WHERE script_id = $1",
            )
            .bind(*script_id),
            |row: DbRun| Eval::from(row),
            |r: &Eval| r.id.to_string()
        )
    }

    async fn script_run_update_status(&mut self, run_id: EvalId, status: EvalStatus) -> Result<()> {
        let mut conn = self.acquire().await?;
        let status_int = eval_status_to_i16(&status);

        let is_terminal = matches!(
            status,
            EvalStatus::Exited | EvalStatus::Borked | EvalStatus::Crashed | EvalStatus::Stopped
        );

        if is_terminal {
            sqlx::query(
                "UPDATE redex_eval SET status = $2, stopped_at = CURRENT_TIMESTAMP WHERE id = $1",
            )
            .bind(*run_id)
            .bind(status_int)
            .execute(conn.ext())
            .await?;
        } else {
            sqlx::query("UPDATE redex_eval SET status = $2 WHERE id = $1")
                .bind(*run_id)
                .bind(status_int)
                .execute(conn.ext())
                .await?;
        }

        Ok(())
    }

    async fn script_run_update_input(
        &mut self,
        run_id: EvalId,
        input: &EvalInputSummary,
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        let input_json = serde_json::to_value(input).unwrap_or(serde_json::Value::Null);

        sqlx::query("UPDATE redex_eval SET input = $2 WHERE id = $1")
            .bind(*run_id)
            .bind(input_json)
            .execute(conn.ext())
            .await?;

        Ok(())
    }

    async fn script_run_stop(&mut self, run_id: EvalId) -> Result<()> {
        self.script_run_update_status(run_id, EvalStatus::Stopped)
            .await
    }
}

fn parse_format(s: &str) -> RedexFormat {
    RedexFormat::from_str(s).unwrap_or_else(|_| {
        warn!("unknown redex format in db: {s}");
        RedexFormat::Javascript
    })
}

fn eval_status_to_i16(status: &EvalStatus) -> i16 {
    match status {
        EvalStatus::Creating => 0,
        EvalStatus::Active => 1,
        EvalStatus::Sleeping => 2,
        EvalStatus::Waking => 3,
        EvalStatus::Exited => 4,
        EvalStatus::Borked => 5,
        EvalStatus::Crashed => 6,
        EvalStatus::Stopped => 7,
    }
}
