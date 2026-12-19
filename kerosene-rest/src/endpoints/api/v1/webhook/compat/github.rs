use common::v1::routes::webhook_execute_compat as compat;

use crate::prelude::*;

pub(super) async fn execute(
    _req: Req<compat::Endpoint>,
    _headers: &http::HeaderMap,
) -> Result<compat::Response> {
    Err(Error::Unimplemented)
}
