use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use common::{
    v1::types::{
        Channel, ChannelCreate, ChannelPatch, ChannelType, EmbedCreate, MessageAttachmentCreate,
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
use sdk::http::{Http, MessageCreateOptions};
use time::OffsetDateTime;
use tokio::sync::broadcast;
use tracing::{debug, error, warn};

use crate::bridge_old as bridge;
use crate::{
    bridge_old::{Portal, PortalEvent, PortalHandle, ThreadId},
    platform::lamprey::client::{ImportUrl, LampreyClient},
    prelude::*,
    types::Platform,
    util::mentions::MessageTransformer,
};

pub struct LampreyPortal {
    portal_id: PortalId,
    portal: Portal,
    handle: PortalHandle,
    http: Http,
    channel_id: ChannelId,
    /// last discord message id that was bridged, used to keep the persisted
    /// backfill cursor monotonic
    discord_cursor: Mutex<discord::MessageId>,
}

impl LampreyPortal {
    pub async fn spawn(
        portal_id: PortalId,
        portal: Portal,
        handle: PortalHandle,
        http: Http,
        channel_id: ChannelId,
    ) -> (PortalId, Result<()>) {
        let discord_cursor = Mutex::new(
            portal
                .discord
                .as_ref()
                .expect("lamprey portal has a discord side")
                .last_id,
        );

        let me = Self {
            portal_id,
            portal,
            handle,
            http,
            channel_id,
            discord_cursor,
        };
        (portal_id, me.run().await)
    }

    async fn run(self) -> Result<()> {
        let mut events = self.handle.subscribe();

        // TODO(?): maybe store this in LampreyPortal (instead of http?). or maybe inline LampreyClient logic into LampreyPortal?
        let ly = LampreyClient::new(
            self.http.clone(),
            self.handle.bridge.clone(),
            self.channel_id,
        );

        self.backfill(&ly).await?;

        loop {
            let envelope = match events.recv().await {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    crate::telemetry::lag("lamprey", "portal", n);
                    warn!(portal_id=%self.portal_id, n, "portal event receiver lagged, skipping");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };

            envelope
                .observe(
                    "lamprey",
                    self.portal_id,
                    self.handle_event(&ly, &envelope.event, envelope.thread),
                )
                .await;
        }

        Ok(())
    }

    async fn backfill(&self, ly: &LampreyClient) -> Result<()> {
        crate::telemetry::backfill("lamprey", self.portal_id, self.fetch_history(ly)).await
    }

    async fn fetch_history(&self, ly: &LampreyClient) -> Result<bool> {
        let _permit = self.handle.bridge.backfill_semaphore.acquire().await?;
        // TODO: backfill should be a task that doesn't block the portal
        // HOWEVER, the portal should bridge messages until backfilling is done
        // prefer the persisted cursor so we catch up after a reconnect
        let mut last_id = self
            .handle
            .bridge
            .db
            .portal_get_by_lamprey_channel(self.channel_id.to_string())
            .await?
            .and_then(|portal| portal.lamprey)
            .map(|lamprey| lamprey.last_id)
            .unwrap_or_else(|| self.portal.lamprey.as_ref().expect("handle None").last_id);

        debug!(last_id=%last_id, "start backfill");

        loop {
            let messages = match ly.fetch_after(last_id).await {
                Ok(m) => m,
                Err(e) => {
                    warn!(%last_id, "failed to fetch_after messages: {e:?}");
                    return Ok(false);
                }
            };

            // break if messages is empty
            if messages.is_empty() {
                return Ok(true);
            }

            debug!(count=%messages.len(), "backfill messages");

            for message in messages {
                let message_id = message.id;
                let author_id = message.author_id;
                let event = PortalEvent::MessageCreate(bridge_old::MessageData::Lamprey {
                    message: Box::new(message),
                    user: Box::new(ly.http.user_get(UserIdReq::UserId(author_id)).await?.inner),
                    room_member: None,
                    info: Box::new(bridge_old::LampreyInfo {
                        cdn_url: ly.http.cdn_url().clone(),
                    }),
                });

                self.handle.broadcast("lamprey", event, None, true);
                last_id = message_id;
            }
        }
    }

    /// persist the backfill cursor so reconnects don't replay old messages
    #[tracing::instrument(name = "bridge.cursor", skip_all, fields(source = "discord", portal_id = %self.portal_id, sequence = %last_id))]
    async fn update_discord_cursor(&self, last_id: discord::MessageId) {
        {
            let mut cursor = self.discord_cursor.lock().unwrap();
            if last_id <= *cursor {
                return;
            }
            *cursor = last_id;
        }

        let result = self
            .handle
            .bridge
            .db
            .portal_update_discord_last_id(self.portal_id, last_id)
            .await;
        crate::telemetry::cursor("discord", result.is_ok());
        if let Err(err) = result {
            warn!(portal_id = %self.portal_id, "failed to update discord cursor: {err}");
        }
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

    async fn handle_event(
        &self,
        ly: &LampreyClient,
        event: &PortalEvent,
        thread: Option<ThreadId>,
    ) -> Result<()> {
        let channel_id = self
            .resolve_thread_channel(thread)
            .await?
            .unwrap_or(self.channel_id);

        match event {
            PortalEvent::Backfill(Platform::Lamprey) => {
                self.backfill(ly).await?;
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

                // don't bridge "thread created" message
                if matches!(dm.kind, discord::MessageType::ThreadCreated) {
                    self.update_discord_cursor(dm.id).await;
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
                    self.update_discord_cursor(dm.id).await;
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

                // make sure the puppet is a room member, otherwise it won't be able to send any messages
                // PERF: don't send this request for every message, cache this
                if let Some(lamprey_cfg) = &self.portal.lamprey {
                    if !matches!(puppet.id, AUTOMOD_USER_ID | SERVER_USER_ID) {
                        if ly
                            .http
                            .room_member_get(lamprey_cfg.room_id, puppet.id.into())
                            .await
                            .is_err()
                        {
                            ly.http
                                .room_member_add(
                                    lamprey_cfg.room_id,
                                    UserIdReq::UserId(puppet.id),
                                    &RoomMemberPut::default(),
                                )
                                .await?;
                        }
                    }
                }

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
                self.handle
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
                    .await?;

                self.update_discord_cursor(dm.id).await;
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
                if dm.webhook_id.is_some()
                    && dm.webhook_id == self.portal.discord.as_ref().and_then(|d| d.webhook_id)
                {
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
                let patch = common::v1::types::MessagePatch {
                    content: Some(if dm.content.is_empty() {
                        None
                    } else {
                        Some(dm.content.clone())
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

                let channel = match source_message_id {
                    Some(message_id) => {
                        let created = self
                            .http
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
                    None => self.http.thread_create(self.channel_id, &create).await?,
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
