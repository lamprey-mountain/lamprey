use common::v1::types::oauth::Scope;
use common::v1::types::redex::{Eval, Redex};
use common::v1::types::util::Changes;
use common::v1::types::{AuditLogEntryType, ChannelId, Permission, RedexId, RoomFeature, RoomId};
use http::StatusCode;
use lamprey_backend_core::Error as CoreError;

use crate::endpoints::api::v1::document::map_doc_err;
use crate::prelude::*;

#[handler(routes::redex_create)]
pub async fn create(
    req: Req<routes::redex_create::Endpoint>,
) -> Result<routes::redex_create::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let room_id =
        ensure_channel_redex_perm(&req, body.channel_id, Some(Permission::RedexManage)).await?;

    let chan = req
        .services()
        .channels
        .get(body.channel_id, None)
        .await
        .map_err(map_doc_err)?;
    chan.ty.ensure_has_scripts()?;

    let redex = req
        .services()
        .redexes
        .create_redex(user.id, body.channel_id, body.redex.clone())
        .await
        .map_err(map_doc_err)?;

    let changes = Changes::new().add("format", &redex.format.as_str()).build();
    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::RedexCreate {
                channel_id: body.channel_id,
                redex_id: redex.id,
                changes,
            },
        )
        .success();

    Ok(routes::redex_create::Response { redex })
}

#[handler(routes::redex_list)]
pub async fn list(req: Req<routes::redex_list::Endpoint>) -> Result<routes::redex_list::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    ensure_channel_redex_perm(&req, body.channel_id, None).await?;

    let redexes = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_list_by_channel(body.channel_id, body.pagination.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_list::Response { redexes })
}

#[handler(routes::redex_get)]
pub async fn get(req: Req<routes::redex_get::Endpoint>) -> Result<routes::redex_get::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let (redex, _) = load_and_authorize_redex(&req, req.inner().redex_id, None).await?;

    Ok(routes::redex_get::Response { redex })
}

#[handler(routes::redex_update)]
pub async fn update(
    req: Req<routes::redex_update::Endpoint>,
) -> Result<routes::redex_update::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexManage)).await?;

    let redex = req
        .services()
        .redexes
        .update_redex(body.redex_id, body.update.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_update::Response { redex })
}

#[handler(routes::redex_delete)]
pub async fn delete(
    req: Req<routes::redex_delete::Endpoint>,
) -> Result<routes::redex_delete::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let (redex, room_id) =
        load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexManage)).await?;

    req.services()
        .redexes
        .delete_redex(body.redex_id)
        .await
        .map_err(map_doc_err)?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::RedexDelete {
                channel_id: redex.channel_id,
                redex_id: redex.id,
                changes: vec![],
            },
        )
        .success();

    Ok(routes::redex_delete::Response {})
}

#[handler(routes::redex_deploy_create)]
pub async fn deploy_create(
    req: Req<routes::redex_deploy_create::Endpoint>,
) -> Result<routes::redex_deploy_create::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let (redex, room_id) =
        load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexManage)).await?;

    let deploy = req
        .services()
        .redexes
        .deploy(user.id, body.redex_id, body.deploy.clone())
        .await
        .map_err(map_doc_err)?;

    let changes = Changes::new()
        .add("change_id", &deploy.change_id)
        .add("format", &deploy.format.as_str())
        .build();
    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::RedexDeployCreate {
                channel_id: redex.channel_id,
                redex_id: redex.id,
                deploy_id: deploy.id,
                changes,
            },
        )
        .success();

    Ok(routes::redex_deploy_create::Response { deploy })
}

#[handler(routes::redex_deploy_list)]
pub async fn deploy_list(
    req: Req<routes::redex_deploy_list::Endpoint>,
) -> Result<routes::redex_deploy_list::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, None).await?;

    let deploys = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_deploy_list(body.redex_id, body.pagination.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_deploy_list::Response { deploys })
}

#[handler(routes::redex_deploy_get)]
pub async fn deploy_get(
    req: Req<routes::redex_deploy_get::Endpoint>,
) -> Result<routes::redex_deploy_get::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, None).await?;

    let deploy = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_deploy_get(body.redex_id, body.deploy_id)
        .await
        .map_err(map_doc_err)?
        .ok_or_else(|| ApiError::from_code(ErrorCode::UnknownDeploy))?;

    Ok(routes::redex_deploy_get::Response { deploy })
}

#[handler(routes::redex_deploy_delete)]
pub async fn deploy_delete(
    req: Req<routes::redex_deploy_delete::Endpoint>,
) -> Result<routes::redex_deploy_delete::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let (redex, room_id) =
        load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexManage)).await?;

    req.services()
        .redexes
        .delete_deploy(body.redex_id, body.deploy_id, body.query.force)
        .await
        .map_err(map_doc_err)?;

    req.audit_log()
        .push(
            room_id,
            AuditLogEntryType::RedexDeployDelete {
                channel_id: redex.channel_id,
                redex_id: redex.id,
                deploy_id: body.deploy_id,
                changes: vec![],
            },
        )
        .success();

    Ok(routes::redex_deploy_delete::Response {})
}

#[handler(routes::redex_trigger)]
pub async fn trigger(
    req: Req<routes::redex_trigger::Endpoint>,
) -> Result<routes::redex_trigger::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let (redex, _) = load_and_authorize_redex(&req, body.redex_id, None).await?;

    let eval = req
        .services()
        .redexes
        .trigger(redex.id, user.id, body.eval.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(build_trigger_response(body.eval.run_async, eval))
}

#[handler(routes::redex_eval_list)]
pub async fn eval_list(
    req: Req<routes::redex_eval_list::Endpoint>,
) -> Result<routes::redex_eval_list::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexInspect)).await?;

    let evals = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_eval_list(body.redex_id, body.pagination.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_eval_list::Response { evals })
}

#[handler(routes::redex_eval_get)]
pub async fn eval_get(
    req: Req<routes::redex_eval_get::Endpoint>,
) -> Result<routes::redex_eval_get::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexInspect)).await?;

    let eval = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_eval_get(body.eval_id)
        .await
        .map_err(map_doc_err)?
        .filter(|e| e.redex_id == body.redex_id)
        .ok_or_else(|| ApiError::from_code(ErrorCode::NotFound))?;

    Ok(routes::redex_eval_get::Response { eval })
}

#[handler(routes::redex_eval_stop)]
pub async fn eval_stop(
    req: Req<routes::redex_eval_stop::Endpoint>,
) -> Result<routes::redex_eval_stop::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexManage)).await?;

    req.services()
        .redexes
        .stop_eval(body.redex_id, body.eval_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_eval_stop::Response {})
}

#[handler(routes::redex_eval_log)]
pub async fn eval_log(
    req: Req<routes::redex_eval_log::Endpoint>,
) -> Result<routes::redex_eval_log::Response> {
    ensure_scripts_enabled(&req)?;
    let identity = req.identity();
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    load_and_authorize_redex(&req, body.redex_id, Some(Permission::RedexInspect)).await?;

    let mut rd = req.globals().begin_read().await.cast_internal()?;
    let eval = rd
        .redex_eval_get(body.eval_id)
        .await
        .map_err(map_doc_err)?
        .filter(|e| e.redex_id == body.redex_id)
        .ok_or_else(|| ApiError::from_code(ErrorCode::NotFound))?;

    let logs = rd
        .redex_log_list(eval.id, body.pagination.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::redex_eval_log::Response { logs })
}

fn ensure_scripts_enabled<E: common::util::routes::Endpoint>(req: &Req<E>) -> Result<()> {
    if !req.globals().config().scripts.enabled {
        return Err(ApiError::from_code(ErrorCode::Unimplemented).into());
    }
    Ok(())
}

async fn ensure_channel_redex_perm<E: common::util::routes::Endpoint>(
    req: &Req<E>,
    channel_id: ChannelId,
    perm: Option<Permission>,
) -> Result<RoomId> {
    let srv = req.services();
    let mut perms = srv
        .perms
        .for_channel3(req.identity().user_id(), channel_id)
        .await
        .map_err(map_doc_err)?
        .ensure_view()?;

    let chan = srv
        .channels
        .get(channel_id, None)
        .await
        .map_err(map_doc_err)?;
    let room_id = chan.room_id.ok_or_else(|| {
        ApiError::with_message(
            ErrorCode::InvalidData,
            "channel is not in a room".to_string(),
        )
    })?;

    let room = srv
        .rooms
        .load_snapshot(room_id, false)
        .await
        .map_err(map_doc_err)?;
    room.ensure_feature(&RoomFeature::Scripts)
        .map_err(map_doc_err)?;

    if let Some(p) = perm {
        perms.needs(p);
    }
    perms.check()?;

    Ok(room_id)
}

async fn load_and_authorize_redex<E: common::util::routes::Endpoint>(
    req: &Req<E>,
    redex_id: RedexId,
    perm: Option<Permission>,
) -> Result<(Redex, RoomId)> {
    let redex = req
        .globals()
        .begin_read()
        .await
        .cast_internal()?
        .redex_get(redex_id)
        .await
        .map_err(map_doc_err)?
        .ok_or_else(|| ApiError::from_code(ErrorCode::UnknownRedex))?;

    let srv = req.services();
    // Check channel view permission first and collapse any denial into UnknownRedex so callers
    // cannot distinguish nonexistent RedexIds from ones in channels they cannot view.
    let perms = match srv
        .perms
        .for_channel3(req.identity().user_id(), redex.channel_id)
        .await
    {
        Ok(perms) => perms,
        Err(CoreError::ApiError(api))
            if matches!(
                api.code.status(),
                http::StatusCode::NOT_FOUND | http::StatusCode::FORBIDDEN
            ) =>
        {
            return Err(ApiError::from_code(ErrorCode::UnknownRedex).into());
        }
        Err(CoreError::NotFound | CoreError::MissingPermissions) => {
            return Err(ApiError::from_code(ErrorCode::UnknownRedex).into());
        }
        Err(err) => return Err(map_doc_err(err)),
    };
    let mut perms = perms
        .ensure_view()
        .map_err(|_| ApiError::from_code(ErrorCode::UnknownRedex))?;

    let chan = srv
        .channels
        .get(redex.channel_id, None)
        .await
        .map_err(map_doc_err)?;
    let room_id = chan
        .room_id
        .ok_or_else(|| ApiError::from_code(ErrorCode::UnknownRedex))?;

    let room = srv
        .rooms
        .load_snapshot(room_id, false)
        .await
        .map_err(map_doc_err)?;
    room.ensure_feature(&RoomFeature::Scripts)
        .map_err(map_doc_err)?;

    if let Some(p) = perm {
        perms.needs(p);
    }
    perms.check()?;

    Ok((redex, room_id))
}

export_routes!(
    create,
    list,
    get,
    update,
    delete,
    deploy_create,
    deploy_list,
    deploy_get,
    deploy_delete,
    trigger,
    eval_list,
    eval_get,
    eval_stop,
    eval_log,
);

fn build_trigger_response(run_async: bool, eval: Eval) -> routes::redex_trigger::Response {
    let status = if run_async {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    routes::redex_trigger::Response { status, eval }
}

#[cfg(test)]
mod tests {
    use common::util::body::Body;
    use common::util::routes::{Request as RouteRequest, Response as RouteResponse};
    use common::v1::types::redex::{
        DeployDeleteQuery, Eval, EvalInputSummary, EvalOutcome, EvalResult,
    };
    use common::v1::types::util::Time;
    use common::v1::types::{DeployId, EvalId, RedexId, UserId};
    use http::Request;
    use http::{Method, StatusCode};

    use super::{build_trigger_response, routes};

    fn sample_eval(outcome: Option<EvalOutcome>) -> Eval {
        let now = Time::now_utc();
        let started_at = outcome.map(|_| now);
        let result = outcome.map(|outcome| EvalResult {
            ended_at: now,
            outcome,
        });
        Eval {
            id: EvalId::new(),
            redex_id: RedexId::new(),
            deploy_id: DeployId::new(),
            created_at: now,
            started_at,
            result,
            input: EvalInputSummary::Manual {
                id: "job".to_string(),
                user_id: UserId::new(),
            },
        }
    }

    #[tokio::test]
    async fn trigger_response_encodes_200_for_blocking_and_202_for_async() {
        let blocking_eval = sample_eval(Some(EvalOutcome::Succeeded));
        let blocking_encoded = build_trigger_response(false, blocking_eval.clone()).encode();
        assert_eq!(blocking_encoded.status(), StatusCode::OK);
        let blocking_decoded = routes::redex_trigger::Response::extract(blocking_encoded)
            .await
            .expect("200 OK blocking trigger response decodes cleanly");
        assert_eq!(blocking_decoded.status, StatusCode::OK);
        assert_eq!(blocking_decoded.eval.id, blocking_eval.id);
        assert_eq!(
            blocking_decoded.eval.outcome(),
            Some(EvalOutcome::Succeeded)
        );

        let async_eval = sample_eval(None);
        let async_encoded = build_trigger_response(true, async_eval.clone()).encode();
        assert_eq!(async_encoded.status(), StatusCode::ACCEPTED);
        let async_decoded = routes::redex_trigger::Response::extract(async_encoded)
            .await
            .expect("202 ACCEPTED async trigger response decodes cleanly");
        assert_eq!(async_decoded.status, StatusCode::ACCEPTED);
        assert_eq!(async_decoded.eval.id, async_eval.id);
        assert!(async_decoded.eval.started_at.is_none());
        assert!(async_decoded.eval.result.is_none());
    }

    #[tokio::test]
    async fn deploy_delete_request_defaults_force_to_false_and_roundtrips_force_flag() {
        let redex_id = RedexId::new();
        let deploy_id = DeployId::new();

        let default_http = Request::builder()
            .method(Method::DELETE)
            .uri(format!("/redex/{redex_id}/deploy/{deploy_id}"))
            .body(Body::empty())
            .unwrap();
        let extracted_default = routes::redex_deploy_delete::Request::extract(default_http)
            .await
            .expect("omitted force query defaults cleanly");
        assert_eq!(extracted_default.redex_id, redex_id);
        assert_eq!(extracted_default.deploy_id, deploy_id);
        assert!(!extracted_default.query.force);

        let forced_req = routes::redex_deploy_delete::Request {
            redex_id,
            deploy_id,
            query: DeployDeleteQuery { force: true },
        };
        let encoded_forced = forced_req.encode();
        let extracted_forced = routes::redex_deploy_delete::Request::extract(encoded_forced)
            .await
            .expect("extract forced delete request");
        assert_eq!(extracted_forced.redex_id, redex_id);
        assert_eq!(extracted_forced.deploy_id, deploy_id);
        assert!(extracted_forced.query.force);
    }
}
