//! Built-in HTML pages. All templates use HTML autoescaping and receive the
//! same per-response nonce that their policy authorizes.

pub(crate) mod csp;

use std::sync::LazyLock;

use axum::response::{Html, IntoResponse, Response};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderValue, StatusCode, header};
use minijinja::{Environment, context};

use crate::prelude::{Error, Result};

pub(crate) static TEMPLATES: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    for (name, source) in [
        ("media_root.html", include_str!("media_root.html")),
        ("redex_root.html", include_str!("redex_root.html")),
        ("redex_not_found.html", include_str!("redex_not_found.html")),
        ("oauth.html", include_str!("oauth.html")),
        ("scalar.html", include_str!("scalar.html")),
        ("meta.html", include_str!("meta.html")),
        ("title.html", "<title>{{ title }}</title>"),
    ] {
        env.add_template(name, source)
            .expect("invalid built-in HTML template");
    }
    env
});

/// Fallback for responses without an explicit policy, including user uploads.
pub fn default_csp() -> HeaderValue {
    static POLICY: LazyLock<HeaderValue> =
        LazyLock::new(|| HeaderValue::from_maybe_shared(csp::media()).expect("valid built-in CSP"));
    POLICY.clone()
}

pub fn media_root(html_url: &str) -> Result<Response> {
    page(
        "media_root.html",
        StatusCode::NOT_FOUND,
        Some(html_url),
        csp::landing,
    )
}

pub fn redex_root(html_url: &str) -> Result<Response> {
    page(
        "redex_root.html",
        StatusCode::OK,
        Some(html_url),
        csp::landing,
    )
}

pub fn redex_not_found(html_url: &str) -> Result<Response> {
    page(
        "redex_not_found.html",
        StatusCode::NOT_FOUND,
        Some(html_url),
        csp::landing,
    )
}

pub async fn docs() -> Result<Response> {
    page("scalar.html", StatusCode::OK, None, csp::docs)
}

pub fn oauth_success() -> Result<Response> {
    page("oauth.html", StatusCode::OK, None, csp::oauth)
}

fn page(
    name: &str,
    status: StatusCode,
    html_url: Option<&str>,
    policy: fn(&str) -> String,
) -> Result<Response> {
    let nonce = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 18]>());
    let html = TEMPLATES
        .get_template(name)
        .and_then(|template| template.render(context! { html_url, nonce => &nonce }))
        .map_err(Error::internal)?;
    Ok((
        status,
        [(header::CONTENT_SECURITY_POLICY, policy(&nonce))],
        Html(html),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    #[tokio::test]
    async fn landing_pages_escape_links_and_only_authorize_their_stylesheet() {
        let url = r#"https://chat.example.com/"><script>"#;
        for (page, status) in [
            (media_root(url), StatusCode::NOT_FOUND),
            (redex_root(url), StatusCode::OK),
            (redex_not_found(url), StatusCode::NOT_FOUND),
        ] {
            let page = page.unwrap();
            assert_eq!(page.status(), status);
            assert_eq!(
                page.headers()[header::CONTENT_TYPE],
                "text/html; charset=utf-8"
            );
            let policy = page.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            assert!(!policy.contains("script-src"));
            let nonce = policy
                .split_once("style-src 'nonce-")
                .unwrap()
                .1
                .trim_end_matches('\'')
                .to_owned();
            assert!(!nonce.is_empty());
            let body = to_bytes(page.into_body(), usize::MAX).await.unwrap();
            let html = std::str::from_utf8(&body).unwrap();
            assert!(html.contains(&format!(r#"<style nonce="{nonce}">"#)));
            assert!(
                html.replace("&#x2f;", "/")
                    .contains(r#"href="https://chat.example.com/"#)
            );
            assert!(!html.contains("<script>"));
        }
    }

    #[tokio::test]
    async fn only_template_scripts_receive_fresh_nonces() {
        let mut previous = String::new();
        for (page, count) in [
            (docs().await.unwrap(), 2),
            (oauth_success().unwrap(), 1),
            (oauth_success().unwrap(), 1),
        ] {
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
