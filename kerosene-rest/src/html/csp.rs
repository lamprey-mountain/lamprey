//! Policies for built-in pages and untrusted media. Keep the directive syntax
//! here, not in the route handlers or the HTML templates.

use kerosene_core::config::Config;
use url::Url;

const THIS: &str = "'self'";
const NONE: &str = "'none'";

#[derive(Default)]
struct Policy(String);

impl Policy {
    fn locked_down(form_action: &'static str) -> Self {
        Self::default()
            .directive("default-src", [NONE])
            .directive("base-uri", [NONE])
            .directive("frame-ancestors", [NONE])
            .directive("form-action", [form_action])
    }

    fn directive<'a>(
        mut self,
        name: &'static str,
        sources: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        if !self.0.is_empty() {
            self.0.push_str("; ");
        }
        self.0.push_str(name);
        for source in sources {
            self.0.push(' ');
            self.0.push_str(source);
        }
        self
    }

    fn nonce(self, directive: &'static str, nonce: &str) -> Self {
        self.directive(directive, [format!("'nonce-{nonce}'").as_str()])
    }

    fn build(self) -> String {
        self.0
    }
}

/// The UI may be served separately from the API, sync and media origins.
pub(crate) fn frontend(config: &Config) -> String {
    let api = origin(&config.api_url);
    let cdn = origin(&config.cdn_url);
    let socket = websocket_origin(&config.api_url);
    let transport = config.webtransport_url().as_ref().and_then(origin);
    let previews = config.scripts.public_suffix().and_then(|suffix| {
        let suffix = suffix.trim_matches('.');
        let valid = suffix.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        valid.then(|| format!("{}://*.{suffix}", config.api_url.scheme()))
    });
    let connect = [THIS, "blob:"].into_iter().chain(
        [
            api.as_deref(),
            socket.as_deref(),
            cdn.as_deref(),
            transport.as_deref(),
        ]
        .into_iter()
        .flatten(),
    );
    let images = [THIS, "data:", "blob:"].into_iter().chain(cdn.as_deref());
    // playMusic() uses this exact test track, not arbitrary third-party media.
    let media = images
        .clone()
        .chain(["https://dump.celery.eu.org/resoundingly-one-bullsnake.opus"]);

    Policy::locked_down(THIS)
        .directive("script-src", [THIS, "'wasm-unsafe-eval'"])
        .directive("style-src", [THIS, "'unsafe-inline'"]) // Solid uses inline styles.
        .directive("img-src", images)
        .directive("font-src", [THIS, "data:"])
        .directive("manifest-src", [THIS])
        .directive("media-src", media)
        .directive("worker-src", [THIS, "blob:"])
        .directive("connect-src", connect)
        .directive("frame-src", [THIS].into_iter().chain(previews.as_deref()))
        .build()
}

pub(super) fn media() -> String {
    media_policy().build()
}

pub(super) fn landing(nonce: &str) -> String {
    // Never grant this stylesheet exception to uploaded HTML or SVG.
    media_policy().nonce("style-src", nonce).build()
}

pub(super) fn docs(nonce: &str) -> String {
    // Scalar injects styles and fetches the spec from the current origin.
    Policy::locked_down(NONE)
        .nonce("script-src", nonce)
        .directive("style-src", [THIS, "'unsafe-inline'"])
        .directive("connect-src", [THIS])
        .directive("font-src", [THIS, "data:"])
        .directive("img-src", [THIS, "data:"])
        .build()
}

pub(super) fn oauth(nonce: &str) -> String {
    Policy::locked_down(NONE)
        .nonce("script-src", nonce)
        .directive("img-src", [THIS])
        .build()
}

fn media_policy() -> Policy {
    Policy::locked_down(NONE)
        .directive("upgrade-insecure-requests", [])
        .directive("frame-src", [NONE])
        .directive("img-src", [THIS])
        .directive("media-src", [THIS])
}

// A source must be a single origin. Never copy credentials, paths, queries,
// fragments or directive/policy separators into a response header.
fn origin(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (!origin.contains([';', ','])).then_some(origin)
}

// 'self' does not consistently include WebSockets across browsers.
fn websocket_origin(api: &Url) -> Option<String> {
    let mut socket = api.clone();
    socket
        .set_scheme(match api.scheme() {
            "http" => "ws",
            "https" => "wss",
            _ => return None,
        })
        .ok()?;
    origin(&socket)
}
