use async_trait::async_trait;
use lamprey_common::v1::types::EmbedType;
use serde::Deserialize;
use url::Url;

use crate::{
    Plugin, PluginUrl, Unfurler,
    plugin::UnfurlResult,
    unfurler::{EmbedGeneration, UnfurlerBuilder},
    util::{EmbedGenerationTemplate, EmbedMediaPending},
};

#[derive(Debug, Default)]
pub struct YouTubePlugin {
    _private: (),
}

impl Plugin for YouTubePlugin {
    fn register(self, builder: UnfurlerBuilder) -> UnfurlerBuilder {
        builder.add_plugin_url(self)
    }
}

fn oembed_url(url: &Url) -> Option<Url> {
    if !matches!(url.scheme(), "http" | "https") || url.port().is_some() {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let id = match url.host_str()? {
        "youtu.be" => path.strip_prefix('/')?.into(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => match path {
            "/watch" => url.query_pairs().find(|(k, _)| k == "v")?.1,
            _ => path
                .strip_prefix("/shorts/")
                .or_else(|| path.strip_prefix("/live/"))
                .or_else(|| path.strip_prefix("/embed/"))?
                .into(),
        },
        _ => return None,
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }

    // Only send the video ID. Keep timestamps and playlists on the original link.
    let watch = format!("https://www.youtube.com/watch?v={id}");
    Url::parse_with_params(
        "https://www.youtube.com/oembed",
        [("url", watch.as_str()), ("format", "json")],
    )
    .ok()
}

#[derive(Deserialize)]
struct Video {
    title: String,
    author_name: String,
    thumbnail_url: Option<Url>,
}

#[async_trait]
impl PluginUrl for YouTubePlugin {
    async fn handle(&self, unfurler: &Unfurler, url: &Url) -> UnfurlResult {
        let Some(endpoint) = oembed_url(url) else {
            return UnfurlResult::skip();
        };
        let response = unfurler.http_client().get(endpoint).send().await;
        let response = match response.and_then(reqwest::Response::error_for_status) {
            Ok(r) => r,
            Err(e) => return UnfurlResult::error(e.into()),
        };
        let video = match response.json::<Video>().await {
            Ok(v) if !v.title.trim().is_empty() => v,
            Ok(_) => return UnfurlResult::skip(),
            Err(e) => return UnfurlResult::error(e.into()),
        };
        let embed = EmbedGenerationTemplate {
            ty: EmbedType::Link,
            url: Some(url.clone()),
            canonical_url: None,
            title: Some(video.title),
            author_name: Some(video.author_name),
            author_url: None,
            site_name: Some("YouTube".into()),
            site_avatar: None,
            author_avatar: None,
            description: None,
            color: "#ff0033".parse().ok(),
            media: None,
            thumbnail: video
                .thumbnail_url
                .map(|u| EmbedMediaPending::new(u).into()),
        };
        UnfurlResult {
            embeds: vec![EmbedGeneration { embed }],
            errors: vec![],
            stop: true,
        }
    }
}
