use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use common::v1::routes;
use common::v1::types::federation::{
    FederationEpoch, Hostname, ServerConnectResponse, ServerKey, ServerKeys, ServerPingResponse,
    ServerSyncResponse,
};
use common::v1::types::misc::ServerReq;
use lamprey_macros::handler;
use utoipa_axum::router::OpenApiRouter;

use crate::prelude::*;
use crate::routes::util::auth::Auth4;
use crate::{ServerState, routes2};

/// Server keys get
///
/// Get the signing keys of a server
#[handler(routes::server_keys_get)]
async fn server_keys_get(
    State(globals): State<Globals>,
    req: routes::server_keys_get::Request,
) -> Result<impl IntoResponse> {
    let srv = globals.services();
    srv.federation.ensure_enabled()?;

    let local_hostname = globals
        .config()
        .hostname2()
        .map_err(|err| Error::Internal(err.to_string()))?;

    let requested = match &req.hostname {
        ServerReq::ServerName(name) => name.as_str(),
        ServerReq::ServerHost => local_hostname.as_ref(),
        ServerReq::ServerClient => {
            // TODO: let servers see what we think their keys are?
            return Err(Error::Unimplemented);
        }
    };

    if requested != local_hostname.as_ref() {
        // TODO: use this server as a notary
        return Err(Error::Unimplemented);
    }

    let local_keys = srv.federation.get_all_local_keys().await;

    let keys: Vec<ServerKey> = local_keys
        .iter()
        .map(|local_key| local_key.sign(&local_hostname))
        .collect();

    Ok(Json(ServerKeys {
        hostname: local_hostname.to_string(),
        keys,
    }))
}

/// Server connect
#[handler(routes::server_connect)]
async fn server_connect(
    State(globals): State<Globals>,
    req: routes::server_connect::Request,
    auth: Auth4,
) -> Result<impl IntoResponse> {
    let srv = globals.services();
    srv.federation.ensure_enabled()?;

    let origin = auth.ensure_origin()?;

    let local_hostname = globals
        .config()
        .hostname2()
        .map_err(|err| Error::Internal(err.to_string()))?;

    let target = match &req.hostname {
        ServerReq::ServerName(name) => name.as_str(),
        ServerReq::ServerHost => local_hostname.as_ref(),
        ServerReq::ServerClient => {
            return Err(Error::BadRequest("invalid target hostname".to_string()));
        }
    };

    if target != local_hostname.as_ref() {
        return Err(Error::BadRequest("wrong target hostname".to_string()));
    }

    // register server by connecting back to establish mutual sync
    srv.federation.connect(origin.clone()).await?;

    Ok(Json(ServerConnectResponse {}))
}

/// Server sync handle
///
/// Handle MessageSync events. used to proxy events to connected clients.
#[handler(routes::server_sync_handle)]
async fn server_sync_handle(
    State(globals): State<Globals>,
    req: routes::server_sync_handle::Request,
    auth: Auth4,
) -> Result<impl IntoResponse> {
    let srv = globals.services();
    srv.federation.ensure_enabled()?;

    let _origin = auth.ensure_origin()?;
    srv.federation.handle_sync(req.sync).await?;
    Ok(Json(ServerSyncResponse {
        // TODO: return actual epoch
        epoch: FederationEpoch(0),
    }))
}

/// Server ping
///
/// Check if a server is alive.
#[handler(routes::server_ping)]
async fn server_ping(
    State(globals): State<Globals>,
    req: routes::server_ping::Request,
    auth: Auth4,
) -> Result<impl IntoResponse> {
    let srv = globals.services();
    srv.federation.ensure_enabled()?;

    let origin = auth.origin();
    let is_federated = origin.is_some();

    let local_hostname = globals
        .config()
        .hostname2()
        .map_err(|err| Error::Internal(err.to_string()))?;

    let target = match &req.hostname {
        ServerReq::ServerName(name) => name.as_str(),
        ServerReq::ServerHost => local_hostname.as_ref(),
        ServerReq::ServerClient => {
            if let Some(origin) = origin {
                origin.as_ref()
            } else {
                return Err(Error::BadRequest(
                    "ServerClient requires federation auth".to_string(),
                ));
            }
        }
    };

    if target != local_hostname.as_ref() {
        // NOTE: federated should always be true since this is a server -> server ping (client -> server -> server)
        let federated = srv
            .federation
            .ping(Hostname::new(target.to_string())?)
            .await?;
        return Ok(Json(ServerPingResponse { federated }));
    }

    Ok(Json(ServerPingResponse {
        federated: is_federated,
    }))
}

async fn require_federation_enabled(
    State(s): State<Arc<ServerState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response> {
    s.services().federation.ensure_enabled()?;
    Ok(next.run(req).await)
}

pub fn routes(s: Arc<ServerState>) -> OpenApiRouter<Arc<ServerState>> {
    OpenApiRouter::new()
        .routes(routes2!(server_keys_get))
        .routes(routes2!(server_connect))
        .routes(routes2!(server_sync_handle))
        .routes(routes2!(server_ping))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&s),
            crate::routes::util::federation_auth_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            s,
            require_federation_enabled,
        ))
}
