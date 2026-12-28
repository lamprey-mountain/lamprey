use crate::bridge_old::BridgeHandle;
use crate::platform::lamprey::ChannelId;
use crate::prelude::*;
use common::util::{Diff, replace_nul};
use common::v1::types::misc::{ApplicationIdReq, UserIdReq};
use common::v1::types::{
    Message, PaginationDirection, PaginationQuery, PuppetCreate, RoomId, RoomMemberUpdate, User,
    UserPatch,
};
use common::v2::types::media::{Media, MediaCreate, MediaCreateSource, MediaDoneParams};
use common::v2::types::{MediaId, MessageId, UserId};
use tracing::warn;
use url::Url;

#[cfg(test)]
mod tests;

/// wrapper around the lamprey client for common operations
pub struct LampreyClient {
    pub http: sdk::http::Http,
    pub bridge: BridgeHandle,
    pub channel_id: ChannelId,
}

impl LampreyClient {
    pub fn new(http: sdk::http::Http, bridge: BridgeHandle, channel_id: ChannelId) -> Self {
        Self {
            http,
            bridge,
            channel_id,
        }
    }

    // sync puppet, return puppet user
    pub async fn sync_puppet_discord(&self, message: &discord::Message) -> Result<User> {
        let mut puppet = self
            .http
            .puppet_ensure(
                ApplicationIdReq::AppSelf,
                message.author.id.to_string(),
                &PuppetCreate {
                    name: message
                        .author
                        .global_name
                        .clone()
                        .unwrap_or_else(|| message.author.name.clone()),
                    description: None,
                    bot: message.author.bot,
                    system: message.author.system.unwrap_or(false),
                },
            )
            .await?;

        let mut puppet_db = self
            .bridge
            .db
            .puppet_get_by_lamprey_id(puppet.id.to_string())
            .await?
            .unwrap_or(bridge_old::User {
                source_platform: bridge_old::Platform::Discord,
                lamprey_id: puppet.id,
                discord_id: message.author.id,
                discord_avatar_url: None,
                discord_banner_url: None,
            });
        let patch = UserPatch {
            avatar: self
                .sync_profile_media(
                    puppet.id,
                    "avatar",
                    &mut puppet_db.discord_avatar_url,
                    discord_avatar_url(&message.author),
                )
                .await,
            banner: self
                .sync_profile_media(
                    puppet.id,
                    "banner",
                    &mut puppet_db.discord_banner_url,
                    discord_banner_url(&message.author),
                )
                .await,
            ..Default::default()
        };

        if patch.changes(&puppet) {
            self.http
                .for_puppet(puppet.id)?
                .user_update(UserIdReq::UserSelf, &patch)
                .await?;
            puppet = patch.apply(puppet);
        }

        // always upsert, even if nothing changed: presence/typing/nickname sync and
        // mention resolution need a row for every known user
        self.bridge.db.puppet_create(puppet_db).await?;

        Ok(puppet)
    }

    /// Return a patch only for a removal or a successful import. Keep the old
    /// URL on failure so the next message can retry just this field.
    async fn sync_profile_media(
        &self,
        user_id: UserId,
        kind: &str,
        previous: &mut Option<String>,
        next: Option<String>,
    ) -> Option<Option<MediaId>> {
        if *previous == next {
            return None;
        }
        let id = if let Some(url) = &next {
            let url = url
                .parse()
                .inspect_err(|err| {
                    warn!(%user_id, kind, %err, "invalid discord profile media url");
                })
                .ok()?;
            let media = self
                .import_url(ImportUrl {
                    user_id: Some(user_id),
                    ..ImportUrl::new(url)
                })
                .await
                .inspect_err(|err| {
                    warn!(%user_id, kind, %err, "could not import discord profile media");
                })
                .ok()?;
            Some(media.id)
        } else {
            None
        };
        *previous = next;
        Some(id)
    }

    /// import media from a url
    pub async fn import_url(&self, import: ImportUrl) -> Result<Media> {
        let http = if let Some(user_id) = import.user_id {
            self.http.for_puppet(user_id)?
        } else {
            self.http.clone()
        };

        let created = http
            .media_create(&MediaCreate {
                strip_exif: false,
                alt: import
                    .description
                    .as_deref()
                    .map(replace_nul)
                    .and_then(empty_to_none),
                source: MediaCreateSource::Download {
                    filename: import
                        .filename
                        .as_deref()
                        .map(replace_nul)
                        .and_then(empty_to_none),
                    size: import.size,
                    source_url: import.url,
                },
            })
            .await?;
        let media = http
            .media_done(
                created.media_id,
                &MediaDoneParams {
                    process_async: false,
                },
            )
            .await?
            .expect("media should be processed synchronously");
        Ok(media)
    }

    pub async fn fetch_after(&self, id: MessageId) -> Result<Vec<Message>> {
        let page = self
            .http
            .message_list(
                self.channel_id,
                &PaginationQuery {
                    from: Some(id),
                    to: None,
                    dir: Some(PaginationDirection::F),
                    limit: Some(256),
                },
            )
            .await?;
        Ok(page.items)
    }
}

/// Use the puppet's self-nickname permission. Never replace membership or
/// drop a message just because the room disallows nickname changes.
pub(super) async fn sync_nickname(
    http: &sdk::http::Http,
    room_id: RoomId,
    user_id: UserId,
    nickname: Option<String>,
) {
    let patch = RoomMemberUpdate {
        override_name: Some(nickname),
        ..Default::default()
    };
    let Ok(puppet) = http.for_puppet(user_id) else {
        warn!(%user_id, %room_id, "could not select puppet for nickname sync");
        return;
    };
    if let Err(err) = puppet
        .room_member_patch(room_id, UserIdReq::UserSelf, &patch)
        .await
    {
        warn!(%user_id, %room_id, %err, "could not sync discord nickname");
    }
}

#[derive(Debug)]
pub struct ImportUrl {
    pub url: Url,
    pub filename: Option<String>,
    pub description: Option<String>,
    pub size: Option<u64>,
    pub user_id: Option<UserId>,
}

impl ImportUrl {
    pub fn new(url: Url) -> Self {
        Self {
            url,
            filename: None,
            description: None,
            size: None,
            user_id: None,
        }
    }

    // TODO: builder pattern? .user_id(...).filename(...)
}

impl From<discord::Attachment> for ImportUrl {
    fn from(att: discord::Attachment) -> Self {
        Self {
            url: att.url.parse().unwrap(),
            filename: Some(att.filename),
            description: att.description,
            size: None, // discord's api sometimes gives the wrong size
            user_id: None,
        }
    }
}

fn discord_avatar_url(user: &discord::User) -> Option<String> {
    user.avatar.as_ref().map(|hash| {
        let ext = if hash.is_animated() { "gif" } else { "webp" };
        format!(
            "https://cdn.discordapp.com/avatars/{}/{}.{}?size=1024",
            user.id, hash, ext
        )
    })
}

fn discord_banner_url(user: &discord::User) -> Option<String> {
    user.banner.as_ref().map(|hash| {
        let ext = if hash.is_animated() { "gif" } else { "webp" };
        format!(
            "https://cdn.discordapp.com/banners/{}/{}.{}?size=1024",
            user.id, hash, ext
        )
    })
}

fn empty_to_none(s: String) -> Option<String> {
    if s.is_empty() { None } else { Some(s) }
}
