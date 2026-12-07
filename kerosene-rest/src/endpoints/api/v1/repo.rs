use common::v1::types::oauth::Scope;
use common::v1::types::repo::FileContentCreate;
use common::v2::types::media::MediaReference;
use lamprey_backend_services::services::documents::ChangeFileContentData;

use crate::endpoints::api::v1::document::map_doc_err;
use crate::prelude::*;

#[handler(routes::repo_get)]
pub async fn get(req: Req<routes::repo_get::Endpoint>) -> Result<routes::repo_get::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let repo = req
        .services()
        .documents
        .repo_get(user.id, req.inner().repo_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_get::Response { repo })
}

#[handler(routes::repo_update)]
pub async fn update(
    req: Req<routes::repo_update::Endpoint>,
) -> Result<routes::repo_update::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let repo = req
        .services()
        .documents
        .repo_patch(user.id, body.repo_id, body.patch.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_update::Response { repo })
}

#[handler(routes::repo_bookmark_list)]
pub async fn bookmark_list(
    req: Req<routes::repo_bookmark_list::Endpoint>,
) -> Result<routes::repo_bookmark_list::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let bookmarks = req
        .services()
        .documents
        .bookmark_list(
            user.id,
            body.repo_id,
            body.query.clone(),
            body.pagination.clone(),
        )
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_list::Response { bookmarks })
}

#[handler(routes::repo_bookmark_create)]
pub async fn bookmark_create(
    req: Req<routes::repo_bookmark_create::Endpoint>,
) -> Result<routes::repo_bookmark_create::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let bookmark = req
        .services()
        .documents
        .bookmark_create(user.id, body.repo_id, body.bookmark.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_create::Response { bookmark })
}

#[handler(routes::repo_bookmark_get)]
pub async fn bookmark_get(
    req: Req<routes::repo_bookmark_get::Endpoint>,
) -> Result<routes::repo_bookmark_get::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let bookmark = req
        .services()
        .documents
        .bookmark_get(user.id, body.repo_id, body.bookmark_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_get::Response { bookmark })
}

#[handler(routes::repo_bookmark_update)]
pub async fn bookmark_update(
    req: Req<routes::repo_bookmark_update::Endpoint>,
) -> Result<routes::repo_bookmark_update::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let bookmark = req
        .services()
        .documents
        .bookmark_patch(user.id, body.repo_id, body.bookmark_id, body.patch.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_update::Response { bookmark })
}

#[handler(routes::repo_bookmark_delete)]
pub async fn bookmark_delete(
    req: Req<routes::repo_bookmark_delete::Endpoint>,
) -> Result<routes::repo_bookmark_delete::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    req.services()
        .documents
        .bookmark_delete(user.id, body.repo_id, body.bookmark_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_delete::Response {})
}

#[handler(routes::repo_bookmark_sync)]
pub async fn bookmark_sync(
    req: Req<routes::repo_bookmark_sync::Endpoint>,
) -> Result<routes::repo_bookmark_sync::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let change = req
        .services()
        .documents
        .sync_bookmark(user.id, body.repo_id, body.bookmark_id, body.sync.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_sync::Response { change })
}

#[handler(routes::repo_bookmark_merge)]
pub async fn bookmark_merge(
    req: Req<routes::repo_bookmark_merge::Endpoint>,
) -> Result<routes::repo_bookmark_merge::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let bookmark = req
        .services()
        .documents
        .merge_bookmark(user.id, body.repo_id, body.bookmark_id, body.merge.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_merge::Response { bookmark })
}

#[handler(routes::repo_bookmark_flush)]
pub async fn bookmark_flush(
    req: Req<routes::repo_bookmark_flush::Endpoint>,
) -> Result<routes::repo_bookmark_flush::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let change = req
        .services()
        .documents
        .bookmark_flush(user.id, body.repo_id, body.bookmark_id, body.flush.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_bookmark_flush::Response { change })
}

#[handler(routes::repo_file_list)]
pub async fn file_list(
    req: Req<routes::repo_file_list::Endpoint>,
) -> Result<routes::repo_file_list::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let files = req
        .services()
        .documents
        .file_list(user.id, body.repo_id, body.bookmark_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_file_list::Response { files })
}

#[handler(routes::repo_file_create)]
pub async fn file_create(
    req: Req<routes::repo_file_create::Endpoint>,
) -> Result<routes::repo_file_create::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let mut create = body.file.clone();
    resolve_file_content_media(&req, &mut create.content);

    let file = req
        .services()
        .documents
        .file_create(user.id, body.repo_id, body.bookmark_id, create)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_file_create::Response { file })
}

#[handler(routes::repo_file_update)]
pub async fn file_update(
    req: Req<routes::repo_file_update::Endpoint>,
) -> Result<routes::repo_file_update::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let mut patch = body.patch.clone();
    if let Some(ref mut content) = patch.content {
        resolve_file_content_media(&req, content);
    }

    let file = req
        .services()
        .documents
        .file_patch(user.id, body.repo_id, body.bookmark_id, body.file_id, patch)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_file_update::Response { file })
}

#[handler(routes::repo_file_delete)]
pub async fn file_delete(
    req: Req<routes::repo_file_delete::Endpoint>,
) -> Result<routes::repo_file_delete::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    user.ensure_unsuspended()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    req.services()
        .documents
        .file_delete(user.id, body.repo_id, body.bookmark_id, body.file_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_file_delete::Response {})
}

#[handler(routes::repo_change_list)]
pub async fn change_list(
    req: Req<routes::repo_change_list::Endpoint>,
) -> Result<routes::repo_change_list::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let changes = req
        .services()
        .documents
        .change_list(
            user.id,
            body.repo_id,
            body.query.clone(),
            body.pagination.clone(),
        )
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_change_list::Response { changes })
}

#[handler(routes::repo_history)]
pub async fn history(
    req: Req<routes::repo_history::Endpoint>,
) -> Result<routes::repo_history::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let history = req
        .services()
        .documents
        .query_repo_history(user.id, body.repo_id, body.query.clone())
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_history::Response { history })
}

#[handler(routes::repo_change_get)]
pub async fn change_get(
    req: Req<routes::repo_change_get::Endpoint>,
) -> Result<routes::repo_change_get::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let change = req
        .services()
        .documents
        .change_get(user.id, body.repo_id, body.change_id)
        .await
        .map_err(map_doc_err)?;

    Ok(routes::repo_change_get::Response { change })
}

#[handler(routes::repo_change_file_content)]
pub async fn change_file_content(
    req: Req<routes::repo_change_file_content::Endpoint>,
) -> Result<routes::repo_change_file_content::Response> {
    let identity = req.identity();
    let user = identity.ensure_user()?;
    identity.ensure_scopes(&[Scope::Full])?;

    let body = req.inner();
    let data = req
        .services()
        .documents
        .change_file_content(user.id, body.repo_id, body.change_id, body.file_id)
        .await
        .map_err(map_doc_err)?;

    match data {
        ChangeFileContentData::Document(content) => {
            Ok(routes::repo_change_file_content::Response { content })
        }
        ChangeFileContentData::Media(_) | ChangeFileContentData::Directory => {
            Err(ApiError::with_message(
                ErrorCode::InvalidData,
                "change file is not a document".to_string(),
            )
            .into())
        }
    }
}

/// resolve multipart `MediaReference::Attachment` uploads into concrete `MediaReference::Media`
fn resolve_file_content_media<E: Endpoint>(req: &Req<E>, content: &mut FileContentCreate) {
    if let FileContentCreate::Media { media_reference } = content {
        if let Some(item) = req.get_media(media_reference) {
            *media_reference = MediaReference::Media {
                media_id: item.media().id,
            };
        }
    }
}

export_routes!(
    get,
    update,
    bookmark_list,
    bookmark_create,
    bookmark_get,
    bookmark_update,
    bookmark_delete,
    bookmark_sync,
    bookmark_merge,
    bookmark_flush,
    file_list,
    file_create,
    file_update,
    file_delete,
    change_list,
    history,
    change_get,
    change_file_content,
);
