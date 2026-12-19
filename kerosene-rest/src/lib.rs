pub mod endpoints;
#[cfg(feature = "frontend")]
pub mod html;
mod util;

pub use util::ratelimit;
pub use util::request::Req;
pub use util::routes::Routes;

pub(crate) mod prelude {
    pub(crate) use crate::util::{Globals, Req, Routes, export_routes};
    pub(crate) use common::util::routes::Endpoint;
    pub(crate) use common::v1::routes;
    pub(crate) use kerosene_core::error::ServerError as Error;
    pub(crate) use kerosene_core::error::ServerResult as Result;
    pub(crate) use kerosene_core::prelude::*;
    pub(crate) use lamprey_backend_core::error::LegacyErrorExt;
    pub(crate) use lamprey_macros::handler_new as handler;
    pub(crate) use std::sync::Arc;
    pub(crate) use validator::Validate;
}
