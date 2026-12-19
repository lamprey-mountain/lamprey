use common::v1::routes::webhook_execute_compat as compat;

use crate::prelude::*;

pub(super) async fn execute(
    _req: Req<compat::Endpoint>,
    _uri: &http::Uri,
) -> Result<compat::Response> {
    Err(Error::Unimplemented)
}
