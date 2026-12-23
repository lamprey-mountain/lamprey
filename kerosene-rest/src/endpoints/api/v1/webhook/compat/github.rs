#[cfg(test)]
mod tests;

use common::util::body::Body;
use common::v1::routes::webhook_execute_compat as compat;
use common::v1::types::{
    EmbedCreate, MessageCreate, ParseMentions, misc::Color,
    util::truncate::truncate_with_ellipsis,
};
use http::StatusCode;
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use url::Url;

use crate::{prelude::*, util::headers::ContentType};

// GitHub caps webhook payloads at 25 MiB, including the full list of changed paths.
const MAX_PAYLOAD: usize = 25 * 1024 * 1024;
const MAX_SHOWN_COMMITS: usize = 10;
const MAX_URL_LEN: usize = 4096;
const MAX_DESCRIPTION_CHARS: usize = 4096;
// The frontend sets these serialized values directly as CSS `--color`.
// TODO: use theme colors once embed CSS resolves named variants.
const COLOR_GREEN: &str = "#2da44e";
const COLOR_RED: &str = "#cf222e";
const COLOR_PURPLE: &str = "#8250df";
const COLOR_BLUE: &str = "#0969da";

fn hex_color(hex: &str) -> Color {
    hex.parse().expect("valid embed hex color")
}

#[derive(Deserialize)]
struct Push {
    repository: Repository,
    #[serde(rename = "ref")]
    reference: String,
    compare: Url,
    pusher: GitAuthor,
    commits: Commits,
    #[serde(default)]
    created: bool,
    #[serde(default)]
    forced: bool,
    #[serde(default)]
    deleted: bool,
}

struct Commits {
    shown: Vec<Commit>,
    omitted: usize,
}

struct CommitsVisitor;

#[derive(Deserialize)]
struct Commit {
    id: String,
    message: String,
    author: GitAuthor,
    #[serde(default)]
    url: Option<serde_json::Value>,
    #[serde(default)]
    html_url: Option<serde_json::Value>,
}

impl Commit {
    fn markdown_link(&self) -> Option<String> {
        [self.url.as_ref(), self.html_url.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .find_map(markdown_url)
    }
}

struct PreviewLine {
    plain: String,
    linked: Option<String>,
}

fn markdown_url(raw: &str) -> Option<String> {
    if raw.len() > MAX_URL_LEN {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    // The markdown renderer does not unescape backslashes in link destinations,
    // so percent-encode parentheses that would unbalance the inline link.
    let escaped = url.as_str().replace('(', "%28").replace(')', "%29");
    (escaped.len() <= MAX_URL_LEN).then_some(escaped)
}

#[derive(Deserialize)]
struct GitAuthor {
    name: String,
}

#[derive(Deserialize)]
struct Change {
    repository: Repository,
    sender: Sender,
    action: String,
    issue: Option<Item>,
    pull_request: Option<Item>,
}

#[derive(Deserialize)]
struct Sender {
    login: String,
}

#[derive(Deserialize)]
struct Item {
    number: u64,
    title: String,
    html_url: Url,
    #[serde(default)]
    merged: bool,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

impl Push {
    fn into_embed(self) -> ApiResult<EmbedCreate> {
        let branch = self
            .reference
            .strip_prefix("refs/heads/")
            .or_else(|| self.reference.strip_prefix("refs/tags/"))
            .unwrap_or(&self.reference);
        let summary = match self.commits.shown.len() + self.commits.omitted {
            _ if self.deleted => "deleted".into(),
            _ if self.created => "created".into(),
            _ if self.forced => "force-pushed".into(),
            0 => "updated".into(),
            1 => "1 new commit".into(),
            count => format!("{count} new commits"),
        };
        let title = format!("[{}:{branch}] {summary}", self.repository.full_name);
        let mut lines = Vec::new();
        for commit in self.commits.shown {
            if commit.id.is_empty() || !commit.id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            let subject = truncate_with_ellipsis(
                commit.message.lines().next().unwrap_or_default(),
                256,
            );
            let author = truncate_with_ellipsis(&commit.author.name, 100);
            let sha = format!("{:.7}", commit.id);
            let plain = format!("`{sha}` {subject} — {author}");
            let linked = commit
                .markdown_link()
                .map(|url| format!("[`{sha}`]({url}) {subject} — {author}"));
            lines.push(PreviewLine { plain, linked });
        }
        if self.commits.omitted > 0 {
            lines.push(PreviewLine {
                plain: format!("… and {} more", self.commits.omitted),
                linked: None,
            });
        }
        let description = if lines.is_empty() {
            None
        } else {
            let plain_chars = lines
                .iter()
                .map(|line| line.plain.chars().count())
                .sum::<usize>()
                + lines.len().saturating_sub(1);
            let mut remaining = MAX_DESCRIPTION_CHARS.saturating_sub(plain_chars);
            Some(
                lines
                    .into_iter()
                    .map(|line| match line.linked {
                        Some(linked) => {
                            let extra = linked.chars().count() - line.plain.chars().count();
                            if extra <= remaining {
                                remaining -= extra;
                                linked
                            } else {
                                line.plain
                            }
                        }
                        None => line.plain,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        Ok(EmbedCreate {
            title: Some(truncate_with_ellipsis(&title, 256).into_owned()),
            description,
            author_name: Some(truncate_with_ellipsis(&self.pusher.name, 256).into_owned()),
            url: Some(self.compare),
            color: Some(hex_color(COLOR_GREEN)),
            ..Default::default()
        })
    }
}

impl<'de> Deserialize<'de> for Commits {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_seq(CommitsVisitor)
    }
}

impl<'de> Visitor<'de> for CommitsVisitor {
    type Value = Commits;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an array of GitHub commits")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Commits, A::Error> {
        let mut shown = Vec::new();
        while shown.len() < MAX_SHOWN_COMMITS {
            let Some(commit) = seq.next_element()? else {
                return Ok(Commits { shown, omitted: 0 });
            };
            shown.push(commit);
        }
        // Count the rest without allocating strings for undisplayed commits.
        let mut omitted = 0;
        while seq.next_element::<IgnoredAny>()?.is_some() {
            omitted += 1;
        }
        Ok(Commits { shown, omitted })
    }
}

impl Change {
    fn into_embed(self, event: &str) -> ApiResult<EmbedCreate> {
        let (kind, item) = match event {
            "issues" => ("Issue", self.issue.ok_or_else(invalid)?),
            "pull_request" => ("Pull request", self.pull_request.ok_or_else(invalid)?),
            _ => return Err(invalid()),
        };
        let action = if event == "pull_request" && self.action == "closed" && item.merged {
            "merged"
        } else {
            &self.action
        };
        let color = match action {
            "opened" | "reopened" => COLOR_GREEN,
            "merged" => COLOR_PURPLE,
            "closed" => COLOR_RED,
            _ => COLOR_BLUE,
        };
        let title = format!(
            "[{}] {kind} #{}: {}",
            self.repository.full_name, item.number, item.title
        );
        Ok(EmbedCreate {
            title: Some(truncate_with_ellipsis(&title, 256).into_owned()),
            description: Some(format!("{kind} {}", truncate_with_ellipsis(action, 64))),
            author_name: Some(truncate_with_ellipsis(&self.sender.login, 256).into_owned()),
            url: Some(item.html_url),
            color: Some(hex_color(color)),
            ..Default::default()
        })
    }
}

pub(super) async fn execute(
    req: Req<compat::Endpoint>,
    headers: &http::HeaderMap,
) -> Result<compat::Response> {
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
    let event = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(invalid)?;
    let bytes = axum::body::to_bytes(axum::body::Body::new(body.body), MAX_PAYLOAD)
        .await
        .map_err(|_| invalid())?;
    let Some(message) = notification(event, &bytes)? else {
        return Ok(compat::Response {
            status: StatusCode::NO_CONTENT,
            content_type: None,
            body: Body::empty(),
        });
    };
    srv.channels
        .get(webhook.channel_id, None)
        .await
        .cast_internal()?
        .ensure_has_text()?;
    let message = srv
        .messages
        .create_as_webhook(webhook.channel_id, (*webhook.id).into(), message, None)
        .await
        .cast_internal()?;
    Ok(compat::Response {
        status: StatusCode::CREATED,
        content_type: Some("application/json".into()),
        body: Body::from(serde_json::to_vec(&message).map_err(ServerError::internal)?),
    })
}

fn notification(event: &str, body: &[u8]) -> ApiResult<Option<MessageCreate>> {
    let embed = match event {
        "push" => serde_json::from_slice::<Push>(body)
            .map_err(|_| invalid())?
            .into_embed()?,
        "issues" | "pull_request" => serde_json::from_slice::<Change>(body)
            .map_err(|_| invalid())?
            .into_embed(event)?,
        "" => return Err(invalid()),
        _ => {
            serde_json::from_slice::<IgnoredAny>(body).map_err(|_| invalid())?;
            return Ok(None);
        }
    };
    if embed
        .url
        .as_ref()
        .is_some_and(|url| !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 4096)
    {
        return Err(invalid());
    }
    embed.validate().map_err(|_| invalid())?;
    Ok(Some(
        MessageCreate::default()
            .embed(embed)
            .mentions(ParseMentions::nothing()),
    ))
}

fn invalid() -> ApiError {
    ApiError::with_message(
        ErrorCode::InvalidData,
        "Invalid GitHub webhook payload".into(),
    )
}
