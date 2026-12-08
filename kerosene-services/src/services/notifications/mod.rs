use std::collections::HashSet;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::v1::types::notifications::Notification;
use common::v1::types::{Channel, Message, MessageSync, UserId};
use lamprey_backend_data_postgres::MAX_ROLE_MENTION_MEMBERS;
use tokio::sync::{Notify, RwLock};
use tracing::{info, warn};

use crate::prelude::*;
use crate::services::notifications::calculator::CalculatorContext;
use crate::services::notifications::push::VapidKeys;

pub mod calculator;
pub mod inbox;
pub mod preferences;
pub mod push;

pub struct ServiceNotifications {
    globals: Globals,
    vapid_keys: RwLock<Option<VapidKeys>>,
    push_notify: Arc<Notify>,
}

#[derive(Debug, Default)]
pub struct MentionedUsers {
    /// users who were directly mentioned
    pub users_from_direct: HashSet<UserId>,

    /// users who were mentioned from a role mention
    pub users_from_role: HashSet<UserId>,

    /// users who were mentioned from an everyone mention
    pub users_from_everyone: HashSet<UserId>,

    /// users who were mentioned due to being a channel recipient
    pub users_from_recipient: HashSet<UserId>,
}

impl MentionedUsers {
    /// get a set of all user ids that were mentioned
    pub fn all(&self) -> HashSet<UserId> {
        let mut all = HashSet::new();
        all.extend(&self.users_from_direct);
        all.extend(&self.users_from_role);
        all.extend(&self.users_from_everyone);
        all.extend(&self.users_from_recipient);
        all
    }
}

impl ServiceNotifications {
    pub fn new(globals: Globals) -> Self {
        Self {
            globals,
            vapid_keys: RwLock::new(None),
            push_notify: Arc::new(Notify::new()),
        }
    }

    /// create new vapid keys if they dont exist
    pub async fn init_vapid_keys(&self) -> Result<()> {
        let mut txn = self.globals.begin().await?;
        if txn.config_get().await?.is_none() {
            info!("initializing internal config");
            let (keypair, _) = ece::generate_keypair_and_auth_secret()
                .map_err(|e| Error::Internal(format!("VAPID key generation failed: {}", e)))?;
            let vapid_public_key = URL_SAFE_NO_PAD.encode(
                keypair
                    .pub_as_raw()
                    .map_err(|e| Error::Internal(format!("VAPID key encoding failed: {}", e)))?,
            );
            let vapid_private_key = URL_SAFE_NO_PAD.encode(
                keypair
                    .raw_components()
                    .map_err(|e| Error::Internal(format!("VAPID key encoding failed: {}", e)))?
                    .private_key(),
            );

            let mut jwk = jsonwebkey::JsonWebKey::new(jsonwebkey::Key::generate_p256());
            jwk.set_algorithm(jsonwebkey::Algorithm::ES256).unwrap();
            jwk.key_id = Some(nanoid::nanoid!());
            jwk.key_use = Some(jsonwebkey::KeyUse::Signing);

            txn.config_put(lamprey_backend_core::config::ConfigInternal {
                vapid_private_key,
                vapid_public_key,
                oidc_jwk_key: serde_json::to_string(&jwk)?,
                admin_token: None,
                federation_keys: vec![],
            })
            .await?;
        }
        txn.commit().await?;

        Ok(())
    }

    pub fn start_background_tasks(&self) {
        tokio::spawn(Self::spawn_push_task(
            self.globals.clone(),
            self.push_notify.clone(),
        ));
    }

    // NOTE: should ServiceNotifications *really* be in charge of inserting thread members?
    // TODO: fn process_message_inner -> Result, make process_message do logging
    pub async fn process_message(&self, channel: &Channel, message: &Message) {
        // ephemeral messages dont create notifications (or insert thread members)
        // TODO: move this logic into calculator
        if message.ephemeral {
            return;
        }

        // load additional context
        let srv = self.globals.services();

        // PERF: fetch replied_message, room, and mentioned_users in parallel
        let replied_message = if let Some(reply_id) = message.reply_id() {
            srv.messages.get(channel.id, reply_id, None).await.ok()
        } else {
            None
        };

        let room = if let Some(room_id) = channel.room_id {
            srv.rooms.get(room_id, None).await.ok()
        } else {
            None
        };

        let mentioned_users = match self.get_mentioned_users(channel, message).await {
            Ok(a) => a,
            Err(err) => {
                warn!("failed to get mentioned users: {err:?}");
                Default::default()
            }
        };

        let context = CalculatorContext {
            room: room.as_ref(),
            channel,
            replied_message: replied_message.as_ref(),
            message,
            mentioned_users: &mentioned_users,
        };

        let calc = self.calculator_for_message(context);

        let mut targets = mentioned_users.all();
        // NOTE: should this be part of mentioned_users?
        if let Some(replied_message) = &replied_message {
            targets.insert(replied_message.author_id);
        }

        let targets: Vec<UserId> = targets
            .into_iter()
            .filter(|&id| id != message.author_id) // TODO: move this logic into calculator
            .collect();
        if targets.is_empty() {
            return;
        }

        let mut txn = match self.globals.begin().await {
            Ok(d) => d,
            Err(err) => {
                warn!("failed to begin database transaction, skipping: {err:?}");
                return;
            }
        };

        let mut incr_mentions = vec![];
        let mut incr_unreads = vec![];
        let mut users_to_add_to_thread = vec![];
        let mut notifs_to_mark_pushed = vec![];
        let mut has_push_notifs = false;
        for target in &targets {
            let (action, notification) = match calc.calculate(*target).await {
                Ok(a) => a,
                Err(err) => {
                    warn!("failed to calculate actions for user {target:?}: {err:?}");
                    continue;
                }
            };

            if action.should_increment_mention_count() {
                incr_mentions.push(*target);
            }

            if action.should_increment_unread_count() {
                incr_unreads.push(*target);
            }

            if action.should_add_to_inbox() {
                if let Err(err) = txn.notification_add(*target, notification.clone()).await {
                    warn!("failed to add notification: {err:?}");
                } else if action.should_push() {
                    has_push_notifs = true;
                } else {
                    notifs_to_mark_pushed.push(notification.id);
                }
            }

            if action.should_add_to_thread() {
                users_to_add_to_thread.push(*target);
            }
        }

        if !notifs_to_mark_pushed.is_empty() {
            if let Err(err) = txn.notification_set_pushed(&notifs_to_mark_pushed).await {
                warn!("failed to mark notifications as pushed: {err:?}");
            }
        }

        // ensure the message author is a thread member
        if txn
            .thread_member_get(channel.id, message.author_id)
            .await
            .is_err()
        {
            users_to_add_to_thread.push(message.author_id);
        }

        let mut thread_members = vec![];
        if channel.ty.is_thread() && !users_to_add_to_thread.is_empty() {
            // TODO: skip thread_member_get_many if thread_member_put_bulk returns err
            let _ = txn
                .thread_member_put_bulk(channel.id, &users_to_add_to_thread)
                .await;
            thread_members = txn
                .thread_member_get_many(channel.id, &users_to_add_to_thread)
                .await
                .unwrap_or_default();
        }

        if !incr_mentions.is_empty() {
            if let Err(err) = srv
                .read_states
                .increment_mentions(channel.id, &incr_mentions)
                .await
            {
                warn!("failed to increment unread counts: {err:?}");
            }
        }

        // TODO: handle incr_unreads

        if let Err(err) = txn.commit().await {
            warn!("failed to commit database transaction: {err:?}");
        } else if has_push_notifs {
            self.push_notify.notify_one();
        }

        if !thread_members.is_empty() {
            let thread_id = channel.id;

            srv.channels.invalidate(thread_id).await;

            let msg = MessageSync::ThreadMemberUpsert {
                room_id: channel.room_id,
                thread_id,
                added: thread_members,
                removed: vec![],
            };

            if let Err(err) = self
                .globals
                .messaging()
                .broadcast_channel(thread_id, msg)
                .await
            {
                warn!("failed to broadcast thread member update: {err:?}");
            }
        }
    }

    /// get a set of ids of all users who were mentioned in a message
    async fn get_mentioned_users(
        &self,
        channel: &Channel,
        message: &Message,
    ) -> Result<MentionedUsers> {
        let mut m = MentionedUsers::default();
        let mentions = &message.latest_version.mentions;
        let mut data = self.globals.begin_read().await?;

        // add user mentions
        for u in &mentions.users {
            m.users_from_direct.insert(u.id);
        }

        // add recipients for dms
        if channel.ty.is_dm() {
            for recipient in &channel.recipients {
                m.users_from_recipient.insert(recipient.id);
            }
        }

        if mentions.everyone || !mentions.roles.is_empty() {
            let is_thread = channel.ty.is_thread();

            // collect role mentions
            for r in &mentions.roles {
                // TODO: read members from room actor, filter by role
                if let Ok(members) = data.role_member_list(r.id, Default::default()).await {
                    if !is_thread || members.items.len() as u32 <= MAX_ROLE_MENTION_MEMBERS {
                        for member in members.items {
                            m.users_from_role.insert(member.user_id);
                        }
                    }
                }
            }

            // collect everyone mentions
            if mentions.everyone {
                let everyone_ids = if is_thread {
                    data.thread_member_list_all(channel.id)
                        .await
                        .ok()
                        .map(|members| members.into_iter().map(|u| u.user_id).collect::<Vec<_>>())
                } else if let Some(room_id) = channel.room_id {
                    data.room_member_list_all(room_id)
                        .await
                        .ok()
                        .map(|members| members.into_iter().map(|u| u.user_id).collect::<Vec<_>>())
                } else {
                    // TODO: handle dms (@everyone mentions all recipients in dms/gdms)
                    None
                };

                if let Some(ids) = everyone_ids {
                    m.users_from_everyone.extend(ids);
                }
            }
        }

        Ok(m)
    }

    /// add a notification
    ///
    /// inserts into the database and executes any needed actions
    pub async fn create(&self, _user_id: UserId, _notification: Notification) -> Result<()> {
        todo!()
        // let action = self.calculate_actions(user_id, &notification).await?;

        // match (action.should_add_to_inbox(), action.should_push()) {
        //     (true, true) => {
        //         let mut data = self.state.acquire_data().await?;
        //         data.notification_add(user_id, notification).await?;
        //         data.commit().await?;
        //     }
        //     (true, false) => {
        //         let mut data = self.state.acquire_data().await?;
        //         data.notification_add(user_id, notification.clone()).await?;
        //         data.notification_set_pushed(&[notification.id]).await?;
        //         data.commit().await?;
        //     }
        //     (false, true) => {
        //         // NOTE: this branch currently isn't reachable
        //         // TODO: durable pushing without adding to inbox
        //         todo!()
        //     }
        //     (false, false) => {}
        // }

        // Ok(())
    }
}
