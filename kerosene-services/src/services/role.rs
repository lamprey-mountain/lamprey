use std::collections::HashSet;
use std::time::Duration;

use common::v1::types::audit_logs::AuditLogEntryType;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::sync::MessageSync;
use common::v1::types::util::Changes;
use common::v1::types::{
    PaginationQuery, PaginationResponse, Permission, Role, RoleCreate, RoleId, RolePatch,
    RoleReorder, RoomId, RoomMember, SERVER_REGISTERED_ROLE_ID, UserId,
};
use common::v2::types::media::MediaLinkType;
use kerosene_core::types::auth::{Auth5, Auth5Ext};
use moka::future::Cache;
use validator::Validate;

use crate::compat::routes::util::auth::Auth4 as Auth;
use crate::prelude::*;
use crate::services::media::MediaLinker;
use crate::types::DbRoleCreate;

pub struct ServiceRoles {
    state: Globals,
    idempotency_keys: Cache<String, Role>,
}

impl ServiceRoles {
    pub fn new(state: Globals) -> Self {
        Self {
            state,
            idempotency_keys: Cache::builder()
                .time_to_live(Duration::from_secs(300))
                .build(),
        }
    }

    pub async fn create<A: Auth5>(
        &self,
        room_id: RoomId,
        auth: &mut A,
        json: RoleCreate,
        nonce: Option<String>,
    ) -> Result<Role> {
        if let Some(n) = &nonce {
            self.idempotency_keys
                .try_get_with(
                    n.clone(),
                    Box::pin(self.create_inner(room_id, auth, json, nonce.clone())),
                )
                .await
                .map_err(|err| err.fake_clone())
        } else {
            self.create_inner(room_id, auth, json, nonce).await
        }
    }

    async fn create_inner<A: Auth5>(
        &self,
        room_id: RoomId,
        auth: &mut A,
        json: RoleCreate,
        _nonce: Option<String>,
    ) -> Result<Role> {
        json.validate()?;
        let mut data = self.state.begin().await?;
        let srv = self.state.services();

        let user = auth.ensure_user()?;
        let user_id = user.id;
        let room = srv.rooms.get(room_id, Some(user_id)).await?;

        if room.security.require_sudo {
            auth.ensure_sudo()?;
        }
        if room.security.require_mfa {
            let user = srv.users.get(user_id, None).await?;
            let totp = data.auth_totp_get(user.id).await?;
            if !totp.map(|(_, enabled)| enabled).unwrap_or(false) {
                return Err(ApiError::from_code(ErrorCode::MfaRequired).into());
            }
        }

        let allow_set: HashSet<_> = json.allow.iter().collect();
        let deny_set: HashSet<_> = json.deny.iter().collect();

        if !allow_set.is_disjoint(&deny_set) {
            return Err(ApiError::from_code(ErrorCode::PermissionConflict).into());
        }

        let perms = srv.perms.for_room(user_id, room_id).await?;
        perms.ensure(Permission::RoleManage)?;

        for p in &json.allow {
            perms.ensure(*p)?;
        }

        let room = srv.rooms.get(room_id, None).await?;
        let rank = srv.perms.get_user_rank(room_id, user_id).await?;
        if rank == 0 && room.owner_id != Some(user_id) {
            return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
        }

        let icon_media = match json.icon {
            Some(media_id) => {
                let media = data.media_select(media_id).await?;
                if !media.metadata.is_image() {
                    return Err(ApiError::from_code(ErrorCode::MediaNotAnImage).into());
                }
                Some(media)
            }
            None => None,
        };

        let role = data
            .role_create(
                DbRoleCreate {
                    id: RoleId::new(),
                    room_id,
                    name: json.name,
                    description: json.description,
                    icon: json.icon,
                    allow: json.allow,
                    deny: json.deny,
                    is_self_applicable: json.is_self_applicable,
                    is_mentionable: json.is_mentionable,
                    hoist: json.hoist,
                    sticky: json.sticky,
                },
                1,
            )
            .await?;

        if let Some(media) = &icon_media {
            MediaLinker::new(user_id)
                .create(MediaLinkType::RoleIcon {
                    role_id: role.id,
                    room_id,
                })
                .media(media)
                .write(&mut *data)
                .await?;
        }

        data.room_template_mark_dirty(room_id).await?;
        data.commit().await?;

        let changes = Changes::new()
            .add("name", &role.name)
            .add("description", &role.description)
            .add("icon", &role.icon)
            .add("allow", &role.allow)
            .add("deny", &role.deny)
            .add("is_self_applicable", &role.is_self_applicable)
            .add("is_mentionable", &role.is_mentionable)
            .add("hoist", &role.hoist)
            .add("sticky", &role.sticky)
            .build();

        auth.set_room_id(room_id);
        auth.al_push(AuditLogEntryType::RoleCreate {
            role_id: Some(role.id),
            changes,
        });

        let msg = MessageSync::RoleCreate { role: role.clone() };
        self.state.messaging().broadcast_room(room_id, msg).await?;

        srv.perms.invalidate_user_ranks(room_id);

        Ok(role)
    }

    pub async fn get(&self, room_id: RoomId, role_id: RoleId) -> Result<Role> {
        let roles = self
            .state
            .begin_read()
            .await?
            .role_get_many(room_id, &[role_id])
            .await?;
        roles
            .into_iter()
            .next()
            .ok_or(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)))
    }

    pub async fn update<A: Auth5>(
        &self,
        room_id: RoomId,
        role_id: RoleId,
        auth: &mut A,
        json: RolePatch,
    ) -> Result<Role> {
        if role_id == SERVER_REGISTERED_ROLE_ID && json.is_self_applicable == Some(true) {
            return Err(ApiError::from_code(ErrorCode::CannotModifyDefaultRole).into());
        }
        let mut data = self.state.begin().await?;
        let srv = self.state.services();

        let user = auth.ensure_user()?;
        let user_id = user.id;
        let room = srv.rooms.get(room_id, Some(user_id)).await?;

        if room.security.require_sudo {
            auth.ensure_sudo()?;
        }
        if room.security.require_mfa {
            let user = srv.users.get(user_id, None).await?;
            let totp = data.auth_totp_get(user.id).await?;
            if !totp.map(|(_, enabled)| enabled).unwrap_or(false) {
                return Err(ApiError::from_code(ErrorCode::MfaRequired).into());
            }
        }

        let perms = srv.perms.for_room(user_id, room_id).await?;
        perms.ensure(Permission::RoleManage)?;

        let role_before = data.role_get_many(room_id, &[role_id]).await?;
        let role_before = role_before
            .into_iter()
            .next()
            .ok_or(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)))?;

        let update_icon = json.icon.is_some();
        let icon_media = match json.icon.flatten() {
            Some(media_id) => {
                let media = data.media_select(media_id).await?;
                if !media.metadata.is_image() {
                    return Err(ApiError::from_code(ErrorCode::MediaNotAnImage).into());
                }
                Some(media)
            }
            None => None,
        };

        // Serialize link replacements under the row lock taken by role_update.
        data.role_update(room_id, role_id, json).await?;
        if update_icon {
            let mut media_linker = MediaLinker::new(user_id);
            media_linker.delete(MediaLinkType::RoleIcon { role_id, room_id });
            if let Some(media) = &icon_media {
                media_linker
                    .create(MediaLinkType::RoleIcon { role_id, room_id })
                    .media(media);
            }
            media_linker.write(&mut *data).await?;
        }

        data.room_template_mark_dirty(room_id).await?;
        let role = data.role_get_many(room_id, &[role_id]).await?;
        let role = role
            .into_iter()
            .next()
            .ok_or(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)))?;
        data.commit().await?;

        let changes = Changes::new()
            .change("name", &role_before.name, &role.name)
            .change("description", &role_before.description, &role.description)
            .change("icon", &role_before.icon, &role.icon)
            .change("allow", &role_before.allow, &role.allow)
            .change("deny", &role_before.deny, &role.deny)
            .change(
                "is_self_applicable",
                &role_before.is_self_applicable,
                &role.is_self_applicable,
            )
            .change(
                "is_mentionable",
                &role_before.is_mentionable,
                &role.is_mentionable,
            )
            .change("hoist", &role_before.hoist, &role.hoist)
            .change("sticky", &role_before.sticky, &role.sticky)
            .build();

        auth.set_room_id(room_id);
        auth.al_push(AuditLogEntryType::RoleUpdate {
            role_id: Some(role.id),
            changes,
        });

        let msg = MessageSync::RoleUpdate { role: role.clone() };
        self.state.messaging().broadcast_room(room_id, msg).await?;

        srv.perms.invalidate_user_ranks(room_id);

        Ok(role)
    }

    pub async fn delete<A: Auth5>(
        &self,
        room_id: RoomId,
        role_id: RoleId,
        auth: &mut A,
    ) -> Result<()> {
        if role_id == SERVER_REGISTERED_ROLE_ID {
            return Err(ApiError::from_code(ErrorCode::CannotModifyDefaultRole).into());
        }
        let mut data = self.state.begin().await?;
        let srv = self.state.services();

        let user = auth.ensure_user()?;
        let user_id = user.id;
        let room = srv.rooms.get(room_id, Some(user_id)).await?;

        if room.security.require_sudo {
            auth.ensure_sudo()?;
        }
        if room.security.require_mfa {
            let user = srv.users.get(user_id, None).await?;
            let totp = data.auth_totp_get(user.id).await?;
            if !totp.map(|(_, enabled)| enabled).unwrap_or(false) {
                return Err(ApiError::from_code(ErrorCode::MfaRequired).into());
            }
        }

        let perms = srv.perms.for_room(user_id, room_id).await?;
        perms.ensure(Permission::RoleManage)?;

        let roles = data.role_get_many(room_id, &[role_id]).await?;
        let role = roles
            .into_iter()
            .next()
            .ok_or(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)))?;

        data.role_delete(room_id, role_id).await?;
        MediaLinker::new(user_id)
            .delete(MediaLinkType::RoleIcon { role_id, room_id })
            .write(&mut *data)
            .await?;

        data.room_template_mark_dirty(room_id).await?;
        data.commit().await?;

        let changes = Changes::new()
            .remove("name", &role.name)
            .remove("description", &role.description)
            .remove("icon", &role.icon)
            .remove("allow", &role.allow)
            .remove("deny", &role.deny)
            .build();

        auth.set_room_id(room_id);
        auth.al_push(AuditLogEntryType::RoleDelete { role_id, changes });

        let msg = MessageSync::RoleDelete { room_id, role_id };
        self.state.messaging().broadcast_room(room_id, msg).await?;

        srv.perms.invalidate_user_ranks(room_id);

        Ok(())
    }

    pub async fn reorder(&self, room_id: RoomId, auth: &Auth, reorder: RoleReorder) -> Result<()> {
        let mut data = self.state.begin().await?;
        let srv = self.state.services();

        let user_id = auth.user_id().ok_or(Error::UnauthSession)?;
        let perms = srv.perms.for_room(user_id, room_id).await?;
        perms.ensure(Permission::RoleManage)?;

        data.role_reorder(room_id, reorder).await?;
        data.room_template_mark_dirty(room_id).await?;
        data.commit().await?;
        srv.perms.invalidate_user_ranks(room_id);

        Ok(())
    }

    pub async fn member_update(
        &self,
        room_id: RoomId,
        role_id: RoleId,
        apply_user_ids: &[UserId],
        remove_user_ids: &[UserId],
        auth: &Auth,
    ) -> Result<()> {
        if role_id == SERVER_REGISTERED_ROLE_ID {
            return Err(ApiError::from_code(ErrorCode::CannotModifyDefaultRole).into());
        }
        let mut data = self.state.begin().await?;
        let srv = self.state.services();

        let user_id = auth.user_id().ok_or(Error::UnauthSession)?;
        let perms = srv.perms.for_room(user_id, room_id).await?;
        perms.ensure(Permission::RoleManage)?;

        data.role_member_bulk_edit(room_id, role_id, apply_user_ids, remove_user_ids)
            .await?;
        data.commit().await?;
        srv.perms.invalidate_user_ranks(room_id);

        Ok(())
    }

    pub async fn list(&self, room_id: RoomId) -> Result<Vec<Role>> {
        let snapshot = self
            .state
            .services()
            .rooms
            .load_snapshot(room_id, false)
            .await?;
        snapshot
            .get_roles()
            .ok_or_else(|| Error::ApiError(ApiError::from_code(ErrorCode::UnknownRoom)))
    }

    pub async fn member_list(
        &self,
        _room_id: RoomId,
        role_id: RoleId,
        pagination: PaginationQuery<UserId>,
    ) -> Result<PaginationResponse<RoomMember>> {
        self.state
            .begin_read()
            .await?
            .role_member_list(role_id, pagination)
            .await
    }
}
