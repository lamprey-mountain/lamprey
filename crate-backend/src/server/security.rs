//! Browser policies apply to the final response, including errors and redirects.
//! HSTS belongs at the TLS terminator, not on the plain HTTP listener.

use axum::response::Response;
use http::{HeaderValue, header};
use kerosene_rest::html;

/// Redex sites run on their own origin and can be embedded in the script editor.
/// Mark actual script responses, never infer this from request or response headers.
#[derive(Clone, Copy)]
pub(crate) struct RedexResponse;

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
            .or_insert_with(html::default_csp);
    }
    response
}

#[cfg(test)]
mod tests {
    use axum::response::{Html, IntoResponse};
    use http::StatusCode;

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
            assert_eq!(h[header::CONTENT_SECURITY_POLICY], html::default_csp());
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
    async fn page_policy_survives_default_middleware() {
        let page = html::oauth_success().unwrap();
        let policy = page.headers()[header::CONTENT_SECURITY_POLICY].clone();
        let page = headers(page).await;
        assert_eq!(page.headers()[header::CONTENT_SECURITY_POLICY], policy);
    }
}
