use std::ops::ControlFlow;

use async_trait::async_trait;
use bytes::Bytes;
use lamprey_common::v1::types::{EmbedType, Mime};
use url::Url;

use crate::{
    Plugin, PluginHttp, Unfurler,
    plugin::{Head, HttpSink, UnfurlResult},
    unfurler::{EmbedGeneration, UnfurlerBuilder},
    util::{EmbedGenerationTemplate, EmbedMedia, EmbedMediaPending},
};

/// a plugin which handles links to media files
#[derive(Debug, Default)]
pub struct DirectMediaPlugin {
    _nope: (), // prevent users from manually constructing
}

impl Plugin for DirectMediaPlugin {
    fn register(self, builder: UnfurlerBuilder) -> UnfurlerBuilder {
        builder.add_plugin_http(self)
    }
}

#[async_trait]
impl PluginHttp for DirectMediaPlugin {
    async fn accept(&self, _unfurler: &Unfurler, head: &Head<'_>) -> Option<Box<dyn HttpSink>> {
        let content_type = head
            .headers
            .get(reqwest::header::CONTENT_TYPE)?
            .to_str()
            .ok()?;
        if !["image/", "video/", "audio/"]
            .iter()
            .any(|prefix| content_type.starts_with(*prefix))
        {
            return None;
        }
        Some(Box::new(DirectMediaSink {
            url: head.url.clone(),
            mime: content_type
                .parse()
                .unwrap_or_else(|_| "application/octet-stream".parse().unwrap()),
        }))
    }
}

struct DirectMediaSink {
    url: Url,
    mime: Mime,
}

#[async_trait]
impl HttpSink for DirectMediaSink {
    async fn push(&mut self, _chunk: Bytes) -> ControlFlow<UnfurlResult> {
        // Don't read an entire direct GIF twice or lose it to the HTML size cap.
        // The importer enforces the media size limit and sniffs the actual bytes.
        if self.mime.is_gif() {
            return ControlFlow::Break(self.result());
        }
        ControlFlow::Continue(())
    }

    async fn finish(self: Box<Self>) -> UnfurlResult {
        self.result()
    }
}

impl DirectMediaSink {
    fn result(&self) -> UnfurlResult {
        let media: EmbedMedia = EmbedMediaPending::new(self.url.clone())
            .mime_guess(self.mime.clone())
            .into();

        let embed = EmbedGeneration {
            embed: EmbedGenerationTemplate {
                ty: EmbedType::Media,
                url: Some(self.url.clone()),
                canonical_url: Some(self.url.clone()),
                media: Some(media),
                title: None,
                description: None,
                color: None,
                thumbnail: None,
                author_name: None,
                author_url: None,
                author_avatar: None,
                site_name: None,
                site_avatar: None,
            },
        };

        UnfurlResult {
            embeds: vec![embed],
            errors: vec![],
            stop: true,
        }
    }
}
