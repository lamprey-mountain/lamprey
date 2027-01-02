use axum::Json;
use axum::response::IntoResponse;
use common::v1::routes;
use common::v1::types::application::Scope;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::misc::InviteCodeReq;
use common::v1::types::util::{Changes, Time};
use common::v1::types::{
    AuditLogEntryType, ChannelType, Invite, InviteTarget, InviteTargetId, InviteWithMetadata,
    MessageSync, PaginationResponse, Permission, RelationshipPatch, RelationshipType,
    RoomMemberOrigin, RoomMemberPut, SERVER_ROOM_ID,
};
use http::StatusCode;
use lamprey_backend_services::services::{automod::AutomodContext, invites::generate_code};
use serde::Serialize;

use crate::{prelude::*, util::MethodExt};
use lamprey_backend_core::types::permission::{CheckPermissions, Permissions2};

#[derive(Serialize)]
#[serde(untagged)]
enum InviteWithPotentialMetadata {
    Invite(Invite),
    InviteWithMetadata(InviteWithMetadata),
}

/// Invite delete
async fn invite_delete(request: Req<routes::invite_delete::Endpoint>) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let invite = d
        .invite_get(req.invite_code.clone())
        .await
        .cast_internal()?;
    let (has_perm, id_target) = match &invite.invite.target {
        InviteTarget::Room {
            room,
            channel,
            roles,
        } => {
            let has_perm = srv
                .perms
                .for_room3(Some(actor_id), room.id)
                .await
                .cast_internal()?
                .ensure_view()?
                .needs(Permission::InviteManage)
                .check()
                .is_ok();
            (
                has_perm,
                InviteTargetId::Room {
                    room_id: room.id,
                    channel_id: channel.as_ref().map(|t| t.id),
                    role_ids: roles.iter().map(|r| r.id).collect(),
                },
            )
        }
        InviteTarget::Gdm { channel } => {
            let has_perm = srv
                .perms
                .for_channel3(Some(actor_id), channel.id)
                .await
                .cast_internal()?
                .ensure_view()?
                .needs(Permission::InviteManage)
                .check()
                .is_ok();
            (
                has_perm,
                InviteTargetId::Gdm {
                    channel_id: channel.id,
                },
            )
        }
        InviteTarget::Server => {
            let has_perm = srv
                .perms
                .for_room3(Some(actor_id), SERVER_ROOM_ID)
                .await
                .cast_internal()?
                .ensure_view()?
                .needs(Permission::InviteManage)
                .check()
                .is_ok();
            (has_perm, InviteTargetId::Server)
        }
        InviteTarget::User { user } => (false, InviteTargetId::User { user_id: user.id }),
    };
    let can_delete = actor_id == invite.invite.creator_id || has_perm;
    if !can_delete {
        return Err(ApiError::from_code(ErrorCode::MissingPermissions).into());
    }
    let mut d = globals.begin().await.cast_internal()?;
    d.invite_delete(req.invite_code.clone())
        .await
        .cast_internal()?;
    d.commit().await.cast_internal()?;
    let room_id = match id_target {
        InviteTargetId::Room { room_id, .. } => Some(room_id),
        InviteTargetId::Gdm { .. } => None,
        InviteTargetId::Server => Some(SERVER_ROOM_ID),
        InviteTargetId::User { user_id } => Some((*user_id).into()),
    };
    if let Some(room_id) = room_id {
        let role_ids = match &invite.invite.target {
            InviteTarget::Room { roles, .. } => {
                Some(roles.iter().map(|r| r.id).collect::<Vec<_>>())
            }
            _ => None,
        };

        audit
            .push(
                room_id,
                AuditLogEntryType::InviteDelete {
                    code: req.invite_code.clone(),
                    changes: Changes::new()
                        .remove("description", &invite.invite.description)
                        .remove("role_ids", &role_ids)
                        .build(),
                },
            )
            .success();
    }
    match id_target {
        InviteTargetId::Room { room_id, .. } => {
            globals
                .messaging()
                .broadcast_room(
                    room_id,
                    MessageSync::InviteDelete {
                        code: req.invite_code,
                        target: id_target,
                        creator_id: invite.invite.creator_id,
                    },
                )
                .await
                .cast_internal()?;
        }
        InviteTargetId::Gdm { channel_id } => {
            globals
                .messaging()
                .broadcast_channel(
                    channel_id,
                    MessageSync::InviteDelete {
                        code: req.invite_code,
                        target: id_target,
                        creator_id: invite.invite.creator_id,
                    },
                )
                .await
                .cast_internal()?;
        }
        InviteTargetId::Server => {
            globals
                .messaging()
                .broadcast_room(
                    SERVER_ROOM_ID,
                    MessageSync::InviteDelete {
                        code: req.invite_code,
                        target: id_target,
                        creator_id: invite.invite.creator_id,
                    },
                )
                .await
                .cast_internal()?;
        }
        InviteTargetId::User { .. } => {
            globals
                .messaging()
                .broadcast_global(MessageSync::InviteDelete {
                    code: req.invite_code,
                    target: id_target,
                    creator_id: invite.invite.creator_id,
                })
                .await
                .cast_internal()?;
        }
    };
    Ok(StatusCode::NO_CONTENT)
}

/// Invite room delete all
///
/// Delete all invites that go to a room
async fn invite_room_delete_all(
    request: Req<routes::invite_room_delete_all::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut perms: Permissions2<CheckPermissions> = srv
        .perms
        .for_room3(Some(actor_id), req.room_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    perms.needs(Permission::InviteManage);
    perms.check()?;

    let mut d = globals.begin().await.cast_internal()?;
    let deleted = d.invite_delete_room(req.room_id).await.cast_internal()?;
    d.commit().await.cast_internal()?;
    let target = InviteTargetId::Room {
        room_id: req.room_id,
        channel_id: None,
        role_ids: vec![],
    };
    let codes = deleted.iter().map(|i| i.code.clone()).collect();

    audit
        .push(
            req.room_id,
            AuditLogEntryType::InviteDeleteBulk {
                target: target.clone(),
                invites: deleted,
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_room(req.room_id, MessageSync::InviteDeleteBulk { target, codes })
        .await
        .cast_internal()?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite channel delete all
///
/// Delete all invites that go to a channel
async fn invite_channel_delete_all(
    request: Req<routes::invite_channel_delete_all::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let channel = d.channel_get(req.channel_id).await.cast_internal()?;

    let room_id = if channel.ty == ChannelType::Gdm {
        let mut perms: Permissions2<CheckPermissions> = srv
            .perms
            .for_channel3(Some(actor_id), channel.id)
            .await
            .cast_internal()?
            .ensure_view()?;
        perms.needs(Permission::InviteManage);
        perms.check()?;
        None
    } else if let Some(room_id) = channel.room_id {
        let mut perms: Permissions2<CheckPermissions> = srv
            .perms
            .for_room3(Some(actor_id), room_id)
            .await
            .cast_internal()?
            .ensure_view()?;
        perms.needs(Permission::InviteManage);
        perms.check()?;
        Some(room_id)
    } else {
        return Err(ApiError::from_code(ErrorCode::ChannelNotInRoomOrGdm).into());
    };

    let mut d = globals.begin().await.cast_internal()?;
    let deleted = d
        .invite_delete_channel(req.channel_id)
        .await
        .cast_internal()?;
    d.commit().await.cast_internal()?;
    let target = if channel.ty == ChannelType::Gdm {
        InviteTargetId::Gdm {
            channel_id: req.channel_id,
        }
    } else {
        InviteTargetId::Room {
            room_id: room_id.expect("channel is in a room"),
            channel_id: Some(req.channel_id),
            role_ids: vec![],
        }
    };
    let codes = deleted.iter().map(|i| i.code.clone()).collect();

    if let Some(room_id) = room_id {
        audit
            .push(
                room_id,
                AuditLogEntryType::InviteDeleteBulk {
                    target: target.clone(),
                    invites: deleted,
                },
            )
            .success();
    }

    globals
        .messaging()
        .broadcast_channel(
            req.channel_id,
            MessageSync::InviteDeleteBulk { target, codes },
        )
        .await
        .cast_internal()?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite user delete all
///
/// Delete all invites that go to a user
async fn invite_user_delete_all(
    request: Req<routes::invite_user_delete_all::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let target_user_id = req.user_id.unwrap_or(actor_id);

    if actor_id != target_user_id {
        return Err(ApiError::from_code(ErrorCode::UnknownUser).into());
    }

    let mut d = globals.begin().await.cast_internal()?;
    let deleted = d.invite_delete_user(target_user_id).await.cast_internal()?;
    d.commit().await.cast_internal()?;
    let target = InviteTargetId::User {
        user_id: target_user_id,
    };
    let codes = deleted.iter().map(|i| i.code.clone()).collect();

    audit
        .push(
            target_user_id.into_inner().into(),
            AuditLogEntryType::InviteDeleteBulk {
                target: target.clone(),
                invites: deleted,
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_global(MessageSync::InviteDeleteBulk { target, codes })
        .await
        .cast_internal()?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite resolve
async fn invite_resolve(
    request: Req<routes::invite_resolve::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let viewer = request.identity().user_id();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;

    let invite_code = match req.invite_code {
        InviteCodeReq::Local(c) => c,
        _ => return Err(Error::Unimplemented),
    };
    let invite = d.invite_get(invite_code).await.cast_internal()?;

    // invite creators can view their own invites
    if viewer == Some(invite.invite.creator_id) {
        return Ok(Json(invite).into_response());
    }

    // check if metadata should be stripped
    let should_strip = match &invite.invite.target {
        InviteTarget::Room { room, .. } => srv
            .perms
            .for_room3(viewer, room.id)
            .await
            .cast_internal()?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::Gdm { channel } => srv
            .perms
            .for_channel3(viewer, channel.id)
            .await
            .cast_internal()?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::Server => srv
            .perms
            .for_room3(viewer, SERVER_ROOM_ID)
            .await
            .cast_internal()?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::User { user } => viewer != Some(user.id),
    };

    if should_strip {
        Ok(Json(invite.strip_metadata()).into_response())
    } else {
        Ok(Json(invite).into_response())
    }
}

/// Invite use
///
/// - A room invite will add the user to the room
/// - A thread invite will currently do the same thing as a room invite
/// - A server invite will upgrade the user to a full account
///
/// using a server invite may require the guest to first
///
/// - solve an antispam challenge, such as a captcha
/// - add an authentication method, such as (email && password) || oauth
async fn invite_use(request: Req<routes::invite_use::Endpoint>) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let actor = actor.clone();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;

    let invite_code = match req.invite_code {
        InviteCodeReq::Local(c) => c,
        _ => return Err(Error::Unimplemented),
    };
    let invite = d.invite_get(invite_code.clone()).await.cast_internal()?;
    if invite.is_dead() {
        return Err(ApiError::from_code(ErrorCode::UnknownInvite).into());
    }
    match &invite.invite.target {
        InviteTarget::Room { room, roles, .. } => {
            let mut perms: Permissions2<CheckPermissions> = srv
                .perms
                .for_room3(Some(actor_id), SERVER_ROOM_ID)
                .await
                .cast_internal()?
                .ensure_view()?;
            perms.needs(Permission::RoomJoin);
            perms.check()?;

            if let Ok(ban) = d.room_ban_get(room.id, actor_id).await {
                if let Some(expires_at) = ban.expires_at {
                    if expires_at > Time::now_utc() {
                        return Err(ApiError::from_code(ErrorCode::YouAreBanned).into());
                    }
                } else {
                    return Err(ApiError::from_code(ErrorCode::YouAreBanned).into());
                }
            }

            if let Some(paused_until) = room.invites_paused_until {
                if Time::now_utc() < paused_until {
                    return Err(ApiError::from_code(ErrorCode::InvitesPaused).into());
                }
            }

            let origin = RoomMemberOrigin::Invite {
                code: invite.invite.code,
                inviter: invite.invite.creator_id,
            };
            // Check if user is already a member (for determining broadcast type)
            let was_member = d.room_member_get(room.id, actor_id).await.is_ok();
            // Always update membership to Join (handles both new joins and rejoining after leave)
            let mut d = globals.begin().await.cast_internal()?;
            d.room_member_put(room.id, actor_id, Some(origin), RoomMemberPut::default())
                .await
                .cast_internal()?;

            for role in roles {
                d.role_member_put(room.id, actor_id, role.id)
                    .await
                    .cast_internal()?;
            }

            let mut member = d.room_member_get(room.id, actor_id).await.cast_internal()?;

            // scan member with automod
            let automod = srv.automod.load(room.id).await.cast_internal()?;
            let automod_ctx = AutomodContext::new(room.id, actor_id);
            let scan = automod
                .scan(&(&member, &actor), &automod_ctx)
                .await
                .cast_internal()?;

            let has_block_action = scan.should_block();

            if has_block_action {
                d.room_member_set_quarantined(room.id, actor_id, true)
                    .await
                    .cast_internal()?;
            } else if member.quarantined {
                d.room_member_set_quarantined(room.id, actor_id, false)
                    .await
                    .cast_internal()?;
            }

            if has_block_action || (!has_block_action && member.quarantined) {
                member = d.room_member_get(room.id, actor_id).await.cast_internal()?;
            }

            d.invite_incr_use(invite_code).await.cast_internal()?;
            d.commit().await.cast_internal()?;
            srv.perms.invalidate_room(actor_id, room.id).await;
            srv.perms.invalidate_is_mutual(actor_id);
            let room_id = room.id;
            if !was_member {
                // FIXME: don't send RoomCreate to *everyone* when someone joins, just the joining user
                globals
                    .messaging()
                    .broadcast_room(room_id, MessageSync::RoomCreate { room: room.clone() })
                    .await
                    .cast_internal()?;
                let user = srv.users.get(member.user_id, None).await.cast_internal()?;
                globals
                    .messaging()
                    .broadcast_room(
                        room_id,
                        MessageSync::RoomMemberCreate {
                            member: member.clone(),
                            user,
                        },
                    )
                    .await
                    .cast_internal()?;
            } else {
                let user = srv.users.get(member.user_id, None).await.cast_internal()?;
                globals
                    .messaging()
                    .broadcast_room(
                        room_id,
                        MessageSync::RoomMemberUpdate {
                            member: member.clone(),
                            user,
                        },
                    )
                    .await
                    .cast_internal()?;
            }

            // send the joining user the room's channels, roles, threads, etc.
            srv.cache
                .send_room_join(room_id, actor_id, Some(member))
                .await
                .cast_internal()?;
        }
        InviteTarget::Gdm { channel } => {
            if !channel.invitable && Some(invite.invite.creator_id) != channel.owner_id {
                return Err(ApiError::with_message(
                    ErrorCode::NotThreadOwner,
                    "Only the gdm owner can invite people!".to_owned(),
                )
                .into());
            }

            let mut perms: Permissions2<CheckPermissions> = srv
                .perms
                .for_room3(Some(actor_id), SERVER_ROOM_ID)
                .await
                .cast_internal()?
                .ensure_view()?;
            perms.needs(Permission::RoomJoin);
            perms.check()?;

            let is_joining = d.thread_member_get(channel.id, actor_id).await.is_err();
            let mut d = globals.begin().await.cast_internal()?;
            d.thread_member_put(channel.id, actor_id, Default::default())
                .await
                .cast_internal()?;
            let unhidden = d
                .dm_set_hidden(actor_id, channel.id, false)
                .await
                .cast_internal()?;
            let member = d
                .thread_member_get(channel.id, actor_id)
                .await
                .cast_internal()?;
            d.invite_incr_use(invite_code).await.cast_internal()?;
            d.commit().await.cast_internal()?;
            srv.channels.invalidate(channel.id).await;
            if unhidden || is_joining {
                let chan = srv
                    .channels
                    .get(channel.id, Some(actor_id))
                    .await
                    .cast_internal()?;
                globals
                    .messaging()
                    .broadcast_user(
                        actor_id,
                        MessageSync::ChannelCreate {
                            channel: Box::new(chan),
                        },
                    )
                    .await
                    .cast_internal()?;
            }
            globals
                .messaging()
                .broadcast_channel(
                    channel.id,
                    MessageSync::ThreadMemberUpsert {
                        room_id: channel.room_id,
                        thread_id: channel.id,
                        added: vec![member],
                        removed: vec![],
                    },
                )
                .await
                .cast_internal()?;
        }
        InviteTarget::Server => {
            let user = srv.users.get(actor_id, None).await.cast_internal()?;
            if user.registered_at.is_some() {
                return Err(ApiError::from_code(ErrorCode::UserIsNotAGuestAccount).into());
            }
            let auth_state = srv.auth.get_state(user.id).await.cast_internal()?;
            if !auth_state.can_login() {
                // make sure to prevent people from creating accounts they can't log into
                return Err(ApiError::from_code(ErrorCode::AddAuthMethodFirst).into());
            }
            let mut d = globals.begin().await.cast_internal()?;
            if !d
                .user_register(user.id, Time::now_utc(), Some(invite.invite.code.0))
                .await
                .cast_internal()?
            {
                d.rollback().await.cast_internal()?;
                return Err(ApiError::from_code(ErrorCode::UserIsNotAGuestAccount).into());
            }
            d.room_member_put(SERVER_ROOM_ID, user.id, None, RoomMemberPut::default())
                .await
                .cast_internal()?;
            d.invite_incr_use(invite_code).await.cast_internal()?;
            d.commit().await.cast_internal()?;
            srv.users.invalidate(user.id).await;
            srv.perms.invalidate_room(user.id, SERVER_ROOM_ID).await;
            let updated_user = srv.users.get(user.id, None).await.cast_internal()?;
            audit
                .push(
                    SERVER_ROOM_ID,
                    AuditLogEntryType::UserRegistered { user_id: user.id },
                )
                .success();
            globals
                .messaging()
                .broadcast_global(MessageSync::UserUpdate { user: updated_user })
                .await
                .cast_internal()?;
        }
        InviteTarget::User { user } => {
            let mut d = globals.begin().await.cast_internal()?;
            d.user_relationship_edit(
                actor_id,
                user.id,
                RelationshipPatch {
                    ignore: None,
                    relation: Some(Some(RelationshipType::Friend)),
                },
            )
            .await
            .cast_internal()?;
            d.user_relationship_edit(
                user.id,
                actor_id,
                RelationshipPatch {
                    ignore: None,
                    relation: Some(Some(RelationshipType::Friend)),
                },
            )
            .await
            .cast_internal()?;

            let outgoing = d
                .user_relationship_get(actor_id, user.id)
                .await
                .cast_internal()?;
            let incoming = d
                .user_relationship_get(user.id, actor_id)
                .await
                .cast_internal()?;
            d.invite_incr_use(invite_code).await.cast_internal()?;
            d.commit().await.cast_internal()?;
            for (user_id, target_user_id, relationship) in
                [(actor_id, user.id, outgoing), (user.id, actor_id, incoming)]
            {
                if let Some(relationship) = relationship {
                    globals
                        .messaging()
                        .broadcast_global(MessageSync::RelationshipUpsert {
                            user_id,
                            target_user_id,
                            relationship,
                        })
                        .await
                        .cast_internal()?;
                }
            }

            // TODO: should i append to user audit logs here?
        }
    }

    // TODO: send welcome message to gdm
    let room_id = match &invite.invite.target {
        InviteTarget::Room { room, .. } => room.id,
        InviteTarget::Gdm { .. } => return Ok(StatusCode::NO_CONTENT),
        InviteTarget::Server => SERVER_ROOM_ID,
        InviteTarget::User { .. } => return Ok(StatusCode::NO_CONTENT),
    };
    srv.rooms
        .send_welcome_message(room_id, actor_id)
        .await
        .cast_internal()?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite room create
///
/// Create an invite that goes to a room
async fn invite_room_create(
    request: Req<routes::invite_room_create::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let mut perms: Permissions2<CheckPermissions> = srv
        .perms
        .for_room3(Some(actor_id), req.room_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    perms.needs(Permission::InviteCreate);
    perms.check()?;

    if req.room_id == SERVER_ROOM_ID {
        return Err(ApiError::from_code(ErrorCode::CannotCreateInviteForServerRoom).into());
    }

    if let Some(role_ids) = &req.invite.role_ids {
        if !role_ids.is_empty() {
            perms.needs(Permission::RoleApply);
            perms.check()?;
            let rank = srv
                .perms
                .get_user_rank(req.room_id, actor_id)
                .await
                .cast_internal()?;
            let room = srv.rooms.get(req.room_id, None).await.cast_internal()?;
            let roles = d
                .role_get_many(req.room_id, role_ids)
                .await
                .cast_internal()?;
            if roles.len() != role_ids.len() {
                return Err(ApiError::from_code(ErrorCode::UnknownRole).into());
            }
            for role in roles {
                if rank <= role.position && room.owner_id != Some(actor_id) {
                    return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                }
            }
        }
    }

    let code = generate_code();
    let mut d = globals.begin().await.cast_internal()?;
    d.invite_insert_room(
        req.room_id,
        actor_id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
        req.invite.role_ids.as_deref().unwrap_or_default(),
    )
    .await
    .cast_internal()?;
    let invite = d.invite_get(code).await.cast_internal()?;
    d.commit().await.cast_internal()?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .add("role_ids", &req.invite.role_ids)
        .build();

    audit
        .push(req.room_id, AuditLogEntryType::InviteCreate { changes })
        .success();

    globals
        .messaging()
        .broadcast_room(
            req.room_id,
            MessageSync::InviteCreate {
                invite: Box::new(invite.clone()),
            },
        )
        .await
        .cast_internal()?;
    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite room list
///
/// List invites that go to a room
async fn invite_room_list(
    request: Req<routes::invite_room_list::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let has_manage = srv
        .perms
        .for_room3(Some(actor_id), req.room_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::InviteManage)
        .check()
        .is_ok();

    let res = d
        .invite_list_room(req.room_id, req.pagination)
        .await
        .cast_internal()?;
    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != actor_id && !has_manage {
                InviteWithPotentialMetadata::Invite(i.strip_metadata())
            } else {
                InviteWithPotentialMetadata::InviteWithMetadata(i)
            }
        })
        .collect();
    let cursor = items.last().map(|i| match i {
        InviteWithPotentialMetadata::Invite(invite) => invite.code.0.clone(),
        InviteWithPotentialMetadata::InviteWithMetadata(invite_with_metadata) => {
            invite_with_metadata.invite.code.0.clone()
        }
    });
    let res = PaginationResponse {
        items,
        total: res.total,
        has_more: res.has_more,
        cursor,
    };
    Ok(Json(res))
}

/// Invite channel create
///
/// Create an invite that goes to a channel
async fn invite_channel_create(
    request: Req<routes::invite_channel_create::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let channel = d.channel_get(req.channel_id).await.cast_internal()?;

    let room_id = if channel.ty == ChannelType::Gdm {
        if !channel.invitable && channel.owner_id != Some(actor_id) {
            return Err(ApiError::from_code(ErrorCode::NotThreadOwner).into());
        }
        None
    } else if let Some(room_id) = channel.room_id {
        let mut perms: Permissions2<CheckPermissions> = srv
            .perms
            .for_room3(Some(actor_id), room_id)
            .await
            .cast_internal()?
            .ensure_view()?;
        perms.needs(Permission::InviteCreate);
        perms.check()?;
        Some(room_id)
    } else {
        return Err(ApiError::from_code(ErrorCode::ChannelNotInRoomOrGdm).into());
    };

    let code = generate_code();

    if let Some(role_ids) = &req.invite.role_ids {
        if !role_ids.is_empty() {
            if let Some(room_id) = room_id {
                let mut perms: Permissions2<CheckPermissions> = srv
                    .perms
                    .for_room3(Some(actor_id), room_id)
                    .await
                    .cast_internal()?
                    .ensure_view()?;
                perms.needs(Permission::RoleApply);
                perms.check()?;
                let rank = srv
                    .perms
                    .get_user_rank(room_id, actor_id)
                    .await
                    .cast_internal()?;
                let room = srv.rooms.get(room_id, None).await.cast_internal()?;
                let roles = d.role_get_many(room_id, role_ids).await.cast_internal()?;
                if roles.len() != role_ids.len() {
                    return Err(ApiError::from_code(ErrorCode::UnknownRole).into());
                }
                for role in roles {
                    if rank <= role.position && room.owner_id != Some(actor_id) {
                        return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                    }
                }
            } else {
                return Err(ApiError::from_code(ErrorCode::CannotAddRolesToInvite).into());
            }
        }
    }

    let mut d = globals.begin().await.cast_internal()?;
    d.invite_insert_channel(
        req.channel_id,
        actor_id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
        req.invite.role_ids.as_deref().unwrap_or_default(),
    )
    .await
    .cast_internal()?;
    let invite = d.invite_get(code).await.cast_internal()?;
    d.commit().await.cast_internal()?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .add("role_ids", &req.invite.role_ids)
        .build();

    if let Some(room_id) = room_id {
        audit
            .push(room_id, AuditLogEntryType::InviteCreate { changes })
            .success();
    }

    globals
        .messaging()
        .broadcast_channel(
            req.channel_id,
            MessageSync::InviteCreate {
                invite: Box::new(invite.clone()),
            },
        )
        .await
        .cast_internal()?;
    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite channel list
///
/// List invites that go to a channel
async fn invite_channel_list(
    request: Req<routes::invite_channel_list::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let channel = d.channel_get(req.channel_id).await.cast_internal()?;

    let has_perm = if channel.ty == ChannelType::Gdm {
        true
    } else if let Some(room_id) = channel.room_id {
        srv.perms
            .for_room3(Some(actor_id), room_id)
            .await
            .cast_internal()?
            .ensure_view()?
            .needs(Permission::InviteManage)
            .check()
            .is_ok()
    } else {
        return Err(ApiError::from_code(ErrorCode::ChannelNotInRoomOrGdm).into());
    };

    let res = d
        .invite_list_channel(req.channel_id, req.pagination)
        .await
        .cast_internal()?;
    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != actor_id && !has_perm {
                InviteWithPotentialMetadata::Invite(i.strip_metadata())
            } else {
                InviteWithPotentialMetadata::InviteWithMetadata(i)
            }
        })
        .collect();
    let cursor = items.last().map(|i| match i {
        InviteWithPotentialMetadata::Invite(invite) => invite.code.0.clone(),
        InviteWithPotentialMetadata::InviteWithMetadata(invite_with_metadata) => {
            invite_with_metadata.invite.code.0.clone()
        }
    });
    let res = PaginationResponse {
        items,
        total: res.total,
        has_more: res.has_more,
        cursor,
    };
    Ok(Json(res))
}

/// Invite patch
///
/// Edit an invite
async fn invite_update(request: Req<routes::invite_update::Endpoint>) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;
    let start_invite = d
        .invite_get(req.invite_code.clone())
        .await
        .cast_internal()?;

    let (has_perm, _id_target) = match &start_invite.invite.target {
        InviteTarget::Room {
            room,
            channel,
            roles,
        } => {
            let perms = srv
                .perms
                .for_room3(Some(actor_id), room.id)
                .await
                .cast_internal()?;
            let has_perm = perms.has(Permission::InviteManage);
            (
                has_perm,
                InviteTargetId::Room {
                    room_id: room.id,
                    channel_id: channel.as_ref().map(|t| t.id),
                    role_ids: roles.iter().map(|r| r.id).collect(),
                },
            )
        }
        InviteTarget::Gdm { channel } => {
            let perms = srv
                .perms
                .for_channel3(Some(actor_id), channel.id)
                .await
                .cast_internal()?;
            let has_perm = perms.has(Permission::InviteManage);
            (
                has_perm,
                InviteTargetId::Gdm {
                    channel_id: channel.id,
                },
            )
        }
        InviteTarget::Server => {
            let perms = srv
                .perms
                .for_room3(Some(actor_id), SERVER_ROOM_ID)
                .await
                .cast_internal()?;
            let has_perm = perms.has(Permission::InviteManage);
            (has_perm, InviteTargetId::Server)
        }
        InviteTarget::User { user } => (
            actor_id == start_invite.invite.creator_id,
            InviteTargetId::User { user_id: user.id },
        ),
    };

    let can_patch = actor_id == start_invite.invite.creator_id || has_perm;
    if !can_patch {
        return Err(ApiError::from_code(ErrorCode::MissingPermissions).into());
    }

    if let Some(role_ids) = &req.patch.role_ids {
        if !role_ids.is_empty() {
            let room_id = match &start_invite.invite.target {
                InviteTarget::Room { room, .. } => Some(room.id),
                _ => None,
            };
            if let Some(room_id) = room_id {
                let mut perms: Permissions2<CheckPermissions> = srv
                    .perms
                    .for_room3(Some(actor_id), room_id)
                    .await
                    .cast_internal()?
                    .ensure_view()?;
                perms.needs(Permission::RoleApply);
                perms.check()?;
                let rank = srv
                    .perms
                    .get_user_rank(room_id, actor_id)
                    .await
                    .cast_internal()?;
                let room = srv.rooms.get(room_id, None).await.cast_internal()?;
                let roles = d.role_get_many(room_id, role_ids).await.cast_internal()?;
                if roles.len() != role_ids.len() {
                    return Err(ApiError::from_code(ErrorCode::UnknownRole).into());
                }
                for role in roles {
                    if rank <= role.position && room.owner_id != Some(actor_id) {
                        return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                    }
                }
            } else {
                return Err(ApiError::from_code(ErrorCode::CannotAddRolesToInvite).into());
            }
        }
    }

    let mut d = globals.begin().await.cast_internal()?;
    let updated_invite = d
        .invite_update(req.invite_code.clone(), req.patch)
        .await
        .cast_internal()?;
    d.commit().await.cast_internal()?;

    let start_role_ids: Option<Vec<_>> = match &start_invite.invite.target {
        InviteTarget::Room { roles, .. } => Some(roles.iter().map(|r| r.id).collect()),
        _ => None,
    };

    let updated_role_ids = match &updated_invite.invite.target {
        InviteTarget::Room { roles, .. } => Some(roles.iter().map(|r| r.id).collect()),
        _ => None,
    };

    let changes = Changes::new()
        .change(
            "description",
            &start_invite.invite.description,
            &updated_invite.invite.description,
        )
        .change(
            "expires_at",
            &start_invite.invite.expires_at,
            &updated_invite.invite.expires_at,
        )
        .change("max_uses", &start_invite.max_uses, &updated_invite.max_uses)
        .change("role_ids", &start_role_ids, &updated_role_ids)
        .build();

    let room_id = match &updated_invite.invite.target {
        InviteTarget::Room { room, .. } => Some(room.id),
        InviteTarget::Gdm { .. } => None,
        InviteTarget::Server => Some(SERVER_ROOM_ID),
        InviteTarget::User { user } => Some((*user.id).into()),
    };
    if let Some(room_id) = room_id {
        audit
            .push(room_id, AuditLogEntryType::InviteUpdate { changes })
            .success();
    }

    globals
        .messaging()
        .broadcast_global(MessageSync::InviteUpdate {
            invite: Box::new(updated_invite.clone()),
        })
        .await
        .cast_internal()?;

    Ok((StatusCode::OK, Json(updated_invite)))
}

/// Invite server create
///
/// Create an invite that allows registration on a server.
async fn invite_server_create(
    request: Req<routes::invite_server_create::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();

    let mut perms: Permissions2<CheckPermissions> = srv
        .perms
        .for_room3(Some(actor_id), SERVER_ROOM_ID)
        .await
        .cast_internal()?
        .ensure_view()?;
    perms.needs(Permission::InviteCreate);
    perms.check()?;

    let code = generate_code();
    let mut d = globals.begin().await.cast_internal()?;
    d.invite_insert_server(
        actor_id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
    )
    .await
    .cast_internal()?;
    let invite = d.invite_get(code).await.cast_internal()?;
    d.commit().await.cast_internal()?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .build();

    audit
        .push(SERVER_ROOM_ID, AuditLogEntryType::InviteCreate { changes })
        .success();

    globals
        .messaging()
        .broadcast_room(
            SERVER_ROOM_ID,
            MessageSync::InviteCreate {
                invite: Box::new(invite.clone()),
            },
        )
        .await
        .cast_internal()?;

    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite server list
///
/// List invites that allow registration on a server
async fn invite_server_list(
    request: Req<routes::invite_server_list::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let srv = request.services();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let req = request.into_inner();
    let mut d = globals.begin_read().await.cast_internal()?;

    let mut server = srv
        .perms
        .for_room3(Some(actor_id), SERVER_ROOM_ID)
        .await
        .cast_internal()?
        .ensure_view()?;
    let res = if server.has(Permission::InviteManage) {
        d.invite_list_server(req.pagination).await.cast_internal()?
    } else {
        server.needs(Permission::InviteCreate);
        server.check()?;
        d.invite_list_server_by_creator(actor_id, req.pagination)
            .await
            .cast_internal()?
    };
    Ok(Json(res))
}

/// Invite user create
///
/// Creates an invite that adds this user as a friend when used
async fn invite_user_create(
    request: Req<routes::invite_user_create::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let actor = request.identity().ensure_user()?;
    actor.ensure_unsuspended()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let audit = request.audit_log();
    let req = request.into_inner();
    let target_user_id = req.user_id.unwrap_or(actor_id);

    if actor_id != target_user_id {
        return Err(ApiError::from_code(ErrorCode::UnknownUser).into());
    }

    let code = generate_code();
    let mut d = globals.begin().await.cast_internal()?;
    d.invite_insert_user(
        actor_id,
        actor_id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
    )
    .await
    .cast_internal()?;
    let invite = d.invite_get(code).await.cast_internal()?;
    d.commit().await.cast_internal()?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .build();

    audit
        .push(
            actor_id.into_inner().into(),
            AuditLogEntryType::InviteCreate { changes },
        )
        .success();

    globals
        .messaging()
        .broadcast_global(MessageSync::InviteCreate {
            invite: Box::new(invite.clone()),
        })
        .await
        .cast_internal()?;

    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite user list
async fn invite_user_list(
    request: Req<routes::invite_user_list::Endpoint>,
) -> Result<impl IntoResponse> {
    let globals = request.globals();
    let actor = request.identity().ensure_user()?;
    request.identity().ensure_scopes(&[Scope::Full])?;
    let actor_id = actor.id;
    let req = request.into_inner();
    let target_user_id = req.user_id.unwrap_or(actor_id);

    if actor_id != target_user_id {
        return Err(ApiError::from_code(ErrorCode::UnknownUser).into());
    }

    let mut d = globals.begin_read().await.cast_internal()?;
    let res = d
        .invite_list_user(target_user_id, req.pagination)
        .await
        .cast_internal()?;

    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != actor_id {
                InviteWithPotentialMetadata::Invite(i.strip_metadata())
            } else {
                InviteWithPotentialMetadata::InviteWithMetadata(i)
            }
        })
        .collect();
    let cursor = items.last().map(|i| match i {
        InviteWithPotentialMetadata::Invite(invite) => invite.code.0.clone(),
        InviteWithPotentialMetadata::InviteWithMetadata(invite_with_metadata) => {
            invite_with_metadata.invite.code.0.clone()
        }
    });
    let res = PaginationResponse {
        items,
        total: res.total,
        has_more: res.has_more,
        cursor,
    };
    Ok(Json(res))
}

// Invite responses include metadata only for authorized viewers, so keep the
// existing wire shapes rather than serializing every result as a bare Invite.
pub fn register(r: &mut Routes) {
    macro_rules! invite {
        ($name:ident) => {{
            let meta = routes::$name::Endpoint::metadata();
            r.route(meta.path, axum::routing::on(meta.method.to_filter(), $name));
            r.path(meta.path, routes::$name::Endpoint::path_item());
        }};
    }
    invite!(invite_delete);
    invite!(invite_room_delete_all);
    invite!(invite_channel_delete_all);
    invite!(invite_user_delete_all);
    invite!(invite_resolve);
    invite!(invite_use);
    invite!(invite_room_create);
    invite!(invite_room_list);
    invite!(invite_channel_create);
    invite!(invite_channel_list);
    invite!(invite_update);
    invite!(invite_server_create);
    invite!(invite_server_list);
    invite!(invite_user_create);
    invite!(invite_user_list);
}
