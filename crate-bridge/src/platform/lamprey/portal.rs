use std::{collections::HashMap, future::Future, time::Duration};

use common::{
    util::replace_nul,
    v1::types::{
        Channel, ChannelCreate, ChannelType, EmbedCreate, MessageAttachmentCreate,
        MessageAttachmentCreateType, MessageAttachmentType, MessageCreate, MessageType,
        ParseMentions, RoomMemberPut,
        misc::{
            UserIdReq,
            color::{Color, ColorSrgb},
        },
        reaction::ReactionKeyParam,
    },
    v2::types::{AUTOMOD_USER_ID, ChannelId, SERVER_USER_ID, media::MediaReference},
};
use reqwest::Error as ReqwestError;
use sdk::http::{Http, MessageCreateOptions};
use time::OffsetDateTime;
use tracing::{Instrument, debug, error, warn};

use crate::bridge_old as bridge;
use crate::{
    bridge_old::{MessageData, Portal, PortalEvent, PortalEventEnvelope, PortalHandle, ThreadId},
    platform::{
        backfill::{
            BackfillOutcome, BackfillResult, CursorTracker, PortalLoop, emit_backfill_event,
            finish_backfill, is_permanent_http_status, run_portal_loop, update_peer_cursor,
        },
        lamprey::client::{ImportUrl, LampreyClient, sync_nickname},
    },
    prelude::*,
    types::Platform,
    util::mentions::MessageTransformer,
};

pub struct LampreyPortal {
    portal_id: PortalId,
    portal: Portal,
    handle: PortalHandle,
    ly: LampreyClient,
    channel_id: ChannelId,
    /// monotonic discord backfill cursor with live write deferral
    discord_cursor: CursorTracker<discord::MessageId>,
    backfill_retry_delay: Duration,
}

impl LampreyPortal {
    pub async fn spawn(
        portal_id: PortalId,
        portal: Portal,
        handle: PortalHandle,
        http: Http,
        channel_id: ChannelId,
    ) -> (PortalId, Result<()>) {
        Self::spawn_with_retry_delay(
            portal_id,
            portal,
            handle,
            http,
            channel_id,
            super::TASK_RESTART_DELAY,
        )
        .await
    }

    pub(super) async fn spawn_with_retry_delay(
        portal_id: PortalId,
        portal: Portal,
        handle: PortalHandle,
        http: Http,
        channel_id: ChannelId,
        backfill_retry_delay: Duration,
    ) -> (PortalId, Result<()>) {
        let discord_cursor = CursorTracker::new(
            portal
                .discord
                .as_ref()
                .expect("lamprey portal has a discord side")
                .last_id,
        );

        let ly = LampreyClient::new(http, handle.bridge.clone(), channel_id);
        let me = Self {
            portal_id,
            portal,
            handle,
            ly,
            channel_id,
            discord_cursor,
            backfill_retry_delay,
        };
        (portal_id, me.run().await)
    }

    async fn run(self) -> Result<()> {
        run_portal_loop(&self).await
    }

    fn backfill_future(&self) -> impl Future<Output = BackfillResult> + Send + 'static {
        let portal_id = self.portal_id;
        let channel_id = self.channel_id;
        let fallback_last_id = self.portal.lamprey.as_ref().expect("handle None").last_id;
        let handle = self.handle.clone();
        let ly = LampreyClient::new(self.ly.http.clone(), self.handle.bridge.clone(), channel_id);
        Self::backfill(handle, ly, channel_id, fallback_last_id).instrument(tracing::debug_span!(
            "lamprey backfill",
            portal_id = %portal_id,
            channel_id = %channel_id,
        ))
    }

    async fn backfill(
        handle: PortalHandle,
        ly: LampreyClient,
        channel_id: ChannelId,
        fallback_last_id: lamprey::MessageId,
    ) -> BackfillResult {
        let mut last_id = handle
            .bridge
            .db
            .portal_get_by_lamprey_channel(channel_id.to_string())
            .await?
            .and_then(|portal| portal.lamprey)
            .map(|lamprey| lamprey.last_id)
            .unwrap_or(fallback_last_id);

        if !handle.wait_for_peer().await {
            return Ok(BackfillOutcome::Closed);
        }

        let permit = handle.bridge.backfill_semaphore.acquire().await?;
        let covered_epoch = handle.backfill_epoch(Platform::Lamprey);
        debug!(last_id = %last_id, "start backfill");

        loop {
            if !handle.is_backfill_epoch_valid(Platform::Lamprey, covered_epoch) {
                return Ok(BackfillOutcome::Invalidated);
            }

            let messages = ly.fetch_after(last_id).await?;
            if messages.is_empty() {
                break;
            }
            debug!(count = %messages.len(), "backfill messages");

            for message in messages {
                if !handle.is_backfill_epoch_valid(Platform::Lamprey, covered_epoch) {
                    return Ok(BackfillOutcome::Invalidated);
                }

                let message_id = message.id;
                let author_id = message.author_id;
                let user = ly.http.user_get(UserIdReq::UserId(author_id)).await?.inner;
                let event = PortalEvent::MessageCreate(bridge_old::MessageData::Lamprey {
                    message: Box::new(message),
                    user: Box::new(user),
                    room_member: None,
                    info: Box::new(bridge_old::LampreyInfo {
                        cdn_url: ly.http.cdn_url().clone(),
                    }),
                });
                if let Some(early) =
                    emit_backfill_event(&handle, Platform::Lamprey, covered_epoch, event).await
                {
                    return Ok(early);
                }
                last_id = message_id;
            }
        }

        drop(permit);
        finish_backfill(&handle, Platform::Lamprey, covered_epoch).await
    }

    #[tracing::instrument(name = "bridge.cursor", skip_all, fields(source = "discord", portal_id = %self.portal_id, sequence = %last_id))]
    async fn persist_discord_cursor(&self, last_id: discord::MessageId) -> bool {
        let result = self
            .handle
            .bridge
            .db
            .portal_update_discord_last_id(self.portal_id, last_id)
            .await;
        crate::telemetry::cursor("discord", result.is_ok());
        if let Err(err) = &result {
            warn!(portal_id = %self.portal_id, "failed to update discord cursor: {err}");
        }
        result.is_ok()
    }

    fn is_own_webhook(&self, webhook_id: Option<discord::WebhookId>) -> bool {
        webhook_id.is_some()
            && webhook_id
                == self
                    .portal
                    .discord
                    .as_ref()
                    .and_then(|d| d.resolved_webhook_id())
    }

    // Message-based thread channel ids equal their starter message id; private
    // threads (created via `thread_create`) have their own portal instead.
    async fn resolve_thread_channel(&self, thread: Option<ThreadId>) -> Result<Option<ChannelId>> {
        let Some(ThreadId::Discord(thread_id)) = thread else {
            return Ok(None);
        };

        let message_id = discord::MessageId::new(thread_id.get());
        let lamprey_thread_id = self
            .handle
            .bridge
            .db
            .message_get_by_discord_id(self.portal_id, message_id)
            .await?
            .and_then(|msg| msg.lamprey_message_id)
            .map(|id| ChannelId::from(id.into_inner()));

        if lamprey_thread_id.is_none() {
            debug!(%thread_id, "no bridged message for thread, falling back to parent channel");
        }

        Ok(lamprey_thread_id)
    }

    /// look up a thread that already exists for a message
    ///
    /// threads created from a message share its id, so the thread can be found
    /// by the message id without any other state
    async fn thread_from_message(&self, message_id: lamprey::MessageId) -> Option<Channel> {
        let channel = self
            .ly
            .http
            .channel_get(ChannelId::from(message_id.into_inner()))
            .await
            .ok()?;
        let is_thread = matches!(
            channel.ty,
            ChannelType::ThreadPublic | ChannelType::ThreadPrivate
        );
        (is_thread && channel.parent_id == Some(self.channel_id)).then_some(channel)
    }

    /// The starter of a thread can differ from the author of its source post.
    async fn thread_client(&self, owner_id: Option<discord::UserId>) -> Result<Http> {
        if let Some(owner_id) = owner_id
            && let Some(puppet) = self
                .handle
                .bridge
                .db
                .puppet_get_by_discord_id(owner_id.to_string())
                .await?
            && puppet.source_platform == Platform::Discord
            && !matches!(puppet.lamprey_id, AUTOMOD_USER_ID | SERVER_USER_ID)
        {
            return Ok(self.ly.http.for_puppet(puppet.lamprey_id)?);
        }

        // The owner may not have spoken on a bridged channel yet.
        Ok(self.ly.http.clone())
    }

    async fn handle_event(&self, envelope: &PortalEventEnvelope) -> Result<()> {
        let ly = &self.ly;
        let event = &envelope.event;
        let thread = envelope.thread;
        let channel_id = self
            .resolve_thread_channel(thread)
            .await?
            .unwrap_or(self.channel_id);

        match event {
            PortalEvent::DiscordNickname { puppet_id, nickname } => {
                if let Some(cfg) = &self.portal.lamprey {
                    sync_nickname(&ly.http, cfg.room_id, *puppet_id, nickname.clone()).await;
                }
            }
            PortalEvent::Typing(user) => {
                ly.http
                    .for_puppet(user.lamprey_id)?
                    .channel_typing(channel_id)
                    .await?;
            }
            PortalEvent::MessageCreate(data) => {
                // PERF: parse after checking MessageData::Lamprey
                let transformer = MessageTransformer::parse(data);

                let dm = match data {
                    bridge_old::MessageData::Lamprey { .. } => {
                        // don't send messages from lamprey back to lamprey
                        return Ok(());
                    }
                    bridge_old::MessageData::Discord { message } => message,
                };

                // skip messages sent through our own webhook so concurrent backfill
                // cannot echo them back before db.message_create commits
                if self.is_own_webhook(dm.webhook_id) {
                    update_peer_cursor(self, dm.id, envelope).await;
                    return Ok(());
                }

                // don't bridge "thread created" message
                if matches!(dm.kind, discord::MessageType::ThreadCreated) {
                    update_peer_cursor(self, dm.id, envelope).await;
                    return Ok(());
                }

                // check if message has already been bridged
                if self
                    .handle
                    .bridge
                    .db
                    .message_get_by_discord_id(self.portal_id, dm.id)
                    .await?
                    .is_some()
                {
                    update_peer_cursor(self, dm.id, envelope).await;
                    return Ok(());
                }

                let puppet = ly.sync_puppet_discord(dm).await?;

                let (parsed_content, allowed_mentions) = match transformer {
                    Some(t) => {
                        // PERF: fetch users concurrently (though, this might not be a good idea with sqlite?)
                        let mut user_mappings = HashMap::new();
                        for uid in t.mentioned_users() {
                            if let Ok(Some(u)) = self
                                .handle
                                .bridge
                                .db
                                .puppet_get_by_discord_id(uid.to_string())
                                .await
                            {
                                user_mappings.insert(uid.to_string(), u.lamprey_id);
                            }
                        }

                        // TODO: handle role and channel mappings

                        let (parsed, mentions) =
                            t.to_lamprey(&user_mappings, &HashMap::new(), &HashMap::new());
                        let parsed = if parsed.is_empty() {
                            None
                        } else {
                            Some(parsed)
                        };
                        (parsed, Some(mentions))
                    }
                    None => (None, None),
                };

                // TODO: ly -> async fn process_discord_message(&self, ...) -> Result<MessageCreate>
                let mut create = MessageCreate {
                    content: parsed_content,
                    mentions: allowed_mentions.unwrap_or_else(ParseMentions::nothing),
                    ..Default::default()
                };

                // populate reply_id
                if let Some(reference) = &dm.reference {
                    if dm.kind == discord::MessageType::Reply
                        && reference.kind == discord::MessageReferenceType::Default
                    {
                        if let Some(discord_reply_id) = reference.message_id {
                            if let Some(msg) = self
                                .handle
                                .bridge
                                .db
                                .message_get_by_discord_id(self.portal_id, discord_reply_id)
                                .await?
                            {
                                if let Some(lamprey_reply_id) = msg.lamprey_message_id {
                                    create.reply_id = Some(lamprey_reply_id);
                                }
                            }
                        }
                    }
                }

                let mut attachment_ids = Vec::new();
                for att in &dm.attachments {
                    let mut import = ImportUrl::from(att.clone());
                    import.user_id = Some(puppet.id);
                    if let Ok(media) = ly.import_url(import).await {
                        create.attachments.push(MessageAttachmentCreate {
                            ty: MessageAttachmentCreateType::Media {
                                media: MediaReference::Media { media_id: media.id },
                                alt: None,
                                filename: None,
                            },
                            // TODO: set spoiler field
                            spoiler: false,
                        });
                        attachment_ids.push((media.id, att.id));
                    }
                }

                for embed in &dm.embeds {
                    let mut media = None;
                    if let Some(image) = &embed.image {
                        if let Ok(url) = image.url.parse::<url::Url>() {
                            if let Ok(m) = ly
                                .import_url(ImportUrl {
                                    url,
                                    filename: None,
                                    description: None,
                                    size: None,
                                    user_id: Some(puppet.id),
                                })
                                .await
                            {
                                media = Some(MediaReference::Media { media_id: m.id });
                            }
                        }
                    }

                    let mut thumbnail = None;
                    if let Some(thumb) = &embed.thumbnail {
                        if let Ok(url) = thumb.url.parse::<url::Url>() {
                            if let Ok(t) = ly
                                .import_url(ImportUrl {
                                    url,
                                    filename: None,
                                    description: None,
                                    size: None,
                                    user_id: Some(puppet.id),
                                })
                                .await
                            {
                                thumbnail = Some(MediaReference::Media { media_id: t.id });
                            }
                        }
                    }

                    create.embeds.push(EmbedCreate {
                        url: embed.url.as_ref().and_then(|u| u.parse().ok()),
                        title: embed.title.clone(),
                        description: embed.description.clone(),
                        color: embed.color.map(|rgb| {
                            // TODO: move this into a fn for Color or ColorSrgb
                            Color::Srgb(ColorSrgb {
                                r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
                                g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
                                b: (rgb & 0xFF) as f32 / 255.0,
                                alpha: None,
                            })
                        }),
                        media,
                        thumbnail,
                        author_name: embed.author.as_ref().map(|a| a.name.clone()),
                        author_url: embed
                            .author
                            .as_ref()
                            .and_then(|a| a.url.as_ref().and_then(|u| u.parse().ok())),
                        author_avatar: embed.author.as_ref().and_then(|a| {
                            a.icon_url.as_ref().and_then(|u| {
                                u.parse()
                                    .ok()
                                    .map(|url| MediaReference::Url { source_url: url })
                            })
                        }),
                    });
                }

                if let Some(cfg) = &self.portal.lamprey
                    && !matches!(puppet.id, AUTOMOD_USER_ID | SERVER_USER_ID)
                {
                    let room_id = cfg.room_id;
                    let current = match ly.http.room_member_get(room_id, puppet.id.into()).await {
                        Ok(member) => member,
                        // A PUT replaces roles and moderation state. Never issue it
                        // just because the membership lookup had a transient failure.
                        Err(err) if lamprey_http_status(&err) == Some(404) => {
                            ly.http
                                .room_member_add(room_id, puppet.id.into(), &RoomMemberPut::default())
                                .await?
                        }
                        Err(err) => return Err(err),
                    };
                    // First message or missed gateway update. Missing member data
                    // is not a request to clear the nickname; a null nick is.
                    if !envelope.backfill
                        && dm.webhook_id.is_none()
                        && let Some(member) = &dm.member
                        && member.nick != current.override_name
                    {
                        sync_nickname(&ly.http, room_id, puppet.id, member.nick.clone()).await;
                    }
                }

                replace_nul_message_create(&mut create);
                let sent_message = crate::telemetry::send_message("lamprey", dm.id, async {
                    Ok(ly
                        .http
                        .for_puppet(puppet.id)?
                        .message_create_with_options(MessageCreateOptions {
                            channel_id,
                            body: create,
                            nonce: None,
                            timestamp: Some(
                                OffsetDateTime::from_unix_timestamp_nanos(
                                    dm.timestamp.as_micros() as i128 * 1000,
                                )
                                .unwrap()
                                .into(),
                            ),
                        })
                        .await?)
                })
                .await?;

                // FIXME: make sure i don't accidentally overwrite a row (race condition)
                if let Err(err) = self
                    .handle
                    .bridge
                    .db
                    .message_create(
                        self.portal_id,
                        bridge_old::Message {
                            id: crate::types::MessageId::new(),
                            source_platform: Platform::Discord,
                            attachments: attachment_ids,
                            portal_id: self.portal_id,
                            lamprey_message_id: Some(sent_message.id),
                            discord_message_id: Some(dm.id),
                        },
                    )
                    .await
                {
                    error!(portal_id = %self.portal_id, "failed to store bridged message: {err}");
                }

                update_peer_cursor(self, dm.id, envelope).await;
            }
            PortalEvent::MessageUpdate(data) => {
                let dm = match data {
                    bridge_old::MessageData::Lamprey { .. } => {
                        // don't send edits from lamprey back to lamprey
                        return Ok(());
                    }
                    bridge_old::MessageData::Discord { message } => message,
                };

                // edits of messages we sent with our own webhook are echoes of our
                // own bridging (eg. an edit we applied from lamprey), so sending
                // them back would loop between the two platforms
                if self.is_own_webhook(dm.webhook_id) {
                    return Ok(());
                }

                let puppet = ly.sync_puppet_discord(dm).await?;

                let Some(portal_msg) = self
                    .handle
                    .bridge
                    .db
                    .message_get_by_discord_id(self.portal_id, dm.id)
                    .await?
                else {
                    // message isn't bridged to lamprey, or it failed to bridge
                    return Ok(());
                };

                let Some(lamprey_message_id) = portal_msg.lamprey_message_id else {
                    return Ok(());
                };

                let mut attachments = vec![];
                for att in &dm.attachments {
                    // Check if this attachment was already imported
                    if let Some(existing_media_id) = portal_msg
                        .attachments
                        .iter()
                        .find(|(_, d_id)| d_id == &att.id)
                        .map(|(l_id, _)| *l_id)
                    {
                        attachments.push(MessageAttachmentCreate {
                            ty: MessageAttachmentCreateType::Media {
                                media: MediaReference::Media {
                                    media_id: existing_media_id,
                                },
                                alt: None,
                                filename: None,
                            },
                            // TODO: populate spoiler field
                            spoiler: false,
                        });
                    } else {
                        // Import new attachment
                        let mut import = ImportUrl::from(att.clone());
                        import.user_id = Some(puppet.id);
                        if let Ok(media) = ly.import_url(import).await {
                            attachments.push(MessageAttachmentCreate {
                                ty: MessageAttachmentCreateType::Media {
                                    media: MediaReference::Media { media_id: media.id },
                                    alt: None,
                                    filename: None,
                                },
                                // TODO: populate spoiler field
                                spoiler: false,
                            });
                        }
                    }
                }

                // TODO: also edit embeds, components
                let content = replace_nul(&dm.content);
                let patch = common::v1::types::MessagePatch {
                    content: Some(if content.is_empty() {
                        None
                    } else {
                        Some(content)
                    }),
                    attachments: Some(attachments),
                    ..Default::default()
                };

                let edited = ly
                    .http
                    .for_puppet(puppet.id)?
                    .message_edit(channel_id, lamprey_message_id, &patch)
                    .await?;

                let mut new_attachments = Vec::new();
                if let MessageType::DefaultMarkdown(m) = &edited.latest_version.message_type {
                    for (i, attachment) in m.attachments.iter().enumerate() {
                        let MessageAttachmentType::Media { media } = &attachment.ty;
                        if let Some(discord_att) = dm.attachments.get(i) {
                            new_attachments.push((media.id, discord_att.id));
                        }
                    }
                }

                let updated_message = crate::bridge_old::Message {
                    attachments: new_attachments,
                    ..portal_msg
                };

                // WARNING: if the bridge ever has more than two endpoints, i need to handle race conditions/conflicts/overwriting here
                self.handle
                    .bridge
                    .db
                    .message_update(self.portal_id, updated_message)
                    .await?;
            }
            PortalEvent::MessageDelete(message_id) => {
                if let Some(msg) = self.handle.bridge.db.message_get(*message_id).await? {
                    if let (Some(lamprey_message_id), Some(discord_message_id)) =
                        (msg.lamprey_message_id, msg.discord_message_id)
                    {
                        // TODO: propagate (or at least log) errors
                        // if http.message_delete fails it should still delete from the db(?)
                        let _ = ly.http.message_delete(channel_id, lamprey_message_id).await;
                        let _ = self
                            .handle
                            .bridge
                            .db
                            .message_delete_by_discord(self.portal_id, discord_message_id)
                            .await;
                    }
                }
            }

            PortalEvent::ReactionCreate(message_id, reaction_key, user) => {
                if let Some(msg) = self.handle.bridge.db.message_get(*message_id).await? {
                    if let Some(lamprey_message_id) = msg.lamprey_message_id {
                        let key = match reaction_key {
                            bridge::ReactionKey::Lamprey(_key) => return Ok(()),
                            bridge::ReactionKey::Discord(key) => match key {
                                discord::ReactionType::Unicode { name } => {
                                    ReactionKeyParam::Text(name.clone())
                                }
                                // TODO: support custom reactions
                                // discord::ReactionType::Custom { animated, id, name } => todo!(),
                                _ => return Ok(()),
                            },
                        };
                        ly.http
                            .for_puppet(user.lamprey_id)?
                            .reaction_create(
                                channel_id,
                                lamprey_message_id,
                                key.to_string(),
                                user.lamprey_id.into(),
                            )
                            .await?;
                    }
                }
            }
            PortalEvent::ReactionDelete(message_id, reaction_key, user) => {
                if let Some(msg) = self.handle.bridge.db.message_get(*message_id).await? {
                    if let Some(lamprey_message_id) = msg.lamprey_message_id {
                        let key = match reaction_key {
                            bridge::ReactionKey::Lamprey(_key) => return Ok(()),
                            bridge::ReactionKey::Discord(key) => match key {
                                discord::ReactionType::Unicode { name } => {
                                    ReactionKeyParam::Text(name.clone())
                                }
                                // TODO: support custom reactions
                                // discord::ReactionType::Custom { animated, id, name } => todo!(),
                                _ => return Ok(()),
                            },
                        };
                        ly.http
                            .for_puppet(user.lamprey_id)?
                            .reaction_delete(
                                channel_id,
                                lamprey_message_id,
                                key.to_string(),
                                user.lamprey_id.into(),
                            )
                            .await?;
                    }
                }
            }
            PortalEvent::ReactionDeleteKey(message_id, reaction_key) => {
                if let Some(msg) = self.handle.bridge.db.message_get(*message_id).await? {
                    if let Some(lamprey_message_id) = msg.lamprey_message_id {
                        let key = match reaction_key {
                            bridge::ReactionKey::Lamprey(_key) => return Ok(()),
                            bridge::ReactionKey::Discord(key) => match key {
                                discord::ReactionType::Unicode { name } => {
                                    ReactionKeyParam::Text(name.clone())
                                }
                                // TODO: support custom reactions
                                // discord::ReactionType::Custom { animated, id, name } => todo!(),
                                _ => return Ok(()),
                            },
                        };

                        ly.http
                            .reaction_delete_key(channel_id, lamprey_message_id, key.to_string())
                            .await?;
                    }
                }
            }
            PortalEvent::ReactionDeleteAll(message_id) => {
                if let Some(msg) = self.handle.bridge.db.message_get(*message_id).await? {
                    if let Some(lamprey_message_id) = msg.lamprey_message_id {
                        ly.http
                            .reaction_delete_all(channel_id, lamprey_message_id)
                            .await?;
                    }
                }
            }
            // PortalEvent::ChannelUpdate(chan) => {
            //     let discord_chan = match chan {
            //         bridge::ChannelData::Lamprey { .. } => return Ok(()),
            //         bridge::ChannelData::Discord { channel, .. } => channel,
            //     };
            //     let patch = ChannelPatch {
            //         name: Some(discord_chan.name.clone()),
            //         description: Some(discord_chan.topic.clone()),
            //         nsfw: Some(discord_chan.nsfw),
            //         ..Default::default()
            //     };
            //     let _ = self.http.channel_update(self.channel_id, &patch).await;
            // }
            PortalEvent::ThreadCreate(chan) => {
                // make sure that only one thread can be created at a time
                let _guard = self.handle.bridge.channel_lock.lock().await;

                let (create, discord_chan, source_message_id) = match chan {
                    bridge::ChannelData::Lamprey { .. } => return Ok(()),
                    bridge::ChannelData::Discord {
                        channel: discord_chan,
                        ..
                    } => {
                        if self
                            .handle
                            .bridge
                            .db
                            .portal_get_by_discord_channel(discord_chan.id.to_string())
                            .await?
                            .is_some()
                        {
                            return Ok(());
                        }

                        let create = ChannelCreate {
                            name: discord_chan.name.clone(),
                            description: discord_chan.topic.clone(),
                            ty: match discord_chan.kind {
                                discord::ChannelType::PublicThread => ChannelType::ThreadPublic,
                                discord::ChannelType::AnnouncementThread => {
                                    ChannelType::ThreadPublic
                                }
                                discord::ChannelType::PrivateThread => ChannelType::ThreadPrivate,
                                _ => return Ok(()),
                            },
                            nsfw: discord_chan.nsfw.unwrap_or(false),
                            // TODO: copy invitable, auto_archive_duration
                            ..Default::default()
                        };

                        // threads created from a message use the source message id as
                        // the thread channel id, so look up the bridged message to
                        // create the lamprey thread from it
                        let source_message_id = if matches!(
                            discord_chan.kind,
                            discord::ChannelType::PublicThread
                                | discord::ChannelType::AnnouncementThread
                        ) {
                            self.handle
                                .bridge
                                .db
                                .message_get_by_discord_id(
                                    self.portal_id,
                                    discord::MessageId::new(discord_chan.id.get()),
                                )
                                .await?
                                .and_then(|msg| msg.lamprey_message_id)
                        } else {
                            None
                        };

                        (create, discord_chan, source_message_id)
                    }
                };

                let http = self.thread_client(discord_chan.owner_id).await?;
                let channel = match source_message_id {
                    Some(message_id) => {
                        let created = http
                            .thread_create_from_message(self.channel_id, message_id, &create)
                            .await;
                        match created {
                            Ok(channel) => channel,
                            // the thread may have been created in a previous run
                            // without the portal being stored, and lamprey refuses
                            // to create a second thread for a message
                            Err(err) => match self.thread_from_message(message_id).await {
                                Some(channel) => {
                                    warn!(%message_id, "thread already exists for message, adopting it");
                                    channel
                                }
                                None => return Err(err),
                            },
                        }
                    }
                    None => http.thread_create(self.channel_id, &create).await?,
                };

                let portal_id = bridge::PortalId::new();
                let portal = bridge::Portal {
                    id: portal_id,
                    realm_id: self.portal.realm_id,
                    lamprey: Some(bridge::PortalLamprey {
                        channel_id: channel.id,
                        room_id: self.portal.lamprey.as_ref().unwrap().room_id,
                        last_id: channel.last_message_id.unwrap_or_default(),
                    }),
                    discord: Some(bridge::PortalDiscord {
                        guild_id: discord_chan
                            .guild_id
                            .expect("threads are always in a guild"),
                        parent_id: discord_chan.parent_id,
                        channel_id: discord_chan.id,
                        webhook_url: self.portal.discord.as_ref().unwrap().webhook_url.clone(),
                        webhook_id: self.portal.discord.as_ref().unwrap().webhook_id,
                        last_id: discord_chan
                            .last_message_id
                            .map(|id| id.cast())
                            .unwrap_or(discord::MIN_MESSAGE_ID),
                    }),
                };

                // the thread is already created on lamprey, so a failure here
                // leaves it without a portal (and it will be created again on the
                // next restart)
                match self.handle.bridge.db.portal_create(portal.clone()).await {
                    Ok(()) => {
                        let handle = self.handle.bridge.create_portal_handle(portal.id);
                        let _ = self
                            .handle
                            .bridge
                            .events
                            .send(Arc::new(bridge::BridgeEvent::PortalCreated(portal, handle)));
                    }
                    Err(err) => error!(
                        portal_id = %portal.id,
                        "failed to store portal for newly created thread: {err}"
                    ),
                }
            }
            _ => {}
        }

        Ok(())
    }
}

impl PortalLoop for LampreyPortal {
    type PeerMessageId = discord::MessageId;

    fn portal_id(&self) -> PortalId {
        self.portal_id
    }

    fn own_platform(&self) -> Platform {
        Platform::Lamprey
    }

    fn peer_platform(&self) -> Platform {
        Platform::Discord
    }

    fn handle(&self) -> &PortalHandle {
        &self.handle
    }

    fn peer_cursor(&self) -> &CursorTracker<Self::PeerMessageId> {
        &self.discord_cursor
    }

    fn retry_delay(&self) -> Duration {
        self.backfill_retry_delay
    }

    fn peer_create_id(&self, envelope: &PortalEventEnvelope) -> Option<Self::PeerMessageId> {
        match &envelope.event {
            PortalEvent::MessageCreate(MessageData::Discord { message }) => Some(message.id),
            _ => None,
        }
    }

    fn is_permanent_delivery_error(&self, err: &Error, is_thread: bool) -> bool {
        is_permanent_delivery_error(err, is_thread)
    }

    fn backfill_future(&self) -> impl Future<Output = BackfillResult> + Send + 'static {
        self.backfill_future()
    }

    fn handle_event(
        &self,
        envelope: &PortalEventEnvelope,
    ) -> impl Future<Output = Result<()>> + Send {
        self.handle_event(envelope)
    }

    fn persist_peer_cursor(
        &self,
        last_id: Self::PeerMessageId,
    ) -> impl Future<Output = bool> + Send {
        self.persist_discord_cursor(last_id)
    }
}

/// extract an http status code from reqwest or sdk route error chains
fn lamprey_http_status(err: &Error) -> Option<u16> {
    for cause in err.chain() {
        if let Some(reqwest_err) = cause.downcast_ref::<ReqwestError>() {
            if let Some(status) = reqwest_err.status() {
                return Some(status.as_u16());
            }
        }
        let msg = cause.to_string();
        for prefix in [
            "message_create_with_options failed: status=",
            "request failed with status ",
        ] {
            if let Some((_, rest)) = msg.split_once(prefix) {
                if let Some(code) = rest
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse::<u16>().ok())
                {
                    return Some(code);
                }
            }
        }
    }
    None
}

/// return whether a lamprey delivery error is a permanent per-message rejection
fn is_permanent_delivery_error(err: &Error, is_thread: bool) -> bool {
    lamprey_http_status(err).is_some_and(|status| is_permanent_http_status(status, is_thread))
}

fn replace_nul_opt(value: &mut Option<String>) {
    if let Some(value) = value {
        *value = replace_nul(value);
    }
}

fn replace_nul_attachments(attachments: &mut [MessageAttachmentCreate]) {
    for attachment in attachments {
        let MessageAttachmentCreateType::Media { alt, filename, .. } = &mut attachment.ty;
        if let Some(alt) = alt.as_mut().and_then(|alt| alt.as_mut()) {
            *alt = replace_nul(alt);
        }
        if let Some(filename) = filename {
            *filename = replace_nul(filename);
        }
    }
}

/// Replace NUL characters from text imported from Discord before sending it to Lamprey.
fn replace_nul_message_create(create: &mut MessageCreate) {
    if let Some(content) = create.content.as_mut() {
        *content = replace_nul(content);
    }
    for embed in &mut create.embeds {
        replace_nul_opt(&mut embed.title);
        replace_nul_opt(&mut embed.description);
        replace_nul_opt(&mut embed.author_name);
    }
    replace_nul_attachments(&mut create.attachments);
}
