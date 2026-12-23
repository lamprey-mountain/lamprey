mod discord;
mod github;
mod slack;

use common::util::body::Body;
use common::util::routes::Response as _;
use common::v1::routes::webhook_execute_compat::Endpoint as Compat;
use http::{HeaderMap, Uri};

use crate::{prelude::*, util::MethodExt};

pub(super) fn register(r: &mut Routes) {
    let meta = Compat::metadata();
    r.route(
        meta.path,
        axum::routing::on(meta.method.to_filter(), execute),
    );
    r.path(meta.path, Compat::path_item());
}

// Only the selected adapter interprets its own query and headers. Pass the
// body through untouched so multipart files stream to the bounded parser.
async fn execute(uri: Uri, headers: HeaderMap, req: Req<Compat>) -> Result<http::Response<Body>> {
    let response = match req.inner().service.as_str() {
        "discord" => discord::execute(req, &uri).await?,
        "github" => github::execute(req, &headers).await?,
        "slack" => slack::execute(req).await?,
        _ => return Err(ApiError::from_code(ErrorCode::InvalidWebhookService).into()),
    };
    Ok(response.encode())
}
