use async_trait::async_trait;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::{RoleReorder, UserId};
use sqlx::{query, query_as, query_scalar};
use tracing::info;

use crate::Error;
use crate::error::Result;
use crate::types::{DbPermission, DbRoleCreate, Role, RoleId, RolePatch, RoleVerId, RoomId};

use crate::data::DataRole;

use super::Postgres;

pub struct DbRole {
    pub id: RoleId,
    pub version_id: RoleVerId,
    pub room_id: RoomId,
    pub name: String,
    pub description: Option<String>,
    pub icon: Option<uuid::Uuid>,
    pub allow: Vec<DbPermission>,
    pub deny: Vec<DbPermission>,
    pub is_self_applicable: bool,
    pub is_mentionable: bool,
    pub member_count: i64,
    pub position: i64,
    pub hoist: bool,
    pub sticky: bool,
}

impl From<DbRole> for Role {
    fn from(row: DbRole) -> Self {
        Role {
            id: row.id,
            version_id: row.version_id,
            room_id: row.room_id,
            name: row.name,
            description: row.description,
            icon: row.icon.map(Into::into),
            allow: row.allow.into_iter().map(Into::into).collect(),
            deny: row.deny.into_iter().map(Into::into).collect(),
            is_self_applicable: row.is_self_applicable,
            is_mentionable: row.is_mentionable,
            member_count: row.member_count as u64,
            position: row.position.try_into().unwrap(),
            hoist: row.hoist,
            sticky: row.sticky,
        }
    }
}

#[async_trait]
impl DataRole for Postgres {
    async fn role_create(&mut self, create: DbRoleCreate, position: u64) -> Result<Role> {
        let role_id = *create.id;
        let allow_perms: Vec<DbPermission> = create.allow.into_iter().map(Into::into).collect();
        let deny_perms: Vec<DbPermission> = create.deny.into_iter().map(Into::into).collect();
        let mut tx = self.begin_tx().await?;

        // lock all roles to prevent race conditions
        query!(
            "select from role where room_id = $1 for update",
            *create.room_id
        )
        .execute(tx.ext())
        .await?;

        let count = query_scalar!(
            r#"select count(*) from role where room_id = $1"#,
            *create.room_id
        )
        .fetch_one(tx.ext())
        .await?
        .unwrap_or_default() as u32;
        if count >= crate::consts::MAX_ROLE_COUNT {
            return Err(Error::BadRequest(format!(
                "too many roles (max {})",
                crate::consts::MAX_ROLE_COUNT
            )));
        }
        query!(
            r#"update role set position = position + 1 where id != room_id and room_id = $1"#,
            *create.room_id
        )
        .execute(tx.ext())
        .await?;
        let role = query_as!(DbRole, r#"
            INSERT INTO role (id, version_id, room_id, name, description, icon, allow, deny, is_mentionable, is_self_applicable, position, hoist, sticky)
            VALUES ($1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id, version_id, room_id, name, description, icon, allow as "allow: _", deny as "deny: _", is_mentionable, is_self_applicable, 0 as "member_count!", position, hoist, sticky
        "#,
            role_id,
            *create.room_id,
            create.name,
            create.description,
            create.icon.map(|id| *id),
            allow_perms as _,
            deny_perms as _,
            create.is_mentionable,
            create.is_self_applicable,
            position as i64,
            create.hoist,
            create.sticky,
        )
            .fetch_one(tx.ext())
        	.await?;
        tx.commit().await?;
        info!("inserted role");
        Ok(role.into())
    }

    async fn role_list(&mut self, room_id: RoomId) -> Result<Vec<Role>> {
        let mut tx = self.begin_tx().await?;

        query!("select from role where room_id = $1 for share", *room_id)
            .execute(tx.ext())
            .await?;

        let items = query_as!(
            DbRole,
            r#"
        	SELECT
            	r.id,
            	r.description,
            	r.icon,
            	r.is_mentionable,
            	r.allow as "allow: _",
            	r.deny as "deny: _",
            	r.version_id,
            	r.room_id,
            	r.is_self_applicable,
            	r.name,
                coalesce(rm.count, 0) as "member_count!",
                r.position,
                r.hoist,
                r.sticky
            FROM role r
            LEFT JOIN (
                SELECT role_id, count(*) as count
                FROM effective_role_member
                WHERE room_id = $1
                GROUP BY role_id
            ) rm ON rm.role_id = r.id
        	WHERE r.room_id = $1
        	ORDER BY r.id DESC
            "#,
            room_id.into_inner()
        )
        .fetch_all(tx.ext())
        .await?;

        let items: Vec<_> = items.into_iter().map(Into::into).collect();

        // tx intentionally dropped to rollback here

        Ok(items)
    }

    async fn role_delete(&mut self, _room_id: RoomId, role_id: RoleId) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        query!(
            "DELETE FROM role_member WHERE role_id = $1",
            role_id.into_inner()
        )
        .execute(tx.ext())
        .await?;
        query!("DELETE FROM role WHERE id = $1", role_id.into_inner())
            .execute(tx.ext())
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn role_select(&mut self, room_id: RoomId, role_id: RoleId) -> Result<Role> {
        let mut conn = self.acquire().await?;
        let role = query_as!(
            DbRole,
            r#"
            SELECT
                r.id, r.version_id, r.room_id, r.name, r.description, r.icon, r.allow as "allow: _",
                r.deny as "deny: _", r.is_mentionable, r.is_self_applicable,
                coalesce(rm.count, 0) as "member_count!",
                r.position,
                r.hoist,
                r.sticky
            FROM role r
            LEFT JOIN (
                SELECT role_id, count(*) as count
                FROM effective_role_member
                WHERE room_id = $1
                GROUP BY role_id
            ) rm ON rm.role_id = r.id
            WHERE r.room_id = $1 AND r.id = $2
        "#,
            *room_id,
            *role_id,
        )
        .fetch_one(conn.ext())
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => {
                Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole))
            }
            e => Error::Sqlx(e),
        })?;
        Ok(role.into())
    }

    async fn role_get_many(&mut self, room_id: RoomId, role_ids: &[RoleId]) -> Result<Vec<Role>> {
        let mut conn = self.acquire().await?;
        let ids: Vec<uuid::Uuid> = role_ids.iter().map(|id| id.into_inner()).collect();
        let roles = query_as!(
            DbRole,
            r#"
            SELECT
                r.id as "id!", r.version_id as "version_id!", r.room_id as "room_id!",
                r.name as "name!", r.description, r.icon, r.allow as "allow!: _",
                r.deny as "deny!: _", r.is_mentionable as "is_mentionable!",
                r.is_self_applicable as "is_self_applicable!",
                coalesce(rm.count, 0) as "member_count!",
                r.position as "position!",
                r.hoist as "hoist!",
                r.sticky as "sticky!"
            FROM role r
            LEFT JOIN (
                SELECT role_id, count(*) as count
                FROM effective_role_member
                WHERE room_id = $1
                GROUP BY role_id
            ) rm ON rm.role_id = r.id
            WHERE r.room_id = $1 AND r.id = ANY($2)
        "#,
            *room_id,
            &ids,
        )
        .fetch_all(conn.ext())
        .await?;
        Ok(roles.into_iter().map(Into::into).collect())
    }

    async fn role_update(
        &mut self,
        room_id: RoomId,
        role_id: RoleId,
        patch: RolePatch,
    ) -> Result<RoleVerId> {
        let mut tx = self.begin_tx().await?;
        let allow_perms = patch.allow.as_ref().map(|p| {
            p.iter()
                .cloned()
                .map(Into::into)
                .collect::<Vec<DbPermission>>()
        });
        let deny_perms = patch.deny.as_ref().map(|p| {
            p.iter()
                .cloned()
                .map(Into::into)
                .collect::<Vec<DbPermission>>()
        });
        let role = query_as!(
            DbRole,
            r#"
            SELECT
                id, version_id, room_id, name, description, icon, allow as "allow: _",
                deny as "deny: _", is_mentionable, is_self_applicable, 0 as "member_count!", position, hoist, sticky
            FROM role
            WHERE room_id = $1 AND id = $2
            FOR UPDATE
        "#,
            *room_id,
            *role_id,
        )
        .fetch_one(tx.ext())
        .await?;
        let version_id = RoleVerId::new();
        query!(
            r#"
            UPDATE role SET
                version_id = $2,
                name = $3,
                description = $4,
                icon = $5,
                allow = $6,
                deny = $7,
                is_mentionable = $8,
                is_self_applicable = $9,
                hoist = $10,
                sticky = $11
            WHERE id = $1
        "#,
            *role_id,
            *version_id,
            patch.name.unwrap_or_else(|| role.name.clone()),
            patch.description.unwrap_or(role.description),
            patch.icon.map(|icon| icon.map(|id| *id)).unwrap_or(role.icon),
            allow_perms.unwrap_or_else(|| role.allow.iter().cloned().map(|p| p.into()).collect())
                as _,
            deny_perms.unwrap_or_else(|| role.deny.iter().cloned().map(|p| p.into()).collect())
                as _,
            patch.is_mentionable.unwrap_or(role.is_mentionable),
            patch.is_self_applicable.unwrap_or(role.is_self_applicable),
            patch.hoist.unwrap_or(role.hoist),
            patch.sticky.unwrap_or(role.sticky),
        )
        .execute(tx.ext())
        .await?;
        tx.commit().await?;
        Ok(version_id)
    }

    async fn role_reorder(&mut self, room_id: RoomId, reorder: RoleReorder) -> Result<()> {
        let mut tx = self.begin_tx().await?;
        query!("select from role where room_id = $1 for update", *room_id)
            .execute(tx.ext())
            .await?;
        for r in reorder.roles {
            if *r.role_id == *room_id {
                tx.rollback().await?;
                return Err(Error::BadStatic(
                    "can't change base/@everyone role's position",
                ));
            }
            let pos: i32 = r
                .position
                .try_into()
                .map_err(|_| Error::BadStatic("invalid position"))?;
            query!(
                "update role set position = $3 where id = $1 and room_id = $2",
                *r.role_id,
                *room_id,
                pos,
            )
            .execute(tx.ext())
            .await?;
        }
        query!(
            r#"
            with ranked_roles as (
                select
                    id,
                    row_number() over (partition by room_id order by position, id) - 1 as rn
                from role
                where room_id = $1
            )
            update role
            set position = ranked_roles.rn
            from ranked_roles
            where role.id = ranked_roles.id;
        "#,
            *room_id
        )
        .execute(tx.ext())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn role_user_rank(&mut self, room_id: RoomId, user_id: UserId) -> Result<u64> {
        let mut conn = self.acquire().await?;
        let rank = query_scalar!(
            r#"
            select max(role.position) from room_member
            join effective_role_member role_member on role_member.user_id = room_member.user_id
                and role_member.room_id = room_member.room_id
            join role on role_member.role_id = role.id and role.room_id = room_member.room_id
            where room_member.room_id = $1 and room_member.user_id = $2
            "#,
            *room_id,
            *user_id,
        )
        .fetch_one(conn.ext())
        .await?;
        Ok(rank.unwrap_or_default() as u64)
    }
}
