use common::util::body::Body;
use common::v1::types::oauth::Scope;
use lamprey_backend_core::Error as CoreError;

use crate::prelude::*;

#[handler(routes::document_get)]
pub async fn get(
    req: Req<routes::document_get::Endpoint>,
) -> Result<routes::document_get::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let document = req
        .services()
        .documents
        .get_metadata(user.id, req.inner().document_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::document_get::Response { document })
}

#[handler(routes::document_crdt_diff)]
pub async fn crdt_diff(
    req: Req<routes::document_crdt_diff::Endpoint>,
) -> Result<routes::document_crdt_diff::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let srv = req.services();
    let body = req.inner();

    srv.documents
        .authorize_document(user.id, body.document_id, false)
        .await
        .map_err(map_doc_err)?;

    let bytes = if let Some(ref sv) = body.params.sv {
        srv.documents
            .diff(body.document_id, &sv.0)
            .await
            .map_err(map_doc_err)?
    } else {
        srv.documents
            .get_snapshot(body.document_id)
            .await
            .map_err(map_doc_err)?
    };

    Ok(routes::document_crdt_diff::Response {
        content_type: "application/octet-stream".to_string(),
        data: Body::from(bytes),
    })
}

#[handler(routes::document_crdt_apply)]
pub async fn crdt_apply(
    req: Req<routes::document_crdt_apply::Endpoint>,
) -> Result<routes::document_crdt_apply::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let user_id = user.id;
    let document_id = req.inner().document_id;
    let srv = req.services();

    srv.documents
        .authorize_document(user_id, document_id, true)
        .await
        .map_err(map_doc_err)?;

    let bytes = req
        .into_inner()
        .data
        .buffer()
        .await
        .map_err(|e| ApiError::with_message(ErrorCode::InvalidData, e.to_string()))?;

    srv.documents
        .apply_update(document_id, user_id, None, &bytes)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::document_crdt_apply::Response {})
}

#[handler(routes::document_content_get)]
pub async fn content_get(
    req: Req<routes::document_content_get::Endpoint>,
) -> Result<routes::document_content_get::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let srv = req.services();
    let document_id = req.inner().document_id;

    srv.documents
        .authorize_document(user.id, document_id, false)
        .await
        .map_err(map_doc_err)?;

    let content = srv
        .documents
        .get_content(document_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::document_content_get::Response { content })
}

#[handler(routes::document_content_put)]
pub async fn content_put(
    req: Req<routes::document_content_put::Endpoint>,
) -> Result<routes::document_content_put::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let srv = req.services();
    let body = req.inner();

    srv.documents
        .authorize_document(user.id, body.document_id, true)
        .await
        .map_err(map_doc_err)?;

    srv.documents
        .put_content(body.document_id, user.id, body.content.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::document_content_put::Response {})
}

#[handler(routes::document_media_attach)]
pub async fn media_attach(
    req: Req<routes::document_media_attach::Endpoint>,
) -> Result<routes::document_media_attach::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    req.services()
        .documents
        .attach_media(user.id, body.document_id, body.body.media_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::document_media_attach::Response {})
}

#[handler(routes::wiki_history)]
pub async fn wiki_history(
    req: Req<routes::wiki_history::Endpoint>,
) -> Result<routes::wiki_history::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let history = req
        .services()
        .documents
        .query_wiki_history(user.id, body.channel_id, body.query.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::wiki_history::Response { history })
}

#[handler(routes::wiki_graph)]
pub async fn wiki_graph(
    req: Req<routes::wiki_graph::Endpoint>,
) -> Result<routes::wiki_graph::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let srv = req.services();
    let body = req.inner();

    srv.perms
        .for_channel3(Some(user.id), body.channel_id)
        .await
        .cast_internal()?
        .ensure_view()?
        .check()?;

    let graph = srv
        .documents
        .query_wiki_graph(body.channel_id, &body.query)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::wiki_graph::Response { graph })
}

/// map legacy `lamprey_backend_core::Error` variants cleanly onto `ServerError`
pub(super) fn map_doc_err(err: CoreError) -> Error {
    match err {
        CoreError::ApiError(api) => ServerError::Api(Box::new(api)),
        CoreError::Conflict => {
            ApiError::with_message(ErrorCode::MergeConflict, "resource conflict".to_string()).into()
        }
        CoreError::BadRequest(msg) => ApiError::with_message(ErrorCode::InvalidData, msg).into(),
        CoreError::BadStatic(msg) => {
            ApiError::with_message(ErrorCode::InvalidData, msg.to_string()).into()
        }
        CoreError::Validation(v) => {
            ApiError::with_message(ErrorCode::InvalidData, v.to_string()).into()
        }
        CoreError::MissingPermissions => ApiError::from_code(ErrorCode::MissingPermissions).into(),
        CoreError::NotFound => ApiError::from_code(ErrorCode::NotFound).into(),
        CoreError::TooBig => ApiError::from_code(ErrorCode::FileTooLarge).into(),
        CoreError::MissingAuth | CoreError::UnauthSession => {
            ApiError::from_code(ErrorCode::MissingAuth).into()
        }
        other => ServerError::internal(other),
    }
}

export_routes!(
    get,
    crdt_diff,
    crdt_apply,
    content_get,
    content_put,
    media_attach,
    wiki_history,
    wiki_graph,
);
