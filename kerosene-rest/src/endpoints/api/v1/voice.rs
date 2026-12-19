use common::v1::types::application::Scope;
use common::v1::types::util::{Changes, Time};
use common::v1::types::voice::{VoiceStateScreenshareUpdate, VoiceStateUpdate};
use common::v1::types::{
    AuditLogEntryType, ChannelType, MessageSync, PaginationResponse, Permission,
};

use crate::prelude::*;

/// Voice state get
#[handler(routes::voice_state_get)]
pub async fn state_get(
    req: Req<routes::voice_state_get::Endpoint>,
) -> Result<routes::voice_state_get::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let target_user_id = body.user_id.clone().local_unwrap_or(actor.id)?;
    let handle = srv
        .voice
        .state_get(body.channel_id, target_user_id)
        .ok_or_else(|| ApiError::from_code(ErrorCode::UnknownUser))?;
    let state = handle.inner().clone();

    if state.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownUser).into());
    }

    Ok(routes::voice_state_get::Response { state })
}

/// Voice state patch
#[handler(routes::voice_state_patch)]
pub async fn state_patch(
    req: Req<routes::voice_state_patch::Endpoint>,
) -> Result<routes::voice_state_patch::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    actor.ensure_unsuspended()?;

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;

    let handle = srv
        .voice
        .state_get(body.channel_id, body.user_id.clone().unwrap_or(actor.id))
        .ok_or_else(|| ApiError::from_code(ErrorCode::UnknownUser))?;
    let old_state = handle.inner().clone();
    let target_user_id = old_state.user_id;

    if old_state.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownUser).into());
    }

    let chan = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    chan.ensure_has_voice()?;

    let mut state_changed = false;
    let mut current_state = old_state.clone();

    // handle move
    if let Some(new_channel_id) = body.state.channel_id {
        perms.needs(Permission::VoiceMove);
        let target_chan = srv
            .channels
            .get(new_channel_id, None)
            .await
            .cast_internal()?;
        if target_chan.room_id != chan.room_id {
            return Err(ApiError::from_code(ErrorCode::CannotMoveToDifferentRoom).into());
        }

        let _target_perms = srv
            .perms
            .for_channel3(Some(target_user_id), new_channel_id)
            .await
            .cast_internal()?
            .ensure_view()?;

        current_state.channel_id = new_channel_id;
        state_changed = true;
    }

    // handle moderator mute/deaf/suppress
    if body.state.mute.is_some() || body.state.deaf.is_some() || body.state.suppress.is_some() {
        perms.needs(Permission::VoiceMute);
        perms.needs(Permission::VoiceDeafen);

        let mute = body.state.mute.unwrap_or(current_state.mute);
        let deaf = body.state.deaf.unwrap_or(current_state.deaf);
        let suppress = body.state.suppress.unwrap_or(current_state.suppress);

        current_state.mute = mute;
        current_state.deaf = deaf;
        current_state.suppress = suppress;
        state_changed = true;
    }

    if let Some(requested_to_speak_at) = body.state.requested_to_speak_at {
        perms.needs(Permission::VoiceRequest);
        if target_user_id != actor.id {
            return Err(ApiError::from_code(ErrorCode::InvalidData).into());
        }

        let new_requested_to_speak_at = if requested_to_speak_at.is_some() {
            Some(Time::now_utc())
        } else {
            None
        };

        current_state.requested_to_speak_at = new_requested_to_speak_at;
        state_changed = true;
    }

    perms.check()?;

    if state_changed {
        // FIXME: handle updating `suppress` field
        srv.voice
            .state_update(
                target_user_id,
                VoiceStateUpdate {
                    channel_id: current_state.channel_id,
                    self_deaf: current_state.self_deaf,
                    self_mute: current_state.self_mute,
                    self_video: current_state.self_video,
                    screenshare: Some(Some(VoiceStateScreenshareUpdate {
                        thumbnail: current_state
                            .screenshare
                            .as_ref()
                            .and_then(|s| s.thumbnail)
                            .clone(),
                    })),
                },
            )
            .await
            .cast_internal()?;
    }

    if let Some(room_id) = chan.room_id {
        let mut data = globals.begin_read().await.cast_internal()?;
        let res = data
            .room_member_get(room_id, target_user_id)
            .await
            .cast_internal()?;
        let user = srv.users.get(target_user_id, None).await.cast_internal()?;
        globals
            .messaging()
            .broadcast_room(
                room_id,
                MessageSync::RoomMemberUpdate {
                    member: res.clone(),
                    user,
                },
            )
            .await
            .cast_internal()?;

        // Only audit moderation after validation, permission checks and all
        // fallible service calls. Ignore no-op changes.
        if old_state.channel_id != current_state.channel_id {
            req.audit_log()
                .push(
                    room_id,
                    AuditLogEntryType::MemberMove {
                        user_id: target_user_id,
                        changes: Changes::new()
                            .change("thread_id", &old_state.channel_id, &current_state.channel_id)
                            .build(),
                    },
                )
                .success();
        }
        let changes = Changes::new()
            .change("mute", &old_state.mute, &current_state.mute)
            .change("deaf", &old_state.deaf, &current_state.deaf)
            .change("suppress", &old_state.suppress, &current_state.suppress)
            .build();
        if !changes.is_empty() {
            req.audit_log()
                .push(
                    room_id,
                    AuditLogEntryType::MemberUpdate {
                        room_id,
                        user_id: target_user_id,
                        changes,
                    },
                )
                .success();
        }
    }

    Ok(routes::voice_state_patch::Response {
        state: current_state,
    })
}

/// Voice state disconnect
#[handler(routes::voice_state_disconnect)]
pub async fn state_disconnect(
    req: Req<routes::voice_state_disconnect::Endpoint>,
) -> Result<routes::voice_state_disconnect::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    let chan = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    chan.ensure_has_voice()?;

    let target_user_id = body.user_id.clone().local_unwrap_or(actor.id)?;

    // If there's a single voice state for this user in this channel, use it
    // to check self-disconnect logic. Otherwise, VoiceMove is required.
    if let Some(handle) = srv.voice.state_get(body.channel_id, target_user_id) {
        let state = handle.inner();
        if state.channel_id == body.channel_id {
            let mut perms = srv
                .perms
                .for_channel3(Some(actor.id), body.channel_id)
                .await
                .cast_internal()?
                .ensure_view()?;

            if state.user_id != actor.id {
                perms.needs(Permission::VoiceMove);
            }
            perms.check()?;

            srv.voice
                .state_destroy(body.channel_id, state.user_id)
                .await
                .cast_internal()?;

            if let Some(room_id) = chan.room_id {
                req.audit_log()
                    .push(
                        room_id,
                        AuditLogEntryType::MemberDisconnect {
                            channel_id: body.channel_id,
                            user_id: state.user_id,
                        },
                    )
                    .success();
            }
            return Ok(routes::voice_state_disconnect::Response {});
        }
    }

    // user has multiple voice states or none in this channel; disconnect all
    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::VoiceMove)
        .check()?;

    let body_count = srv
        .voice
        .call_disconnect_all_user(body.channel_id, target_user_id)
        .await
        .cast_internal()?;

    if body_count > 0 {
        if let Some(room_id) = chan.room_id {
            req.audit_log()
                .push(
                    room_id,
                    AuditLogEntryType::MemberDisconnect {
                        channel_id: body.channel_id,
                        user_id: target_user_id,
                    },
                )
                .success();
        }
    }

    Ok(routes::voice_state_disconnect::Response {})
}

/// Voice state disconnect all
#[handler(routes::voice_state_disconnect_all)]
pub async fn state_disconnect_all(
    req: Req<routes::voice_state_disconnect_all::Endpoint>,
) -> Result<routes::voice_state_disconnect_all::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::VoiceMove)
        .check()?;

    let thread = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    thread.ensure_has_voice()?;

    srv.voice
        .call_disconnect_all(body.channel_id)
        .await
        .cast_internal()?;

    if let Some(room_id) = thread.room_id {
        req.audit_log()
            .push(
                room_id,
                AuditLogEntryType::MemberDisconnectAll {
                    channel_id: body.channel_id,
                },
            )
            .success();
    }
    Ok(routes::voice_state_disconnect_all::Response {})
}

/// Voice state move
#[handler(routes::voice_state_move)]
pub async fn state_move(
    req: Req<routes::voice_state_move::Endpoint>,
) -> Result<routes::voice_state_move::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::VoiceMove)
        .check()?;
    srv.perms
        .for_channel3(Some(actor.id), body.move_req.target_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::VoiceMove)
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    chan.ensure_has_voice()?;

    Err(Error::Unimplemented)
}

/// Voice state move bulk
#[handler(routes::voice_state_move_bulk)]
pub async fn state_move_bulk(
    req: Req<routes::voice_state_move_bulk::Endpoint>,
) -> Result<routes::voice_state_move_bulk::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::VoiceMove)
        .check()?;
    let chan = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    chan.ensure_has_voice()?;

    Err(Error::Unimplemented)
}

/// Voice state list
#[handler(routes::voice_state_list)]
pub async fn state_list(
    req: Req<routes::voice_state_list::Endpoint>,
) -> Result<routes::voice_state_list::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let states: Vec<_> = srv
        .voice
        .state_list_by_channel(body.channel_id)
        .into_iter()
        .map(|h| h.inner().clone())
        .collect();

    // this endpoint doesn't support pagination, but the results are returned in
    // a PaginationResponse anyways for consistency
    let total = states.len() as u64;

    Ok(routes::voice_state_list::Response {
        states: PaginationResponse {
            items: states,
            total,
            has_more: false,
            cursor: None,
        },
    })
}

/// Voice call create
#[handler(routes::voice_call_create)]
pub async fn call_create(
    req: Req<routes::voice_call_create::Endpoint>,
) -> Result<routes::voice_call_create::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CallUpdate)
        .check()?;

    let channel = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    if channel.ty != ChannelType::Broadcast {
        return Err(ApiError::from_code(ErrorCode::InvalidData).into());
    }

    let call_handle = srv
        .voice
        .call_create(body.channel_id, actor.id, body.call.clone())
        .await
        .cast_internal()?;
    Ok(routes::voice_call_create::Response {
        call: call_handle.call().clone(),
    })
}

/// Voice call delete
#[handler(routes::voice_call_delete)]
pub async fn call_delete(
    req: Req<routes::voice_call_delete::Endpoint>,
) -> Result<routes::voice_call_delete::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    perms.needs(Permission::CallUpdate);

    let channel = srv
        .channels
        .get(body.channel_id, None)
        .await
        .cast_internal()?;
    if channel.ty != ChannelType::Broadcast {
        return Err(ApiError::from_code(ErrorCode::InvalidData).into());
    }
    if body.params.force {
        perms.needs(Permission::VoiceMove);
    }
    perms.check()?;

    srv.voice
        .call_delete(body.channel_id, body.params.force)
        .await;
    Ok(routes::voice_call_delete::Response {})
}

/// Voice call patch
#[handler(routes::voice_call_patch)]
pub async fn call_patch(
    req: Req<routes::voice_call_patch::Endpoint>,
) -> Result<routes::voice_call_patch::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CallUpdate)
        .check()?;

    let call_handle = srv
        .voice
        .call_update(body.channel_id, body.call.clone())
        .await
        .cast_internal()?;
    Ok(routes::voice_call_patch::Response {
        call: call_handle.call().clone(),
    })
}

/// Voice call get
#[handler(routes::voice_call_get)]
pub async fn call_get(
    req: Req<routes::voice_call_get::Endpoint>,
) -> Result<routes::voice_call_get::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let call = srv
        .voice
        .call_get(body.channel_id)
        .ok_or(ApiError::from_code(ErrorCode::UnknownVoiceChannel))?;
    Ok(routes::voice_call_get::Response {
        call: call.call().clone(),
    })
}

/// Voice ring eligibility
#[handler(routes::voice_ring_eligibility)]
pub async fn ring_eligibility(
    req: Req<routes::voice_ring_eligibility::Endpoint>,
) -> Result<routes::voice_ring_eligibility::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    let eligibility = srv
        .voice
        .ring_eligible(body.channel_id, actor.id)
        .await
        .cast_internal()?;

    Ok(routes::voice_ring_eligibility::Response { eligibility })
}

/// Voice ring start
#[handler(routes::voice_ring_start)]
pub async fn ring_start(
    req: Req<routes::voice_ring_start::Endpoint>,
) -> Result<routes::voice_ring_start::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    srv.voice
        .ring_start(body.channel_id, &body.ring.user_ids)
        .await
        .cast_internal()?;

    Ok(routes::voice_ring_start::Response {})
}

/// Voice ring stop
#[handler(routes::voice_ring_stop)]
pub async fn ring_stop(
    req: Req<routes::voice_ring_stop::Endpoint>,
) -> Result<routes::voice_ring_stop::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();

    actor.ensure_unsuspended()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    srv.voice
        .ring_stop(body.channel_id, &body.ring.user_ids)
        .await
        .cast_internal()?;

    Ok(routes::voice_ring_stop::Response {})
}

export_routes!(
    state_get,
    state_patch,
    state_disconnect,
    state_disconnect_all,
    state_move,
    state_move_bulk,
    state_list,
    call_create,
    call_delete,
    call_patch,
    call_get,
    ring_eligibility,
    ring_start,
    ring_stop,
);
