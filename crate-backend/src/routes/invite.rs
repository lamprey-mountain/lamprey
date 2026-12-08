use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use common::v1::routes;
use common::v1::types::application::Scope;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::misc::InviteCodeReq;
use common::v1::types::util::{Changes, Time};
use common::v1::types::{
    AuditLogEntryType, ChannelType, Invite, InviteCode, InviteTarget, InviteTargetId,
    InviteWithMetadata, MessageSync, PaginationResponse, Permission, RelationshipPatch,
    RelationshipType, RoomMemberOrigin, RoomMemberPut, SERVER_ROOM_ID,
};
use http::StatusCode;
use kerosene_services::services::automod::AutomodContext;
use lamprey_macros::handler;
use nanoid::nanoid;
use serde::Serialize;
use utoipa_axum::router::OpenApiRouter;

use crate::prelude::*;
use crate::routes::util::auth::Auth4;
use crate::{ServerState, routes2};

use super::util::Auth;
use lamprey_backend_core::types::permission::{CheckPermissions, Permissions2};

/// Invite delete
#[handler(routes::invite_delete)]
async fn invite_delete(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_delete::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let invite = d.invite_get(req.invite_code.clone()).await?;
    let (has_perm, id_target) = match &invite.invite.target {
        InviteTarget::Room {
            room,
            channel,
            roles,
        } => {
            let has_perm = s
                .services()
                .perms
                .for_room3(Some(auth.user.id), room.id)
                .await?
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
            let has_perm = s
                .services()
                .perms
                .for_channel3(Some(auth.user.id), channel.id)
                .await?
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
            let has_perm = s
                .services()
                .perms
                .for_room3(Some(auth.user.id), SERVER_ROOM_ID)
                .await?
                .ensure_view()?
                .needs(Permission::InviteManage)
                .check()
                .is_ok();
            (has_perm, InviteTargetId::Server)
        }
        InviteTarget::User { user } => (false, InviteTargetId::User { user_id: user.id }),
    };
    let can_delete = auth.user.id == invite.invite.creator_id || has_perm;
    if !can_delete {
        return Err(Error::MissingPermissions);
    }
    d.invite_delete(req.invite_code.clone()).await?;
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

        let al = auth.audit_log(room_id);
        al.commit_success(AuditLogEntryType::InviteDelete {
            code: req.invite_code.clone(),
            changes: Changes::new()
                .remove("description", &invite.invite.description)
                .remove("role_ids", &role_ids)
                .build(),
        })
        .await?;
    }
    match id_target {
        InviteTargetId::Room { room_id, .. } => {
            s.broadcast_room(
                room_id,
                auth.user.id,
                MessageSync::InviteDelete {
                    code: req.invite_code,
                    target: id_target,
                    creator_id: invite.invite.creator_id,
                },
            )
            .await?;
        }
        InviteTargetId::Gdm { channel_id } => {
            s.broadcast_channel(
                channel_id,
                auth.user.id,
                MessageSync::InviteDelete {
                    code: req.invite_code,
                    target: id_target,
                    creator_id: invite.invite.creator_id,
                },
            )
            .await?;
        }
        InviteTargetId::Server => {
            s.broadcast_room(
                SERVER_ROOM_ID,
                auth.user.id,
                MessageSync::InviteDelete {
                    code: req.invite_code,
                    target: id_target,
                    creator_id: invite.invite.creator_id,
                },
            )
            .await?;
        }
        InviteTargetId::User { .. } => {
            s.broadcast(MessageSync::InviteDelete {
                code: req.invite_code,
                target: id_target,
                creator_id: invite.invite.creator_id,
            })?;
        }
    };
    Ok(StatusCode::NO_CONTENT)
}

/// Invite room delete all
///
/// Delete all invites that go to a room
#[handler(routes::invite_room_delete_all)]
async fn invite_room_delete_all(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_room_delete_all::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let mut perms: Permissions2<CheckPermissions> = s
        .services()
        .perms
        .for_room3(Some(auth.user.id), req.room_id)
        .await?
        .ensure_view()?;
    perms.needs(Permission::InviteManage);
    perms.check()?;

    let deleted = d.invite_delete_room(req.room_id).await?;
    let target = InviteTargetId::Room {
        room_id: req.room_id,
        channel_id: None,
        role_ids: vec![],
    };
    let codes = deleted.iter().map(|i| i.code.clone()).collect();

    let al = auth.audit_log(req.room_id);
    al.commit_success(AuditLogEntryType::InviteDeleteBulk {
        target: target.clone(),
        invites: deleted,
    })
    .await?;

    s.broadcast_room(
        req.room_id,
        auth.user.id,
        MessageSync::InviteDeleteBulk { target, codes },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite channel delete all
///
/// Delete all invites that go to a channel
#[handler(routes::invite_channel_delete_all)]
async fn invite_channel_delete_all(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_channel_delete_all::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let channel = d.channel_get(req.channel_id).await?;

    let room_id = if channel.ty == ChannelType::Gdm {
        let mut perms: Permissions2<CheckPermissions> = s
            .services()
            .perms
            .for_channel3(Some(auth.user.id), channel.id)
            .await?
            .ensure_view()?;
        perms.needs(Permission::InviteManage);
        perms.check()?;
        None
    } else if let Some(room_id) = channel.room_id {
        let mut perms: Permissions2<CheckPermissions> = s
            .services()
            .perms
            .for_room3(Some(auth.user.id), room_id)
            .await?
            .ensure_view()?;
        perms.needs(Permission::InviteManage);
        perms.check()?;
        Some(room_id)
    } else {
        return Err(ApiError::from_code(ErrorCode::ChannelNotInRoomOrGdm).into());
    };

    let deleted = d.invite_delete_channel(req.channel_id).await?;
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
        let al = auth.audit_log(room_id);
        al.commit_success(AuditLogEntryType::InviteDeleteBulk {
            target: target.clone(),
            invites: deleted,
        })
        .await?;
    }

    s.broadcast_channel(
        req.channel_id,
        auth.user.id,
        MessageSync::InviteDeleteBulk { target, codes },
    )
    .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite user delete all
///
/// Delete all invites that go to a user
#[handler(routes::invite_user_delete_all)]
async fn invite_user_delete_all(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_user_delete_all::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;
    let target_user_id = req.user_id.unwrap_or(auth.user.id);

    if auth.user.id != target_user_id {
        return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownUser)));
    }

    let mut d = s.data();
    let deleted = d.invite_delete_user(target_user_id).await?;
    let target = InviteTargetId::User {
        user_id: target_user_id,
    };
    let codes = deleted.iter().map(|i| i.code.clone()).collect();

    let al = auth.audit_log(target_user_id.into_inner().into());
    al.commit_success(AuditLogEntryType::InviteDeleteBulk {
        target: target.clone(),
        invites: deleted,
    })
    .await?;

    s.broadcast(MessageSync::InviteDeleteBulk { target, codes })?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite resolve
#[handler(routes::invite_resolve)]
async fn invite_resolve(
    auth: Auth4,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_resolve::Request,
) -> Result<impl IntoResponse> {
    let mut d = s.data();
    let s = s.services();
    let invite_code = match req.invite_code {
        InviteCodeReq::Local(c) => c,
        _ => return Err(Error::Unimplemented),
    };
    let invite = d.invite_get(invite_code).await?;

    // invite creators can view their own invites
    if let Some(user) = auth.user() {
        if invite.invite.creator_id == user.id {
            return Ok(Json(invite).into_response());
        }
    }

    // check if metadata should be stripped
    let should_strip = match &invite.invite.target {
        InviteTarget::Room { room, .. } => s
            .perms
            .for_room3(auth.user_id(), room.id)
            .await?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::Gdm { channel } => s
            .perms
            .for_channel3(auth.user_id(), channel.id)
            .await?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::Server => s
            .perms
            .for_room3(auth.user_id(), SERVER_ROOM_ID)
            .await?
            .assume_visible()
            .needs(Permission::InviteManage)
            .check()
            .is_err(),
        InviteTarget::User { user } => auth.user_id() != Some(user.id),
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
#[handler(routes::invite_use)]
async fn invite_use(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_use::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let srv = s.services();
    let invite_code = match req.invite_code {
        InviteCodeReq::Local(c) => c,
        _ => return Err(Error::Unimplemented),
    };
    let invite = d.invite_get(invite_code.clone()).await?;
    if invite.is_dead() {
        return Err(Error::ApiError(ApiError::from_code(
            ErrorCode::UnknownInvite,
        )));
    }
    match &invite.invite.target {
        InviteTarget::Room { room, roles, .. } => {
            let mut perms: Permissions2<CheckPermissions> = srv
                .perms
                .for_room3(Some(auth.user.id), SERVER_ROOM_ID)
                .await?
                .ensure_view()?;
            perms.needs(Permission::RoomJoin);
            perms.check()?;

            if let Ok(ban) = d.room_ban_get(room.id, auth.user.id).await {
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
            let was_member = d.room_member_get(room.id, auth.user.id).await.is_ok();
            // Always update membership to Join (handles both new joins and rejoining after leave)
            d.room_member_put(
                room.id,
                auth.user.id,
                Some(origin),
                RoomMemberPut::default(),
            )
            .await?;

            for role in roles {
                d.role_member_put(room.id, auth.user.id, role.id).await?;
            }

            let mut member = d.room_member_get(room.id, auth.user.id).await?;

            // scan member with automod
            let automod = srv.automod.load(room.id).await?;
            let automod_ctx = AutomodContext::new(room.id, auth.user.id);
            let scan = automod.scan(&(&member, &auth.user), &automod_ctx).await;

            let has_block_action = scan.should_block();

            if has_block_action {
                d.room_member_set_quarantined(room.id, auth.user.id, true)
                    .await?;
            } else if member.quarantined {
                d.room_member_set_quarantined(room.id, auth.user.id, false)
                    .await?;
            }

            if has_block_action || (!has_block_action && member.quarantined) {
                member = d.room_member_get(room.id, auth.user.id).await?;
            }

            srv.perms.invalidate_room(auth.user.id, room.id).await;
            srv.perms.invalidate_is_mutual(auth.user.id);
            let room_id = room.id;
            if !was_member {
                // FIXME: don't send RoomCreate to *everyone* when someone joins, just the joining user
                s.broadcast_room(
                    room_id,
                    auth.user.id,
                    MessageSync::RoomCreate { room: room.clone() },
                )
                .await?;
                let user = srv.users.get(member.user_id, None).await?;
                s.broadcast_room(
                    room_id,
                    auth.user.id,
                    MessageSync::RoomMemberCreate {
                        member: member.clone(),
                        user,
                    },
                )
                .await?;
            } else {
                let user = srv.users.get(member.user_id, None).await?;
                s.broadcast_room(
                    room_id,
                    auth.user.id,
                    MessageSync::RoomMemberUpdate {
                        member: member.clone(),
                        user,
                    },
                )
                .await?;
            }

            // send the joining user the room's channels, roles, threads, etc.
            srv.cache
                .send_room_join(room_id, auth.user.id, Some(member))
                .await?;
        }
        InviteTarget::Gdm { channel } => {
            let mut perms: Permissions2<CheckPermissions> = srv
                .perms
                .for_room3(Some(auth.user.id), SERVER_ROOM_ID)
                .await?
                .ensure_view()?;
            perms.needs(Permission::RoomJoin);
            perms.check()?;

            let is_joining = d.thread_member_get(channel.id, auth.user.id).await.is_err();
            d.thread_member_put(channel.id, auth.user.id, Default::default())
                .await?;
            let unhidden = d.dm_set_hidden(auth.user.id, channel.id, false).await?;
            let member = d.thread_member_get(channel.id, auth.user.id).await?;
            srv.channels.invalidate(channel.id).await;
            if unhidden || is_joining {
                let chan = srv.channels.get(channel.id, Some(auth.user.id)).await?;
                s.broadcast_user(
                    auth.user.id,
                    MessageSync::ChannelCreate {
                        channel: Box::new(chan),
                    },
                )
                .await?;
            }
            s.broadcast_channel(
                channel.id,
                auth.user.id,
                MessageSync::ThreadMemberUpsert {
                    room_id: channel.room_id,
                    thread_id: channel.id,
                    added: vec![member],
                    removed: vec![],
                },
            )
            .await?;
        }
        InviteTarget::Server => {
            let srv = s.services();
            let user = srv.users.get(auth.user.id, None).await?;
            if user.registered_at.is_some() {
                return Err(ApiError::from_code(ErrorCode::UserIsNotAGuestAccount).into());
            }
            let auth_state = s.services().auth.get_state(user.id).await?;
            if !auth_state.can_login() {
                // make sure to prevent people from creating accounts they can't log into
                return Err(ApiError::from_code(ErrorCode::AddAuthMethodFirst).into());
            }
            d.user_set_registered(user.id, Some(Time::now_utc()), Some(invite.invite.code.0))
                .await?;
            d.room_member_put(SERVER_ROOM_ID, user.id, None, RoomMemberPut::default())
                .await?;
            srv.users.invalidate(user.id).await;
            let updated_user = srv.users.get(user.id, None).await?;
            let al = auth.audit_log(SERVER_ROOM_ID);
            al.commit_success(AuditLogEntryType::UserRegistered { user_id: user.id })
                .await?;
            s.broadcast(MessageSync::UserUpdate { user: updated_user })?;
        }
        InviteTarget::User { user } => {
            d.user_relationship_edit(
                auth.user.id,
                user.id,
                RelationshipPatch {
                    ignore: None,
                    relation: Some(Some(RelationshipType::Friend)),
                },
            )
            .await?;
            d.user_relationship_edit(
                user.id,
                auth.user.id,
                RelationshipPatch {
                    ignore: None,
                    relation: Some(Some(RelationshipType::Friend)),
                },
            )
            .await?;

            if let Some(rel) = d.user_relationship_get(auth.user.id, user.id).await? {
                s.broadcast(MessageSync::RelationshipUpsert {
                    user_id: auth.user.id,
                    target_user_id: user.id,
                    relationship: rel,
                })?;
            }

            if let Some(rel) = d.user_relationship_get(user.id, auth.user.id).await? {
                s.broadcast(MessageSync::RelationshipUpsert {
                    user_id: user.id,
                    target_user_id: auth.user.id,
                    relationship: rel,
                })?;
            }

            // TODO: should i append to user audit logs here?
        }
    }
    d.invite_incr_use(invite_code).await?;

    // TODO: send welcome message to gdm
    let room_id = match &invite.invite.target {
        InviteTarget::Room { room, .. } => room.id,
        InviteTarget::Gdm { .. } => return Ok(StatusCode::NO_CONTENT),
        InviteTarget::Server => SERVER_ROOM_ID,
        InviteTarget::User { .. } => return Ok(StatusCode::NO_CONTENT),
    };
    srv.rooms
        .send_welcome_message(room_id, auth.user.id)
        .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// Invite room create
///
/// Create an invite that goes to a room
#[handler(routes::invite_room_create)]
async fn invite_room_create(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_room_create::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;

    let mut d = s.data();
    let mut perms: Permissions2<CheckPermissions> = s
        .services
        .perms
        .for_room3(Some(auth.user.id), req.room_id)
        .await?
        .ensure_view()?;
    perms.needs(Permission::InviteCreate);
    perms.check()?;

    if req.room_id == SERVER_ROOM_ID {
        return Err(ApiError::from_code(ErrorCode::CannotCreateInviteForServerRoom).into());
    }

    if let Some(role_ids) = &req.invite.role_ids {
        if !role_ids.is_empty() {
            perms.needs(Permission::RoleApply);
            let rank = s
                .services()
                .perms
                .get_user_rank(req.room_id, auth.user.id)
                .await?;
            let room = s.services().rooms.get(req.room_id, None).await?;
            let roles = d.role_get_many(req.room_id, role_ids).await?;
            if roles.len() != role_ids.len() {
                return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)));
            }
            for role in roles {
                if rank <= role.position && room.owner_id != Some(auth.user.id) {
                    return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                }
            }
        }
    }

    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let code = InviteCode(nanoid!(8, &alphabet));
    d.invite_insert_room(
        req.room_id,
        auth.user.id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
        req.invite.role_ids.as_deref().unwrap_or_default(),
    )
    .await?;
    let invite = d.invite_get(code).await?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .add("role_ids", &req.invite.role_ids)
        .build();

    let al = auth.audit_log(req.room_id);
    al.commit_success(AuditLogEntryType::InviteCreate { changes })
        .await?;

    s.broadcast_room(
        req.room_id,
        auth.user.id,
        MessageSync::InviteCreate {
            invite: Box::new(invite.clone()),
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(invite)))
}

#[derive(Serialize)]
#[serde(untagged)]
enum InviteWithPotentialMetadata {
    Invite(Invite),
    InviteWithMetadata(InviteWithMetadata),
}

/// Invite room list
///
/// List invites that go to a room
#[handler(routes::invite_room_list)]
async fn invite_room_list(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_room_list::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let has_manage = s
        .services
        .perms
        .for_room3(Some(auth.user.id), req.room_id)
        .await?
        .ensure_view()?
        .needs(Permission::InviteManage)
        .check()
        .is_ok();

    let res = d.invite_list_room(req.room_id, req.pagination).await?;
    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != auth.user.id && !has_manage {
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
#[handler(routes::invite_channel_create)]
async fn invite_channel_create(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_channel_create::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;

    let mut d = s.data();
    let channel = d.channel_get(req.channel_id).await?;

    let room_id = if channel.ty == ChannelType::Gdm {
        // anyone can create invites for a gdm
        None
    } else if let Some(room_id) = channel.room_id {
        let mut perms: Permissions2<CheckPermissions> = s
            .services
            .perms
            .for_room3(Some(auth.user.id), room_id)
            .await?
            .ensure_view()?;
        perms.needs(Permission::InviteCreate);
        perms.check()?;
        Some(room_id)
    } else {
        return Err(ApiError::from_code(ErrorCode::ChannelNotInRoomOrGdm).into());
    };

    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let code = InviteCode(nanoid!(8, &alphabet));

    if let Some(role_ids) = &req.invite.role_ids {
        if !role_ids.is_empty() {
            if let Some(room_id) = room_id {
                let mut perms: Permissions2<CheckPermissions> = s
                    .services()
                    .perms
                    .for_room3(Some(auth.user.id), room_id)
                    .await?
                    .ensure_view()?;
                perms.needs(Permission::RoleApply);
                perms.check()?;
                let rank = s
                    .services()
                    .perms
                    .get_user_rank(room_id, auth.user.id)
                    .await?;
                let room = s.services().rooms.get(room_id, None).await?;
                let roles = d.role_get_many(room_id, role_ids).await?;
                if roles.len() != role_ids.len() {
                    return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)));
                }
                for role in roles {
                    if rank <= role.position && room.owner_id != Some(auth.user.id) {
                        return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                    }
                }
            } else {
                return Err(ApiError::from_code(ErrorCode::CannotAddRolesToInvite).into());
            }
        }
    }

    d.invite_insert_channel(
        req.channel_id,
        auth.user.id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
        req.invite.role_ids.as_deref().unwrap_or_default(),
    )
    .await?;
    let invite = d.invite_get(code).await?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .add("role_ids", &req.invite.role_ids)
        .build();

    if let Some(room_id) = room_id {
        let al = auth.audit_log(room_id);
        al.commit_success(AuditLogEntryType::InviteCreate { changes })
            .await?;
    }

    s.broadcast_channel(
        req.channel_id,
        auth.user.id,
        MessageSync::InviteCreate {
            invite: Box::new(invite.clone()),
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite channel list
///
/// List invites that go to a channel
#[handler(routes::invite_channel_list)]
async fn invite_channel_list(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_channel_list::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let channel = d.channel_get(req.channel_id).await?;

    let has_perm = if channel.ty == ChannelType::Gdm {
        true
    } else if let Some(room_id) = channel.room_id {
        s.services
            .perms
            .for_room3(Some(auth.user.id), room_id)
            .await?
            .ensure_view()?
            .needs(Permission::InviteManage)
            .check()
            .is_ok()
    } else {
        false
    };

    let res = d
        .invite_list_channel(req.channel_id, req.pagination)
        .await?;
    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != auth.user.id && !has_perm {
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
#[handler(routes::invite_update)]
async fn invite_update(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_update::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let mut d = s.data();
    let start_invite = d.invite_get(req.invite_code.clone()).await?;

    let (has_perm, _id_target) = match &start_invite.invite.target {
        InviteTarget::Room {
            room,
            channel,
            roles,
        } => {
            let perms = s
                .services()
                .perms
                .for_room3(Some(auth.user.id), room.id)
                .await?;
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
            let perms = s
                .services()
                .perms
                .for_channel3(Some(auth.user.id), channel.id)
                .await?;
            let has_perm = perms.has(Permission::InviteManage);
            (
                has_perm,
                InviteTargetId::Gdm {
                    channel_id: channel.id,
                },
            )
        }
        InviteTarget::Server => {
            let perms = s
                .services()
                .perms
                .for_room3(Some(auth.user.id), SERVER_ROOM_ID)
                .await?;
            let has_perm = perms.has(Permission::InviteManage);
            (has_perm, InviteTargetId::Server)
        }
        InviteTarget::User { user } => (
            auth.user.id == start_invite.invite.creator_id,
            InviteTargetId::User { user_id: user.id },
        ),
    };

    let can_patch = auth.user.id == start_invite.invite.creator_id || has_perm;
    if !can_patch {
        return Err(Error::MissingPermissions);
    }

    if let Some(role_ids) = &req.patch.role_ids {
        if !role_ids.is_empty() {
            let room_id = match &start_invite.invite.target {
                InviteTarget::Room { room, .. } => Some(room.id),
                _ => None,
            };
            if let Some(room_id) = room_id {
                let mut perms: Permissions2<CheckPermissions> = s
                    .services()
                    .perms
                    .for_room3(Some(auth.user.id), room_id)
                    .await?
                    .ensure_view()?;
                perms.needs(Permission::RoleApply);
                perms.check()?;
                let rank = s
                    .services()
                    .perms
                    .get_user_rank(room_id, auth.user.id)
                    .await?;
                let room = s.services().rooms.get(room_id, None).await?;
                let roles = d.role_get_many(room_id, role_ids).await?;
                if roles.len() != role_ids.len() {
                    return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownRole)));
                }
                for role in roles {
                    if rank <= role.position && room.owner_id != Some(auth.user.id) {
                        return Err(ApiError::from_code(ErrorCode::InsufficientRank).into());
                    }
                }
            } else {
                return Err(ApiError::from_code(ErrorCode::CannotAddRolesToInvite).into());
            }
        }
    }

    let updated_invite = d.invite_update(req.invite_code.clone(), req.patch).await?;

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
        let al = auth.audit_log(room_id);
        al.commit_success(AuditLogEntryType::InviteUpdate { changes })
            .await?;
    }

    s.broadcast(MessageSync::InviteUpdate {
        invite: Box::new(updated_invite.clone()),
    })?;

    Ok((StatusCode::OK, Json(updated_invite)))
}

/// Invite server create
///
/// Create an invite that allows registration on a server.
#[handler(routes::invite_server_create)]
async fn invite_server_create(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_server_create::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;

    let mut d = s.data();
    let srv = s.services();
    let user = srv.users.get(auth.user.id, None).await?;
    if user.registered_at.is_none() {
        return Err(ApiError::from_code(ErrorCode::GuestsCannotCreateServerInvites).into());
    }

    let mut perms: Permissions2<CheckPermissions> = srv
        .perms
        .for_room3(Some(user.id), SERVER_ROOM_ID)
        .await?
        .ensure_view()?;
    perms.needs(Permission::InviteCreate);
    perms.check()?;

    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let code = InviteCode(nanoid!(8, &alphabet));
    d.invite_insert_server(
        user.id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
    )
    .await?;
    let invite = d.invite_get(code).await?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .build();

    let al = auth.audit_log(SERVER_ROOM_ID);
    al.commit_success(AuditLogEntryType::InviteCreate { changes })
        .await?;

    s.broadcast_room(
        SERVER_ROOM_ID,
        user.id,
        MessageSync::InviteCreate {
            invite: Box::new(invite.clone()),
        },
    )
    .await?;

    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite server list
///
/// List invites that allow registration on a server
#[handler(routes::invite_server_list)]
async fn invite_server_list(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_server_list::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let srv = s.services();
    let mut d = s.data();
    let user = srv.users.get(auth.user.id, None).await?;
    if user.registered_at.is_none() {
        return Err(ApiError::from_code(ErrorCode::GuestsCannotListServerInvites).into());
    }

    let has_manage = srv
        .perms
        .for_room3(Some(user.id), SERVER_ROOM_ID)
        .await?
        .ensure_view()?
        .needs(Permission::InviteManage)
        .check()
        .is_ok();
    let res = if has_manage {
        d.invite_list_server(req.pagination).await?
    } else {
        d.invite_list_server_by_creator(user.id, req.pagination)
            .await?
    };
    Ok(Json(res))
}

/// Invite user create
///
/// Creates an invite that adds this user as a friend when used
#[handler(routes::invite_user_create)]
async fn invite_user_create(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_user_create::Request,
) -> Result<impl IntoResponse> {
    auth.user.ensure_unsuspended()?;
    auth.ensure_scopes(&[Scope::Full])?;

    let target_user_id = req.user_id.unwrap_or(auth.user.id);

    if auth.user.id != target_user_id {
        return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownUser)));
    }

    let mut d = s.data();

    let alphabet: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let code = InviteCode(nanoid!(8, &alphabet));
    d.invite_insert_user(
        auth.user.id,
        auth.user.id,
        code.clone(),
        req.invite.expires_at,
        req.invite.max_uses,
    )
    .await?;
    let invite = d.invite_get(code).await?;

    let changes = Changes::new()
        .add("code", &invite.invite.code)
        .add("description", &invite.invite.description)
        .add("expires_at", &invite.invite.expires_at)
        .add("max_uses", &invite.max_uses)
        .build();

    let al = auth.audit_log(auth.user.id.into_inner().into());
    al.commit_success(AuditLogEntryType::InviteCreate { changes })
        .await?;

    s.broadcast(MessageSync::InviteCreate {
        invite: Box::new(invite.clone()),
    })?;

    Ok((StatusCode::CREATED, Json(invite)))
}

/// Invite user list
#[handler(routes::invite_user_list)]
async fn invite_user_list(
    auth: Auth,
    State(s): State<Arc<ServerState>>,
    req: routes::invite_user_list::Request,
) -> Result<impl IntoResponse> {
    auth.ensure_scopes(&[Scope::Full])?;
    let target_user_id = req.user_id.unwrap_or(auth.user.id);

    if auth.user.id != target_user_id {
        return Err(Error::ApiError(ApiError::from_code(ErrorCode::UnknownUser)));
    }

    let mut d = s.data();
    let res = d.invite_list_user(target_user_id, req.pagination).await?;

    let items: Vec<_> = res
        .items
        .into_iter()
        .map(|i| {
            if i.invite.creator_id != auth.user.id {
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

pub fn routes() -> OpenApiRouter<Arc<ServerState>> {
    OpenApiRouter::new()
        .routes(routes2!(invite_delete))
        .routes(routes2!(invite_room_delete_all))
        .routes(routes2!(invite_channel_delete_all))
        .routes(routes2!(invite_user_delete_all))
        .routes(routes2!(invite_resolve))
        .routes(routes2!(invite_use))
        .routes(routes2!(invite_room_create))
        .routes(routes2!(invite_room_list))
        .routes(routes2!(invite_channel_create))
        .routes(routes2!(invite_channel_list))
        .routes(routes2!(invite_update))
        .routes(routes2!(invite_server_create))
        .routes(routes2!(invite_server_list))
        .routes(routes2!(invite_user_create))
        .routes(routes2!(invite_user_list))
}
