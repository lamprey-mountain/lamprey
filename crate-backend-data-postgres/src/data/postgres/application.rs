use async_trait::async_trait;
use common::v1::types::{
    ApplicationId, DYNAMIC_APP_OWNER_ID, PaginationDirection, PaginationQuery, PaginationResponse,
    UserId,
    application::Application,
    error::{ApiError, ErrorCode},
    util::Time,
};
use lamprey_backend_core::{Error, data::DbOauthClient};
use sqlx::{query, query_scalar};
use uuid::Uuid;

use crate::{
    data::{DataApplication, postgres::Pagination},
    gen_paginate,
};

use super::Postgres;
use crate::Result;

#[async_trait]
impl DataApplication for Postgres {
    async fn application_insert(&mut self, app: Application) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        query!(
            r#"
            insert into application (id, owner_id, name, description, public, oauth_redirect_uris, oauth_confidential, url_homepage, url_terms_of_service, url_privacy_policy)
            values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            "#,
            *app.id,
            *app.owner_id,
            app.name,
            app.description,
            app.public,
            serde_json::to_value(app.oauth_redirect_uris).unwrap(),
            app.oauth_confidential,
            app.url_homepage,
            app.url_terms_of_service,
            app.url_privacy_policy,
        )
        .execute(tx.ext())
        .await?;

        if let Some(bridge) = app.bridge {
            query!(
                r#"
                insert into application_bridge (application_id, platform_name, platform_url, platform_description)
                values ($1, $2, $3, $4)
                "#,
                *app.id,
                bridge.platform_name,
                bridge.platform_url,
                bridge.platform_description,
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    async fn application_update(&mut self, app: Application) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        query!(
            r#"
            update application set
                name = $2,
                description = $3,
                public = $4,
                oauth_redirect_uris = $5,
                oauth_confidential = $6,
                url_homepage = $7,
                url_terms_of_service = $8,
                url_privacy_policy = $9
            where id = $1
            "#,
            *app.id,
            app.name,
            app.description,
            app.public,
            serde_json::to_value(app.oauth_redirect_uris).unwrap(),
            app.oauth_confidential,
            app.url_homepage,
            app.url_terms_of_service,
            app.url_privacy_policy,
        )
        .execute(tx.ext())
        .await?;

        if let Some(bridge) = app.bridge {
            query!(
                r#"
                insert into application_bridge (application_id, platform_name, platform_url, platform_description)
                values ($1, $2, $3, $4)
                on conflict (application_id) do update set
                    platform_name = $2,
                    platform_url = $3,
                    platform_description = $4
                "#,
                *app.id,
                bridge.platform_name,
                bridge.platform_url,
                bridge.platform_description,
            )
            .execute(tx.ext())
            .await?;
        } else {
            query!(
                "delete from application_bridge where application_id = $1",
                *app.id
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    async fn application_delete(&mut self, id: ApplicationId) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "UPDATE application SET deleted_at = now() WHERE id = $1",
            *id
        )
        .execute(conn.ext())
        .await?;
        Ok(())
    }

    async fn application_get(&mut self, id: ApplicationId) -> Result<Application> {
        let mut conn = self.acquire().await?;
        let app = query!(
            r#"
        	SELECT
                a.id, a.owner_id, a.name, a.description, a.public, a.oauth_redirect_uris, a.oauth_confidential,
                a.url_homepage, a.url_terms_of_service, a.url_privacy_policy,
                b.application_id as "bridge_id?", b.platform_name, b.platform_url, b.platform_description
            FROM application a
            LEFT JOIN application_bridge b ON a.id = b.application_id
            WHERE a.id = $1 AND a.deleted_at IS NULL
            "#,
            *id
        )
        .fetch_one(conn.ext())
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => Error::ApiError(ApiError::from_code(
                ErrorCode::UnknownApplication,
            )),
            e => Error::Sqlx(e),
        })?;

        let bridge = if app.bridge_id.is_some() {
            Some(common::v1::types::application::Bridge {
                platform_name: app.platform_name,
                platform_url: app.platform_url,
                platform_description: app.platform_description,
            })
        } else {
            None
        };

        Ok(Application {
            id: app.id.into(),
            owner_id: app.owner_id.into(),
            name: app.name,
            description: app.description,
            bridge,
            public: app.public,
            oauth_redirect_uris: serde_json::from_value(app.oauth_redirect_uris)
                .unwrap_or_default(),
            oauth_confidential: app.oauth_confidential,
            url_homepage: app.url_homepage,
            url_terms_of_service: app.url_terms_of_service,
            url_privacy_policy: app.url_privacy_policy,
        })
    }

    async fn application_list(
        &mut self,
        owner_id: UserId,
        q: PaginationQuery<ApplicationId>,
    ) -> Result<PaginationResponse<Application>> {
        let p: Pagination<_> = q.try_into()?;
        gen_paginate!(
            p,
            self,
            query!(
                r#"
            	SELECT
                    a.id, a.owner_id, a.name, a.description, a.public, a.oauth_redirect_uris, a.oauth_confidential,
                    a.url_homepage, a.url_terms_of_service, a.url_privacy_policy,
                    b.application_id as "bridge_id?", b.platform_name, b.platform_url, b.platform_description
                FROM application a
                LEFT JOIN application_bridge b ON a.id = b.application_id
                WHERE a.owner_id = $1 AND a.deleted_at IS NULL AND a.id > $2 AND a.id < $3
            	ORDER BY (CASE WHEN $4 = 'f' THEN a.id END), a.id DESC LIMIT $5
                "#,
                *owner_id,
                *p.after,
                *p.before,
                p.dir.to_string(),
                (p.limit + 1) as i32
            ),
            query_scalar!(
                "SELECT count(*) FROM application WHERE owner_id = $1 AND deleted_at IS NULL",
                *owner_id
            ),
            |row| {
                let bridge = if row.bridge_id.is_some() {
                    Some(common::v1::types::application::Bridge {
                        platform_name: row.platform_name,
                        platform_url: row.platform_url,
                        platform_description: row.platform_description,
                    })
                } else {
                    None
                };

                Application {
                    id: row.id.into(),
                    owner_id: row.owner_id.into(),
                    name: row.name,
                    description: row.description,
                    bridge,
                    public: row.public,
                    oauth_redirect_uris: serde_json::from_value(row.oauth_redirect_uris)
                        .unwrap_or_default(),
                    oauth_confidential: row.oauth_confidential,
                    url_homepage: row.url_homepage,
                    url_terms_of_service: row.url_terms_of_service,
                    url_privacy_policy: row.url_privacy_policy,
                }
            },
            |i: &Application| i.id.to_string()
        )
    }

    async fn application_oauth_client(&mut self, id: ApplicationId) -> Result<DbOauthClient> {
        let mut conn = self.acquire().await?;
        let app = query!(
            r#"
            select id, name, oauth_confidential, oauth_secret_hash
            from application where id = $1 and deleted_at is null
            "#,
            *id
        )
        .fetch_optional(conn.ext())
        .await?
        .ok_or(ApiError::from_code(ErrorCode::UnknownApplication))?;
        Ok(DbOauthClient {
            id: app.id.into(),
            name: app.name,
            oauth_confidential: app.oauth_confidential,
            oauth_secret_hash: app.oauth_secret_hash,
        })
    }

    async fn application_set_oauth_secret_hash(
        &mut self,
        id: ApplicationId,
        hash: &[u8; 32],
    ) -> Result<()> {
        let mut conn = self.acquire().await?;
        let result = query!(
            "update application set oauth_secret_hash = $2 where id = $1 and deleted_at is null",
            *id,
            &hash[..]
        )
        .execute(conn.ext())
        .await?;
        if result.rows_affected() == 0 {
            return Err(ApiError::from_code(ErrorCode::UnknownApplication).into());
        }
        Ok(())
    }

    async fn application_oauth_token_issued(&mut self, id: ApplicationId) -> Result<()> {
        let mut conn = self.acquire().await?;
        query!(
            "UPDATE application SET oauth_last_token_issued_at = now() WHERE id = $1",
            *id
        )
        .execute(conn.ext())
        .await?;
        Ok(())
    }

    async fn application_gc_dynamic(&mut self, now: Time) -> Result<Vec<ApplicationId>> {
        // TODO: move intervals to config, maybe move business logic out of sql
        let mut tx = self.begin_tx().await?;
        let rows = query!(
            r#"
            UPDATE application a SET deleted_at = $1
            WHERE a.owner_id = $2
              AND a.deleted_at IS NULL
              AND NOT EXISTS (
                SELECT 1
                FROM oauth_refresh_token rt
                JOIN session s ON s.id = rt.session_id
                WHERE s.application_id = a.id
              )
              AND (
                (a.oauth_last_token_issued_at IS NULL
                  AND a.created_at < $1::timestamp - interval '24 hours')
                OR (a.oauth_last_token_issued_at IS NOT NULL
                  AND a.oauth_last_token_issued_at < $1::timestamp - interval '60 days')
              )
            RETURNING a.id
            "#,
            time::PrimitiveDateTime::from(now),
            *DYNAMIC_APP_OWNER_ID,
        )
        .fetch_all(tx.ext())
        .await?;

        let ids: Vec<Uuid> = rows.into_iter().map(|row| row.id).collect();
        if !ids.is_empty() {
            query!(
                "UPDATE usr SET deleted_at = $1 WHERE id = ANY($2)",
                time::PrimitiveDateTime::from(now),
                &ids,
            )
            .execute(tx.ext())
            .await?;
        }

        tx.commit().await?;
        Ok(ids.into_iter().map(Into::into).collect())
    }
}
