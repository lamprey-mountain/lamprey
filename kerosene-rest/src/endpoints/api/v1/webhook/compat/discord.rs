#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use common::util::body::Body;
use common::v1::routes::webhook_execute_compat as compat;
use common::v1::types::{
    EmbedCreate, MessageAttachmentCreate, MessageAttachmentCreateType, MessageCreate,
    ParseMentions, UserId,
};
use common::v2::types::media::{MediaCreate, MediaCreateSource, MediaReference, MediaStatus};
use futures::{StreamExt, stream};
use http::StatusCode;
use lamprey_backend_services::services::media::{Import, ServiceMedia};
use multer::{Constraints, Multipart, SizeLimit};
use serde::Deserialize;
use url::Url;

use crate::{prelude::*, util::headers::ContentType};

const MAX_JSON: usize = 128 * 1024;

#[derive(Default, Deserialize)]
struct DiscordPayload {
    content: Option<String>,
    #[serde(default)]
    embeds: Vec<DiscordEmbed>,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

#[derive(Deserialize)]
struct DiscordEmbed {
    title: Option<String>,
    description: Option<String>,
    url: Option<Url>,
    color: Option<u32>,
    image: Option<EmbedMedia>,
    thumbnail: Option<EmbedMedia>,
    author: Option<Author>,
    footer: Option<Footer>,
    #[serde(default)]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct EmbedMedia {
    url: String,
}

#[derive(Deserialize)]
struct Author {
    name: String,
    url: Option<Url>,
    icon_url: Option<String>,
}

#[derive(Deserialize)]
struct Footer {
    text: String,
}

#[derive(Deserialize)]
struct Field {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Attachment {
    id: serde_json::Value,
    filename: Option<String>,
    description: Option<String>,
}

struct Upload {
    filename: String,
    bytes: Bytes,
}

struct PreparedUpload {
    import: Import,
    bytes: Bytes,
    embedded: bool,
}

impl DiscordPayload {
    fn into_message(
        self,
        mut files: BTreeMap<u64, Upload>,
        author: UserId,
    ) -> ApiResult<(MessageCreate, Vec<PreparedUpload>)> {
        if self
            .content
            .as_ref()
            .is_some_and(|s| s.chars().count() > 2000)
            || self.embeds.len() > 10
        {
            return Err(invalid());
        }
        let mut message = MessageCreate {
            content: self.content.filter(|s| !s.trim().is_empty()),
            mentions: ParseMentions::nothing(),
            ..Default::default()
        };

        // Metadata and files may arrive in either order. Never accept existing
        // Lamprey media IDs or import anything before checking the entire batch.
        let mut uploads = Vec::new();
        for attachment in self.attachments {
            let index = attachment
                .id
                .as_u64()
                .or_else(|| attachment.id.as_str()?.parse().ok())
                .ok_or_else(invalid)?;
            let mut file = files.remove(&index).ok_or_else(invalid)?;
            if let Some(name) = attachment.filename {
                file.filename = name;
            }
            uploads.push(file.prepare(author, attachment.description)?);
        }
        for file in files.into_values() {
            uploads.push(file.prepare(author, None)?);
        }
        for embed in self.embeds {
            message.embeds.push(embed.into_embed(&mut uploads)?);
        }
        if message.is_empty() && uploads.is_empty() {
            return Err(invalid());
        }
        Ok((message, uploads))
    }
}

impl DiscordEmbed {
    fn into_embed(self, uploads: &mut [PreparedUpload]) -> ApiResult<EmbedCreate> {
        if self.fields.len() > 25 || self.color.is_some_and(|c| c > 0xffffff) {
            return Err(invalid());
        }
        let mut lines = Vec::new();
        if let Some(description) = self.description {
            lines.push(description);
        }
        for field in self.fields {
            lines.push(format!("**{}**: {}", field.name, field.value));
        }
        if let Some(footer) = self.footer {
            lines.push(footer.text);
        }
        let (author_name, author_url, icon_url) = match self.author {
            Some(author) => (Some(author.name), author.url, author.icon_url),
            None => (None, None, None),
        };
        for url in self.url.iter().chain(&author_url) {
            if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 4096 {
                return Err(invalid());
            }
        }
        let embed = EmbedCreate {
            title: self.title,
            description: (!lines.is_empty()).then(|| lines.join("\n")),
            url: self.url,
            color: self
                .color
                .map(|c| format!("#{c:06x}").parse())
                .transpose()?,
            author_name,
            author_url,
            media: embed_media(self.image.map(|m| m.url), uploads)?,
            thumbnail: embed_media(self.thumbnail.map(|m| m.url), uploads)?,
            author_avatar: embed_media(icon_url, uploads)?,
        };
        if !has_content(&embed) {
            return Err(invalid());
        }
        embed.validate().map_err(|_| invalid())?;
        Ok(embed)
    }
}

impl Upload {
    fn prepare(self, author: UserId, alt: Option<String>) -> ApiResult<PreparedUpload> {
        if self.bytes.is_empty() || self.filename.contains(['/', '\\', '\0']) {
            return Err(invalid());
        }
        let create = MediaCreate {
            strip_exif: true,
            source: MediaCreateSource::Upload {
                size: Some(self.bytes.len() as u64),
                filename: self.filename,
            },
            alt,
        };
        create.validate().map_err(|_| invalid())?;
        Ok(PreparedUpload {
            import: Import::new(author).merge(create),
            bytes: self.bytes,
            embedded: false,
        })
    }
}

#[derive(Deserialize)]
struct DiscordQuery {
    #[serde(default)]
    wait: bool,
}

pub(super) async fn execute(
    req: Req<compat::Endpoint>,
    uri: &http::Uri,
) -> Result<compat::Response> {
    let srv = req.services();
    let query = axum::extract::Query::<DiscordQuery>::try_from_uri(uri).map_err(|_| invalid())?;
    let max_file_size = req.globals().config().media.max_size;
    let body = req.into_inner();
    let webhook = srv
        .webhook
        .get_with_token(body.webhook_id, &body.token)
        .await
        .cast_internal()?;
    srv.channels
        .get(webhook.channel_id, None)
        .await
        .cast_internal()?
        .ensure_has_text()?;
    let author: UserId = (*webhook.id).into();

    let (payload, files) = parse_body(&body.content_type, body.body, max_file_size).await?;
    let (mut message, uploads) = payload.into_message(files, author)?;
    for upload in uploads {
        let mut item = srv
            .media
            .import_from_bytes(upload.import, upload.bytes)
            .await
            .cast_internal()?;
        let media = item.ready().await;
        if media.status != MediaStatus::Uploaded {
            return Err(invalid().into());
        }
        if upload.embedded {
            continue;
        }
        message.attachments.push(MessageAttachmentCreate {
            ty: MessageAttachmentCreateType::Media {
                media: MediaReference::Media { media_id: media.id },
                filename: None,
                alt: None,
            },
            spoiler: media.filename.starts_with("SPOILER_"),
        });
    }
    // The message registry needs concrete IDs even for URL-backed embeds.
    let slots = message
        .embeds
        .iter_mut()
        .flat_map(|e| [&mut e.media, &mut e.thumbnail, &mut e.author_avatar]);
    stream::iter(slots)
        .for_each_concurrent(3, |slot| download(&srv.media, author, slot))
        .await;
    message.embeds.retain(has_content);
    if message.is_empty() {
        return Err(invalid().into());
    }
    let message = srv
        .messages
        .create_as_webhook(webhook.channel_id, author, message, None)
        .await
        .cast_internal()?;
    if query.wait {
        Ok(compat::Response {
            status: StatusCode::OK,
            content_type: Some("application/json".into()),
            body: Body::from(serde_json::to_vec(&message).map_err(ServerError::internal)?),
        })
    } else {
        Ok(compat::Response {
            status: StatusCode::NO_CONTENT,
            content_type: None,
            body: Body::empty(),
        })
    }
}

fn embed_media(
    raw: Option<String>,
    uploads: &mut [PreparedUpload],
) -> ApiResult<Option<MediaReference>> {
    let Some(raw) = raw else { return Ok(None) };
    if let Some(name) = raw.strip_prefix("attachment://") {
        // Match the final filename, not the multipart field number. Media IDs
        // are single-use: reject ambiguous or repeated references up front.
        let name = percent_encoding::percent_decode_str(name)
            .decode_utf8()
            .map_err(|_| invalid())?;
        let mut matches = uploads
            .iter_mut()
            .filter(|u| u.import.filename.as_deref() == Some(name.as_ref()));
        let upload = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() || upload.embedded {
            return Err(invalid());
        }
        upload.embedded = true;
        return Ok(Some(MediaReference::new(upload.import.media_id)));
    }
    let url = Url::parse(&raw).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.as_str().len() > 4096
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(Some(MediaReference::new_download(url)))
}

fn has_content(embed: &EmbedCreate) -> bool {
    embed.media.is_some()
        || embed.thumbnail.is_some()
        || [&embed.title, &embed.description, &embed.author_name]
            .into_iter()
            .flatten()
            .any(|s| !s.trim().is_empty())
}

// Like native embeds, a failed remote preview shouldn't drop the text.
async fn download(media: &ServiceMedia, author: UserId, slot: &mut Option<MediaReference>) {
    let Some(MediaReference::Url { source_url }) = slot else {
        return;
    };
    let mut import = Import::new(author);
    import.strip_exif = true;
    *slot = match media.import_from_url(import, source_url).await {
        Ok(mut item) => {
            let media = item.ready().await;
            (media.status == MediaStatus::Uploaded).then(|| MediaReference::new(media.id))
        }
        Err(_) => None,
    };
}

async fn parse_body(
    content_type: &str,
    body: Body,
    max_file_size: u64,
) -> ApiResult<(DiscordPayload, BTreeMap<u64, Upload>)> {
    let mut files = BTreeMap::new();
    match ContentType::from_header_value(content_type) {
        ContentType::Json => {
            let bytes = axum::body::to_bytes(axum::body::Body::new(body), MAX_JSON)
                .await
                .map_err(|_| invalid())?;
            return Ok((
                serde_json::from_slice(&bytes).map_err(|_| invalid())?,
                files,
            ));
        }
        ContentType::Multipart => {}
        _ => return Err(invalid()),
    }
    let boundary = multer::parse_boundary(content_type).map_err(|_| invalid())?;
    let limit = SizeLimit::new()
        .whole_stream(max_file_size.min(25 * 1024 * 1024) + 2 * MAX_JSON as u64)
        .per_field(max_file_size)
        .for_field("payload_json", MAX_JSON as u64);
    let mut parts = Multipart::with_constraints(
        body.into_data_stream(),
        boundary,
        Constraints::new().size_limit(limit),
    );
    let mut payload = None;
    while let Some(field) = parts.next_field().await.map_err(|_| invalid())? {
        let name = field.name().ok_or_else(invalid)?;
        if name == "payload_json" && payload.is_none() {
            let bytes = field.bytes().await.map_err(|_| invalid())?;
            payload = Some(serde_json::from_slice(&bytes).map_err(|_| invalid())?);
        } else {
            let index = name
                .strip_prefix("files[")
                .and_then(|n| n.strip_suffix(']'))
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or_else(invalid)?;
            if files.len() == 10 || files.contains_key(&index) {
                return Err(invalid());
            }
            let filename = field.file_name().unwrap_or("file").to_owned();
            let bytes = field.bytes().await.map_err(|_| invalid())?;
            files.insert(index, Upload { filename, bytes });
        }
    }
    Ok((payload.unwrap_or_default(), files))
}

fn invalid() -> ApiError {
    ApiError::with_message(
        ErrorCode::InvalidData,
        "Invalid Discord webhook payload".into(),
    )
}
