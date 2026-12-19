//! Browser policies apply to the final response, including errors and redirects.
//! HSTS belongs at the TLS terminator, not on the plain HTTP listener.

use axum::response::{Html, IntoResponse, Response};
use http::{HeaderValue, StatusCode, header};

use crate::{Error, Result};

/// Redex sites run on their own origin and can be embedded in the script editor.
/// Mark actual script responses, never infer this from request or response headers.
#[derive(Clone, Copy)]
pub(crate) struct RedexResponse;

const DEFAULT_CSP: &str = "upgrade-insecure-requests; default-src 'none'; base-uri 'none'; \
    frame-ancestors 'none'; form-action 'none'; frame-src 'none'; img-src 'self'; media-src 'self'";

pub(super) async fn headers(mut response: Response) -> Response {
    let redex = response.extensions().get::<RedexResponse>().is_some();
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if !redex {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            "permissions-policy",
            HeaderValue::from_static(
                "camera=(self), microphone=(self), display-capture=(self), geolocation=(), payment=(), usb=()",
            ),
        );
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_static(DEFAULT_CSP));
    }
    response
}

/// Only the built-in landing pages can use their inline stylesheet. Uploaded
/// HTML and SVG on the same media host keep the restrictive default policy.
pub(crate) fn landing(
    template: &'static str,
    html_url: &str,
    status: StatusCode,
) -> Result<Response> {
    let nonce = nanoid::nanoid!(24);
    let rendered = minijinja::Environment::new()
        .render_named_str(
            "landing.html",
            template,
            minijinja::context! { html_url, nonce => &nonce },
        )
        .map_err(|e| Error::Internal(format!("failed to render landing page: {e}")))?;
    let policy = format!("{DEFAULT_CSP}; style-src 'nonce-{nonce}'");
    Ok((
        status,
        [(header::CONTENT_SECURITY_POLICY, policy)],
        Html(rendered),
    )
        .into_response())
}

pub(super) async fn docs() -> Response {
    // Scalar injects styles and fetches the spec from the current origin.
    scripted_html(
        include_str!("../html/scalar.html"),
        "style-src 'self' 'unsafe-inline'; connect-src 'self'; font-src 'self' data:; img-src 'self' data:",
    )
}

pub(crate) fn oauth_success() -> Response {
    // The popup needs window.opener to notify its caller.
    scripted_html(include_str!("../html/oauth.html"), "img-src 'self'")
}

fn scripted_html(template: &'static str, extra: &str) -> Response {
    let nonce = nanoid::nanoid!(24);
    let policy = format!(
        "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; \
        form-action 'none'; script-src 'nonce-{nonce}'; {extra}"
    );
    (
        [(header::CONTENT_SECURITY_POLICY, policy)],
        Html(template.replace("__CSP_NONCE__", &nonce)),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    #[tokio::test]
    async fn default_policy_covers_errors_and_untrusted_html() {
        for response in [
            StatusCode::NOT_FOUND.into_response(),
            Html("uploaded").into_response(),
        ] {
            let response = headers(response).await;
            let h = response.headers();
            assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
            assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
            assert!(h.contains_key("permissions-policy"));
            assert_eq!(h[header::CONTENT_SECURITY_POLICY], DEFAULT_CSP);
        }
    }

    #[tokio::test]
    async fn redex_sites_choose_their_own_framing_and_script_policies() {
        let mut site = Html("site").into_response();
        site.extensions_mut().insert(RedexResponse);
        let site = headers(site).await;
        let h = site.headers();
        assert!(!h.contains_key(header::CONTENT_SECURITY_POLICY));
        assert!(!h.contains_key(header::X_FRAME_OPTIONS));
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }

    #[tokio::test]
    async fn only_template_scripts_receive_fresh_nonces() {
        let mut previous = String::new();
        for (page, count) in [
            (docs().await, 2),
            (oauth_success(), 1),
            (oauth_success(), 1),
        ] {
            let page = headers(page).await;
            let policy = page.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            let nonce = policy
                .split_once("script-src 'nonce-")
                .unwrap()
                .1
                .split('\'')
                .next()
                .unwrap();
            assert_ne!(nonce, previous);
            previous = nonce.to_owned();
            let body = to_bytes(page.into_body(), usize::MAX).await.unwrap();
            let html = std::str::from_utf8(&body).unwrap();
            assert_eq!(
                html.matches(&format!(r#"<script nonce="{previous}""#))
                    .count(),
                count
            );
            assert_eq!(html.matches("<script").count(), count);
        }
    }
}
