#[cfg(test)]
mod tests;

use common::util::body::Body;
use common::v1::routes::webhook_execute_compat as compat;
use common::v1::types::{EmbedCreate, MessageCreate, ParseMentions, misc::Color};
use serde::Deserialize;
use url::Url;

use crate::{prelude::*, util::headers::ContentType};

const MAX_PAYLOAD: usize = 256 * 1024;

#[derive(Deserialize)]
struct SlackPayload {
    text: Option<String>,
    #[serde(default)]
    blocks: Vec<Block>,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Header {
        text: Text,
    },
    Section {
        text: Option<Text>,
        #[serde(default)]
        fields: Vec<Text>,
    },
    Context {
        elements: Vec<Text>,
    },
    Markdown {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Text {
    #[serde(alias = "alt_text")]
    text: String,
}

#[derive(Deserialize)]
struct Attachment {
    title: Option<String>,
    title_link: Option<Url>,
    author_name: Option<String>,
    color: Option<String>,
    pretext: Option<String>,
    text: Option<String>,
    fallback: Option<String>,
    footer: Option<String>,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Field {
    title: Option<String>,
    value: String,
}

impl SlackPayload {
    fn into_message(self) -> ApiResult<MessageCreate> {
        let mut message = MessageCreate {
            content: block_text(self.blocks).or_else(|| nonempty(self.text)),
            mentions: ParseMentions::nothing(),
            ..Default::default()
        };
        for attachment in self.attachments {
            if let Some(embed) = attachment.into_embed()? {
                message.embeds.push(embed);
            }
        }
        if message.is_empty() {
            return Err(invalid());
        }
        message.validate().map_err(|_| invalid())?;
        Ok(message)
    }
}

impl Attachment {
    fn into_embed(self) -> ApiResult<Option<EmbedCreate>> {
        let title = nonempty(self.title);
        let mut lines = Vec::new();
        lines.extend(nonempty(self.pretext));
        lines.extend(block_text(self.blocks).or_else(|| nonempty(self.text)));
        for field in self.fields {
            lines.push(match nonempty(field.title) {
                Some(title) => format!("**{title}**: {}", field.value),
                None => field.value,
            });
        }
        lines.extend(nonempty(self.footer));
        let mut description = nonempty(Some(lines.join("\n")));
        if title.is_none() && description.is_none() {
            description = nonempty(self.fallback);
            if description.is_none() {
                return Ok(None);
            }
        }
        if self.title_link.as_ref().is_some_and(|url| {
            !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 4096
        }) {
            return Err(invalid());
        }
        let embed = EmbedCreate {
            title,
            url: self.title_link,
            description,
            author_name: nonempty(self.author_name),
            color: self.color.as_deref().and_then(attachment_color),
            ..Default::default()
        };
        embed.validate().map_err(|_| invalid())?;
        Ok(Some(embed))
    }
}

pub(super) async fn execute(req: Req<compat::Endpoint>) -> Result<compat::Response> {
    let srv = req.services();
    let body = req.into_inner();
    let webhook = srv
        .webhook
        .get_with_token(body.webhook_id, &body.token)
        .await
        .cast_internal()?;
    if ContentType::from_header_value(&body.content_type) != ContentType::Json {
        return Err(invalid().into());
    }
    let bytes = axum::body::to_bytes(axum::body::Body::new(body.body), MAX_PAYLOAD)
        .await
        .map_err(|_| invalid())?;
    let payload: SlackPayload = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let message = payload.into_message()?;
    srv.channels
        .get(webhook.channel_id, None)
        .await
        .cast_internal()?
        .ensure_has_text()?;
    srv.messages
        .create_as_webhook(webhook.channel_id, (*webhook.id).into(), message, None)
        .await
        .cast_internal()?;
    Ok(compat::Response {
        status: http::StatusCode::OK,
        content_type: Some("text/plain; charset=utf-8".into()),
        body: Body::from("ok"),
    })
}

fn block_text(blocks: Vec<Block>) -> Option<String> {
    let mut lines = Vec::new();
    for block in blocks {
        match block {
            Block::Header { text } => lines.push(text.text),
            Block::Section { text, fields } => {
                lines.extend(text.into_iter().chain(fields).map(|field| field.text));
            }
            Block::Context { elements } => lines.extend(elements.into_iter().map(|item| item.text)),
            Block::Markdown { text } => lines.push(text),
            Block::Other => {}
        }
    }
    nonempty(Some(lines.join("\n")))
}

fn attachment_color(value: &str) -> Option<Color> {
    let hex = match value {
        "good" => "36a64f",
        "warning" => "daa038",
        "danger" => "a30200",
        other => other.strip_prefix('#').unwrap_or(other),
    };
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    format!("#{hex}").parse().ok()
}

fn nonempty(text: Option<String>) -> Option<String> {
    text.filter(|s| !s.trim().is_empty())
}

fn invalid() -> ApiError {
    ApiError::with_message(
        ErrorCode::InvalidData,
        "Invalid Slack webhook payload".into(),
    )
}
