use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    middleware,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use common::v1::types::error::{ApiError, ErrorCode};
use http::{HeaderName, StatusCode, header};
use kerosene_core::config::ListenTransport;
use tower_http::{
    catch_panic::CatchPanicLayer, propagate_header::PropagateHeaderLayer,
    sensitive_headers::SetSensitiveHeadersLayer, trace::TraceLayer,
};
use tracing::warn;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

use super::security;
use crate::{
    prelude::*,
    routes::{self, util::redex_http::redex_http},
    server::http::openapi::ApiDoc,
};

mod openapi;
mod util;

/// create an axum router for the api
pub fn create_router_api(globals: Globals) -> Router {
    let kerosene_routes = kerosene_rest::Routes::new_api()
        .with_audit_logging(globals.clone())
        .into_axum_openapi()
        .with_state(globals.clone());

    let state = Arc::new(globals.to_server_state());
    let (router, api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/api", routes::routes(state.clone()).fallback(api_fallback))
        .with_state(state.clone())
        .merge(kerosene_routes)
        .split_for_parts();

    let latest_version = API_VERSIONS.last().copied().unwrap_or("v1");

    let router = with_versioned_api_docs(router, api)
        .route(
            "/api/docs.json",
            get(|| async { Redirect::permanent("/api/v1/openapi.json") }),
        )
        .route(
            "/api/docs",
            get(|| async { Redirect::permanent("/api/v1/openapi") }),
        )
        .route(
            "/api/latest/openapi.json",
            get(move || async move {
                let path = format!("/api/{latest_version}/openapi.json");
                Redirect::permanent(&path)
            }),
        )
        .route(
            "/api/latest/openapi",
            get(move || async move {
                let path = format!("/api/{latest_version}/openapi");
                Redirect::permanent(&path)
            }),
        );

    router
        .layer(middleware::from_fn_with_state(globals.clone(), redex_http))
        .layer(DefaultBodyLimit::max(1024 * 1024 * 16))
        .layer(util::cors())
        .layer(SetSensitiveHeadersLayer::new([header::AUTHORIZATION]))
        // .layer(
        //     TraceLayer::new_for_http().make_span_with(|req: &Request<_>| {
        //         let request_id = req
        //             .headers()
        //             .get("x-request-id")
        //             .and_then(|v| v.to_str().ok())
        //             .unwrap_or("unknown");
        //         tracing::info_span!("http_request", %request_id, method = %req.method(), uri = %req.uri())
        //     }),
        // )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            routes::util::audit_log_middleware,
        ))
        .layer(middleware::from_fn(kerosene_rest::ratelimit::middleware))
    // .layer(SetRequestIdLayer)
}

const API_VERSIONS: &[&str] = &["v1", "v2"];

fn with_versioned_api_docs(router: Router, api: utoipa::openapi::OpenApi) -> Router {
    API_VERSIONS.iter().fold(router, |router, version| {
        let prefix = format!("/api/{version}");
        let mut version_api = api.clone();
        version_api
            .paths
            .paths
            .retain(|path, _| path == &prefix || path.starts_with(&format!("{prefix}/")));

        router
            .route(
                &format!("{prefix}/openapi.json"),
                get(move || async move { Json(version_api) }),
            )
            .route(&format!("{prefix}/openapi"), get(security::docs))
    })
}

/// create an axum router for metrics
pub fn create_router_metrics(globals: Globals) -> Router {
    let state = Arc::new(globals.to_server_state());
    Router::new()
        .route("/metrics", get(routes::metrics::get_metrics))
        .with_state(state)
        // NOTE: what layers do i actually need here?
        .layer(util::cors())
        .layer(SetSensitiveHeadersLayer::new([header::AUTHORIZATION]))
}

/// create an axum router for the media server
pub fn create_router_media(globals: Globals) -> Router {
    let (router, api) = kerosene_rest::Routes::new_media()
        .with_audit_logging(globals.clone())
        .into_axum_openapi()
        .with_state(globals.clone())
        .split_for_parts();

    let html_url = globals.config().html_url.to_string();

    let router = router
        .route("/", get(move || async move { media_root(&html_url) }))
        .route("/api/docs.json", get(|| async { Json(api) }))
        .route("/api/docs", get(security::docs));

    router
        .layer(DefaultBodyLimit::max(1024 * 1024 * 16))
        .layer(util::cors())
        .layer(SetSensitiveHeadersLayer::new([header::AUTHORIZATION]))
        .layer(middleware::from_fn(kerosene_rest::ratelimit::middleware))
}

/// create an axum router for redex http handlers
pub fn create_router_redexes(globals: Globals) -> Router {
    Router::new()
        .layer(middleware::from_fn_with_state(globals.clone(), redex_http))
        .layer(DefaultBodyLimit::max(1024 * 1024 * 16))
        // .layer(util::cors())
        .layer(SetSensitiveHeadersLayer::new([header::AUTHORIZATION]))
        .layer(TraceLayer::new_for_http())
        .layer(middleware::from_fn(kerosene_rest::ratelimit::middleware))
}

pub fn apply_default_middleware(_globals: Globals, router: Router) -> Router {
    // TODO: decide what other layers to apply
    router
        // .layer(DefaultBodyLimit::max(1024 * 1024 * 16))
        // .layer(util::cors())
        // .layer(SetSensitiveHeadersLayer::new([header::AUTHORIZATION]))
        // .layer(TraceLayer::new_for_http())
        // .layer(
        //     TraceLayer::new_for_http().make_span_with(|req: &Request<_>| {
        //         let request_id = req
        //             .headers()
        //             .get("x-request-id")
        //             .and_then(|v| v.to_str().ok())
        //             .unwrap_or("unknown");
        //         tracing::info_span!("http_request", %request_id, method = %req.method(), uri = %req.uri())
        //     }),
        // )
        .layer(PropagateHeaderLayer::new(HeaderName::from_static(
            "x-trace-id",
        )))
        .layer(CatchPanicLayer::new())
        .layer(opentelemetry_instrumentation_tower::http::server::Layer::new())
        .layer(middleware::map_response(security::headers))
}

async fn api_fallback() -> impl IntoResponse {
    Error::from(ApiError::from_code(ErrorCode::NotFound))
}

fn media_root(html_url: &str) -> Result<Response> {
    security::landing(
        include_str!("../html/media_root.html"),
        html_url,
        StatusCode::NOT_FOUND,
    )
}

/// serve an axum router on a transport
pub async fn serve_transport(transport: ListenTransport, router: Router) -> Result<()> {
    match transport {
        ListenTransport::Tcp { address, port } => {
            let listener = tokio::net::TcpListener::bind((address, port)).await?;
            axum::serve(listener, router).await?;
        }
        ListenTransport::Unix { path } => {
            if let Some(p) = path.parent() {
                tokio::fs::create_dir_all(p).await?;
            }
            if path.exists() {
                warn!("deleting existing socket {}", path.display());
                tokio::fs::remove_file(&path).await?;
            }
            let listener = tokio::net::UnixListener::bind(&path)?;
            let res = axum::serve(listener, router).await;
            let _ = tokio::fs::remove_file(path).await;
            res?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    #[tokio::test]
    async fn media_root_returns_404_html() {
        let res = security::headers(media_root("https://chat.example.com/").unwrap()).await;
        let policy = res.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let nonce = policy
            .split_once("style-src 'nonce-")
            .unwrap()
            .1
            .trim_end_matches('\'')
            .to_owned();
        assert!(!policy.contains("script-src"));
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains(&format!(r#"<style nonce="{nonce}">"#)));
        // MiniJinja's HTML escaping also encodes slashes in attribute values.
        assert!(
            body.replace("&#x2f;", "/")
                .contains(r#"href="https://chat.example.com/""#)
        );
    }
}
