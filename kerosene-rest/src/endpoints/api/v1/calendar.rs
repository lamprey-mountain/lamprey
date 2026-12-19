use common::v1::types::application::Scope;
use common::v1::types::util::Changes;
use common::v1::types::{
    AuditLogEntryType, MessageSync, Permission, UserId,
    calendar::{CalendarParticipant, CalendarRsvpStatus},
};
use std::collections::HashMap;

use crate::prelude::*;

/// Calendar event list user
#[handler(routes::calendar_event_list_user)]
pub async fn event_list_user(
    req: Req<routes::calendar_event_list_user::Endpoint>,
) -> Result<routes::calendar_event_list_user::Response> {
    req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;

    Err(Error::Unimplemented)
}

/// Calendar event list
#[handler(routes::calendar_event_list)]
pub async fn event_list(
    req: Req<routes::calendar_event_list::Endpoint>,
) -> Result<routes::calendar_event_list::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    body.query
        .validate()
        .map_err(|e| ApiError::with_message(ErrorCode::InvalidData, e.to_string()))?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let events = data
        .calendar_event_list(body.channel_id, body.query.clone())
        .await
        .cast_internal()?;

    Ok(routes::calendar_event_list::Response { body: events })
}

/// Calendar event create
#[handler(routes::calendar_event_create)]
pub async fn event_create(
    req: Req<routes::calendar_event_create::Endpoint>,
) -> Result<routes::calendar_event_create::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    body.event.validate()?;

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CalendarEventCreate)
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_create(body.event.clone(), body.channel_id, actor.id)
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::CalendarEventCreate {
                changes: Changes::new()
                    .add("title", &event.title)
                    .add("description", &event.description)
                    .add("location", &event.location)
                    .add("starts_at", &event.starts_at)
                    .add("ends_at", &event.ends_at)
                    .build(),
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarEventCreate {
                event: event.clone(),
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_event_create::Response { event })
}

/// Calendar event get
#[handler(routes::calendar_event_get)]
pub async fn event_get(
    req: Req<routes::calendar_event_get::Endpoint>,
) -> Result<routes::calendar_event_get::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    Ok(routes::calendar_event_get::Response { event })
}

/// Calendar event update
#[handler(routes::calendar_event_update)]
pub async fn event_update(
    req: Req<routes::calendar_event_update::Endpoint>,
) -> Result<routes::calendar_event_update::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    body.patch.validate()?;

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let old_event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if old_event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    if old_event.creator_id == Some(actor.id) {
        perms.needs(Permission::CalendarEventCreate);
    } else {
        perms.needs(Permission::CalendarEventManage);
    }
    perms.check()?;

    let updated_event = data
        .calendar_event_update(body.event_id, body.patch.clone())
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::CalendarEventUpdate {
                changes: Changes::new()
                    .change("title", &old_event.title, &updated_event.title)
                    .change(
                        "description",
                        &old_event.description,
                        &updated_event.description,
                    )
                    .change("location", &old_event.location, &updated_event.location)
                    .change("starts_at", &old_event.starts_at, &updated_event.starts_at)
                    .change("ends_at", &old_event.ends_at, &updated_event.ends_at)
                    .build(),
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarEventUpdate {
                event: updated_event.clone(),
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_event_update::Response {
        event: updated_event,
    })
}

/// Calendar event delete
#[handler(routes::calendar_event_delete)]
pub async fn event_delete(
    req: Req<routes::calendar_event_delete::Endpoint>,
) -> Result<routes::calendar_event_delete::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }
    if event.creator_id == Some(actor.id) {
        perms.needs(Permission::CalendarEventCreate);
    } else {
        perms.needs(Permission::CalendarEventManage);
    }
    perms.check()?;

    data.calendar_event_delete(body.event_id)
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::CalendarEventDelete {
                event_id: event.id,
                changes: Changes::new()
                    .remove("title", &event.title)
                    .remove("description", &event.description)
                    .remove("location", &event.location)
                    .remove("starts_at", &event.starts_at)
                    .remove("ends_at", &event.ends_at)
                    .build(),
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarEventDelete {
                channel_id: body.channel_id,
                event_id: event.id,
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_event_delete::Response {})
}

/// Calendar event RSVP list
#[handler(routes::calendar_event_rsvp_list)]
pub async fn event_rsvp_list(
    req: Req<routes::calendar_event_rsvp_list::Endpoint>,
) -> Result<routes::calendar_event_rsvp_list::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let mut participants = data
        .calendar_event_rsvp_list(body.event_id, body.query.clone())
        .await
        .cast_internal()?;

    if body.query.include_member && !participants.is_empty() {
        let user_ids: Vec<UserId> = participants.iter().map(|p| p.user_id).collect();
        let users = srv.users.get_many(&user_ids).await.cast_internal()?;
        let mut users_map: HashMap<_, _> = users.into_iter().map(|u| (u.id, u)).collect();

        let mut members_map = HashMap::new();
        if let Some(room_id) = chan.room_id {
            for uid in &user_ids {
                if let Ok(member) = data.room_member_get(room_id, *uid).await {
                    members_map.insert(*uid, member);
                }
            }
        }

        for p in &mut participants {
            p.user = users_map.remove(&p.user_id);
            p.member = members_map.remove(&p.user_id);
        }
    }

    Ok(routes::calendar_event_rsvp_list::Response { participants })
}

/// Calendar event RSVP get
#[handler(routes::calendar_event_rsvp_get)]
pub async fn event_rsvp_get(
    req: Req<routes::calendar_event_rsvp_get::Endpoint>,
) -> Result<routes::calendar_event_rsvp_get::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let user_id = body.user_id.clone().unwrap_or(actor.id);

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let rsvp = data
        .calendar_event_rsvp_get(body.event_id, user_id)
        .await
        .cast_internal()?;
    Ok(routes::calendar_event_rsvp_get::Response { participant: rsvp })
}

/// Calendar event RSVP put
#[handler(routes::calendar_event_rsvp_put)]
pub async fn event_rsvp_put(
    req: Req<routes::calendar_event_rsvp_put::Endpoint>,
) -> Result<routes::calendar_event_rsvp_put::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let user_id = body.user_id.clone().unwrap_or(actor.id);

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CalendarEventRsvp)
        .check()?;

    if actor.id != user_id {
        return Err(ApiError::from_code(ErrorCode::CannotRsvpOtherPeople).into());
    }

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    match body.participant.status {
        CalendarRsvpStatus::Accepted => {
            data.calendar_event_rsvp_put(body.event_id, user_id)
                .await
                .cast_internal()?;
            data.commit().await.cast_internal()?;

            globals
                .messaging()
                .broadcast_room(
                    room_id,
                    MessageSync::CalendarRsvpCreate {
                        channel_id: body.channel_id,
                        event_id: body.event_id,
                        participant: CalendarParticipant {
                            user_id,
                            status: body.participant.status,
                            user: None,
                            member: None,
                        },
                    },
                )
                .await
                .cast_internal()?;
        }
        CalendarRsvpStatus::Declined => {
            data.calendar_event_rsvp_delete(body.event_id, user_id)
                .await
                .cast_internal()?;
            data.commit().await.cast_internal()?;

            globals
                .messaging()
                .broadcast_room(
                    room_id,
                    MessageSync::CalendarRsvpDelete {
                        channel_id: body.channel_id,
                        event_id: body.event_id,
                        user_id,
                    },
                )
                .await
                .cast_internal()?;
        }
        _ => return Err(Error::Unimplemented),
    }

    Ok(routes::calendar_event_rsvp_put::Response {})
}

/// Calendar event RSVP delete
#[handler(routes::calendar_event_rsvp_delete)]
pub async fn event_rsvp_delete(
    req: Req<routes::calendar_event_rsvp_delete::Endpoint>,
) -> Result<routes::calendar_event_rsvp_delete::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let user_id = body.user_id.clone().unwrap_or(actor.id);

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    if actor.id != user_id {
        perms.needs(Permission::CalendarEventManage);
    } else {
        perms.needs(Permission::CalendarEventRsvp);
    }
    perms.check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    data.calendar_event_rsvp_delete(body.event_id, user_id)
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    if actor.id != user_id {
        req.audit_log()
            .push(
                room_id,
                AuditLogEntryType::CalendarRsvpDelete {
                    event_id: body.event_id,
                    seq: None,
                    user_id,
                },
            )
            .success();
    }

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarRsvpDelete {
                channel_id: body.channel_id,
                event_id: body.event_id,
                user_id,
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_event_rsvp_delete::Response {})
}

/// Calendar overwrite list
#[handler(routes::calendar_overwrite_list)]
pub async fn overwrite_list(
    req: Req<routes::calendar_overwrite_list::Endpoint>,
) -> Result<routes::calendar_overwrite_list::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let overwrites = data
        .calendar_overwrite_list(body.event_id)
        .await
        .cast_internal()?;
    Ok(routes::calendar_overwrite_list::Response { overwrites })
}

/// Calendar overwrite get
#[handler(routes::calendar_overwrite_get)]
pub async fn overwrite_get(
    req: Req<routes::calendar_overwrite_get::Endpoint>,
) -> Result<routes::calendar_overwrite_get::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let overwrite = data
        .calendar_overwrite_get(body.event_id, body.seq.into())
        .await
        .cast_internal()?;
    Ok(routes::calendar_overwrite_get::Response { overwrite })
}

/// Calendar overwrite update
#[handler(routes::calendar_overwrite_update)]
pub async fn overwrite_update(
    req: Req<routes::calendar_overwrite_update::Endpoint>,
) -> Result<routes::calendar_overwrite_update::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CalendarEventManage)
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let old_overwrite = data
        .calendar_overwrite_get(body.event_id, body.seq.into())
        .await
        .ok();

    let overwrite = data
        .calendar_overwrite_put(body.event_id, body.seq.into(), body.overwrite.clone())
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    let sync_event;
    if let Some(old) = old_overwrite {
        sync_event = MessageSync::CalendarOverwriteUpdate {
            channel_id: body.channel_id,
            overwrite: overwrite.clone(),
        };

        req.audit_log()
            .push(
                room_id,
                AuditLogEntryType::CalendarOverwriteUpdate {
                    event_id: body.event_id,
                    seq: body.seq.into(),
                    changes: Changes::new()
                        .change("title", &old.title, &overwrite.title)
                        .change(
                            "extra_description",
                            &old.extra_description,
                            &overwrite.extra_description,
                        )
                        .change("location", &old.location, &overwrite.location)
                        .change("url", &old.url, &overwrite.url)
                        .change("starts_at", &old.starts_at, &overwrite.starts_at)
                        .change("ends_at", &old.ends_at, &overwrite.ends_at)
                        .change("cancelled", &old.cancelled, &overwrite.cancelled)
                        .build(),
                },
            )
            .success();
    } else {
        sync_event = MessageSync::CalendarOverwriteCreate {
            channel_id: body.channel_id,
            overwrite: overwrite.clone(),
        };

        req.audit_log()
            .push(
                room_id,
                AuditLogEntryType::CalendarOverwriteCreate {
                    event_id: body.event_id,
                    seq: body.seq.into(),
                    changes: Changes::new()
                        .add("title", &overwrite.title)
                        .add("extra_description", &overwrite.extra_description)
                        .add("location", &overwrite.location)
                        .add("url", &overwrite.url)
                        .add("starts_at", &overwrite.starts_at)
                        .add("ends_at", &overwrite.ends_at)
                        .add("cancelled", &overwrite.cancelled)
                        .build(),
                },
            )
            .success();
    }

    globals
        .messaging()
        .broadcast_room(room_id, sync_event)
        .await
        .cast_internal()?;

    Ok(routes::calendar_overwrite_update::Response { overwrite })
}

/// Calendar overwrite delete
#[handler(routes::calendar_overwrite_delete)]
pub async fn overwrite_delete(
    req: Req<routes::calendar_overwrite_delete::Endpoint>,
) -> Result<routes::calendar_overwrite_delete::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .needs(Permission::CalendarEventManage)
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let overwrite = data
        .calendar_overwrite_get(body.event_id, body.seq.into())
        .await
        .cast_internal()?;
    data.calendar_overwrite_delete(body.event_id, body.seq.into())
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::CalendarOverwriteDelete {
                event_id: body.event_id,
                seq: body.seq.into(),
                changes: Changes::new()
                    .remove("title", &overwrite.title)
                    .remove("extra_description", &overwrite.extra_description)
                    .remove("location", &overwrite.location)
                    .remove("url", &overwrite.url)
                    .remove("starts_at", &overwrite.starts_at)
                    .remove("ends_at", &overwrite.ends_at)
                    .remove("cancelled", &overwrite.cancelled)
                    .build(),
            },
        )
        .success();

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarOverwriteDelete {
                channel_id: body.channel_id,
                event_id: body.event_id,
                seq: body.seq.into(),
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_overwrite_delete::Response {})
}

/// Calendar instance RSVP list
#[handler(routes::calendar_instance_rsvp_list)]
pub async fn instance_rsvp_list(
    req: Req<routes::calendar_instance_rsvp_list::Endpoint>,
) -> Result<routes::calendar_instance_rsvp_list::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    srv.perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin_read().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let mut participants = data
        .calendar_overwrite_rsvp_list(body.event_id, body.seq.into(), body.query.clone())
        .await
        .cast_internal()?;

    if body.query.include_member && !participants.is_empty() {
        let user_ids: Vec<UserId> = participants.iter().map(|p| p.user_id).collect();
        let users = srv.users.get_many(&user_ids).await.cast_internal()?;
        let mut users_map: HashMap<_, _> = users.into_iter().map(|u| (u.id, u)).collect();

        let mut members_map = HashMap::new();
        if let Some(room_id) = chan.room_id {
            for uid in &user_ids {
                if let Ok(member) = data.room_member_get(room_id, *uid).await {
                    members_map.insert(*uid, member);
                }
            }
        }

        for p in &mut participants {
            p.user = users_map.remove(&p.user_id);
            p.member = members_map.remove(&p.user_id);
        }
    }

    Ok(routes::calendar_instance_rsvp_list::Response { participants })
}

/// Calendar instance RSVP put
#[handler(routes::calendar_instance_rsvp_put)]
pub async fn instance_rsvp_put(
    req: Req<routes::calendar_instance_rsvp_put::Endpoint>,
) -> Result<routes::calendar_instance_rsvp_put::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let user_id = body.user_id.clone().unwrap_or(actor.id);

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    perms.needs(Permission::CalendarEventRsvp);

    if actor.id != user_id {
        return Err(ApiError::from_code(ErrorCode::CannotRsvpOtherPeople).into());
    }

    perms.check()?;
    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    match body.participant.status {
        CalendarRsvpStatus::Accepted => {
            data.calendar_overwrite_rsvp_put(body.event_id, body.seq.into(), user_id, true)
                .await
                .cast_internal()?;
            data.commit().await.cast_internal()?;

            globals
                .messaging()
                .broadcast_room(
                    room_id,
                    MessageSync::CalendarInstanceRsvpCreate {
                        channel_id: body.channel_id,
                        event_id: body.event_id,
                        seq: body.seq.into(),
                        participant: CalendarParticipant {
                            user_id,
                            status: body.participant.status,
                            user: None,
                            member: None,
                        },
                    },
                )
                .await
                .cast_internal()?;
        }
        CalendarRsvpStatus::Declined => {
            data.calendar_overwrite_rsvp_put(body.event_id, body.seq.into(), user_id, false)
                .await
                .cast_internal()?;
            data.commit().await.cast_internal()?;

            globals
                .messaging()
                .broadcast_room(
                    room_id,
                    MessageSync::CalendarInstanceRsvpDelete {
                        channel_id: body.channel_id,
                        event_id: body.event_id,
                        seq: body.seq.into(),
                        user_id,
                    },
                )
                .await
                .cast_internal()?;
        }
        _ => return Err(Error::Unimplemented),
    }

    Ok(routes::calendar_instance_rsvp_put::Response {})
}

/// Calendar instance RSVP delete
#[handler(routes::calendar_instance_rsvp_delete)]
pub async fn instance_rsvp_delete(
    req: Req<routes::calendar_instance_rsvp_delete::Endpoint>,
) -> Result<routes::calendar_instance_rsvp_delete::Response> {
    let actor = req.identity().ensure_user()?;
    req.identity().ensure_scopes(&[Scope::Full])?;
    let body = req.inner();
    let srv = req.services();
    let globals = req.globals();

    let user_id = body.user_id.clone().unwrap_or(actor.id);

    let mut perms = srv
        .perms
        .for_channel3(Some(actor.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?;
    if actor.id != user_id {
        perms.needs(Permission::CalendarEventManage);
    } else {
        perms.needs(Permission::CalendarEventRsvp);
    }

    perms.check()?;
    let chan = srv
        .channels
        .get(body.channel_id, Some(actor.id))
        .await
        .cast_internal()?;
    if !chan.ty.has_calendar() {
        return Err(ApiError::from_code(ErrorCode::ChannelIsNotACalendar).into());
    }

    let mut data = globals.begin().await.cast_internal()?;
    let event = data
        .calendar_event_get(body.event_id)
        .await
        .cast_internal()?;
    if event.channel_id != body.channel_id {
        return Err(ApiError::from_code(ErrorCode::UnknownCalendarEvent).into());
    }

    data.calendar_overwrite_rsvp_delete(body.event_id, body.seq.into(), user_id)
        .await
        .cast_internal()?;
    data.commit().await.cast_internal()?;

    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::ChannelNotInRoom))?;

    if actor.id != user_id {
        req.audit_log()
            .push(
                room_id,
                AuditLogEntryType::CalendarRsvpDelete {
                    event_id: body.event_id,
                    seq: Some(body.seq.into()),
                    user_id,
                },
            )
            .success();
    }

    globals
        .messaging()
        .broadcast_room(
            room_id,
            MessageSync::CalendarInstanceRsvpDelete {
                channel_id: body.channel_id,
                event_id: body.event_id,
                seq: body.seq.into(),
                user_id,
            },
        )
        .await
        .cast_internal()?;

    Ok(routes::calendar_instance_rsvp_delete::Response {})
}

export_routes!(
    event_list_user,
    event_list,
    event_create,
    event_get,
    event_update,
    event_delete,
    event_rsvp_list,
    event_rsvp_get,
    event_rsvp_put,
    event_rsvp_delete,
    overwrite_list,
    overwrite_get,
    overwrite_update,
    overwrite_delete,
    instance_rsvp_list,
    instance_rsvp_put,
    instance_rsvp_delete,
);
