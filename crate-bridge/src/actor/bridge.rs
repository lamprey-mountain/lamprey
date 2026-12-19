#[cfg(test)]
mod realm_unlink;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use tracing::error;
use url::Url;

use crate::bridge_old::{
    Portal, PortalCreate, PortalDiscord, PortalEvent, PortalHandle, PortalId, PortalLamprey, Realm,
    RealmDiscord, RealmHandle, RealmId, RealmLamprey,
};
use crate::database::Database;
use crate::prelude::*;
use crate::types::{PendingLink, PendingLinkId, PendingRealmLink};

// TODO: make these commands platform-agnostic
#[derive(Debug, Clone, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum BridgeCommand {
    /// Discord requests a link
    PortalLinkRequest {
        discord_guild_id: discord::GuildId,
        discord_channel_id: discord::ChannelId,
        lamprey_channel_id: lamprey::ChannelId,
        webhook_url: Url,
        webhook_id: discord::WebhookId,
        discord_last_id: discord::MessageId,
    },

    /// Lamprey received !accept or !reject
    PortalLinkResponse {
        lamprey_channel_id: lamprey::ChannelId,
        lamprey_room_id: lamprey::RoomId,
        accepted: bool,
        lamprey_last_id: lamprey::MessageId,
    },

    /// Discord requests unlink
    PortalUnlink {
        discord_channel_id: discord::ChannelId,
    },

    RealmLinkRequest {
        discord_guild_id: discord::GuildId,
        discord_channel_id: discord::ChannelId,
        lamprey_room_id: lamprey::RoomId,
        continuous: bool,
    },

    RealmLinkResponse {
        lamprey_room_id: lamprey::RoomId,
        accepted: bool,
    },

    RealmUnlink {
        discord_guild_id: discord::GuildId,
    },
}

/// an event that's broadcast to a bridge
// TODO: clean up/remove unused variants (after making sure they actually aren't needed)
// TODO: dont use bridge_old types
#[derive(Debug, Clone)]
pub enum BridgeEvent {
    /// load a realm from the database
    RealmInit(bridge_old::Realm, RealmHandle),

    /// a realm has been unlinked
    ///
    /// platforms should tear down all of its state. the sender is responsible
    /// for removing the realm and its portals from the database.
    RealmDeleted(RealmId),

    // TODO: add these
    // RealmCreated,
    // RealmEvent,
    // RealmDeleted,

    // TODO: make this event platform agnostic
    RealmLinkRequest {
        lamprey_room_id: lamprey::RoomId,
    },

    // TODO: make this event platform agnostic
    RealmLinkResponse {
        discord_guild_id: discord::GuildId,
        discord_channel_id: discord::ChannelId,
        accepted: bool,
    },

    /// load a portal from the database
    PortalInit(Portal, PortalHandle),

    /// a portal has been newly created
    PortalCreated(Portal, PortalHandle),

    /// an event for a portal
    PortalEvent(PortalId, PortalEvent),

    /// a portal should be deleted
    ///
    /// the sender of this event should delete stuff from the database
    PortalDeleted(PortalId),

    // TODO: make this event platform agnostic
    // TODO(?): ues PortalRequest(PortalCreate)
    /// a portal has been requested to be created
    ///
    /// Lamprey should send "Reply !accept or !reject"
    PortalLinkRequest {
        lamprey_channel_id: lamprey::ChannelId,
    },

    // TODO: make this event platform agnostic
    /// a portal request has been resolved
    ///
    /// Discord should notify user of success/failure
    PortalLinkResponse {
        discord_channel_id: discord::ChannelId,
        accepted: bool,
    },

    PresenceUpdate(discord::Presence),
    // TODO: more events
    // PortalUpdate,
    // UserUpdate,
    // MemberCreate,
    // MemberUpdate,
    // MemberDelete,
    // PresenceUpdate,

    // UserUpdate {
    //     source_user_id: UserId,
    //     avatar_url: Option<Url>,
    //     banner_url: Option<Url>,
    // },
}

impl BridgeEvent {
    /// Returns `true` if the bridge event is [`RealmInit`].
    ///
    /// [`RealmInit`]: BridgeEvent::RealmInit
    #[must_use]
    pub fn is_realm_init(&self) -> bool {
        matches!(self, Self::RealmInit(..))
    }
}

pub struct BridgeActor {
    rx: mpsc::Receiver<BridgeCommand>,
    events: ActorEvents,
    db: Arc<dyn Database>,
    pending_links: HashMap<lamprey::ChannelId, PendingLink>,
    pending_realm_links: HashMap<lamprey::RoomId, PendingRealmLink>,
}

/// Only the actor publishes committed deletions. Retire the channel before
/// notifying observers, even if nobody is listening to bridge events.
struct ActorEvents {
    tx: broadcast::Sender<Arc<BridgeEvent>>,
    bridge: bridge_old::BridgeHandle,
}

impl ActorEvents {
    fn send(
        &self,
        event: Arc<BridgeEvent>,
    ) -> CoreResult<usize, broadcast::error::SendError<Arc<BridgeEvent>>> {
        match *event {
            BridgeEvent::PortalDeleted(id) => self.bridge.remove_portal_handle(id),
            BridgeEvent::RealmDeleted(id) => self.bridge.remove_realm_handle(id),
            _ => {}
        }
        self.tx.send(event)
    }
}

impl BridgeActor {
    pub fn new(
        rx: mpsc::Receiver<BridgeCommand>,
        events: broadcast::Sender<Arc<BridgeEvent>>,
        db: Arc<dyn Database>,
        bridge_handle: crate::bridge_old::BridgeHandle,
    ) -> Self {
        Self {
            rx,
            events: ActorEvents {
                tx: events,
                bridge: bridge_handle,
            },
            db,
            pending_links: HashMap::new(),
            pending_realm_links: HashMap::new(),
        }
    }

    pub async fn run(mut self) {
        while let Some(cmd) = self.rx.recv().await {
            self.handle_command(cmd).await;
        }
    }

    #[tracing::instrument(name = "bridge.command", skip_all, fields(kind = <&'static str>::from(&cmd)))]
    async fn handle_command(&mut self, cmd: BridgeCommand) {
        match cmd {
            BridgeCommand::PortalLinkRequest {
                discord_guild_id,
                discord_channel_id,
                lamprey_channel_id,
                webhook_url,
                webhook_id,
                discord_last_id,
            } => {
                // 1. Check DB for existing link (both sides)
                if let Ok(Some(_)) = self
                    .db
                    .portal_get_by_discord_channel(discord_channel_id.to_string())
                    .await
                {
                    let _ = self.events.send(Arc::new(BridgeEvent::PortalLinkResponse {
                        discord_channel_id,
                        accepted: false,
                    }));
                    return;
                }

                if let Ok(Some(_)) = self
                    .db
                    .portal_get_by_lamprey_channel(lamprey_channel_id.to_string())
                    .await
                {
                    let _ = self.events.send(Arc::new(BridgeEvent::PortalLinkResponse {
                        discord_channel_id,
                        accepted: false,
                    }));
                    return;
                }

                // 2. Check self.pending_links
                if self.pending_links.contains_key(&lamprey_channel_id) {
                    let _ = self.events.send(Arc::new(BridgeEvent::PortalLinkResponse {
                        discord_channel_id,
                        accepted: false,
                    }));
                    return;
                }

                // 3. Store in pending_links
                let pending_id = PendingLinkId::new();
                self.pending_links.insert(
                    lamprey_channel_id,
                    PendingLink {
                        id: pending_id,
                        discord_guild_id,
                        discord_channel_id,
                        lamprey_channel_id,
                        webhook_url,
                        webhook_id,
                        confirmation_message_id: None,
                        discord_last_id,
                    },
                );

                // 4. Send BridgeEvent::LinkRequest to Lamprey
                let _ = self.events.send(Arc::new(BridgeEvent::PortalLinkRequest {
                    lamprey_channel_id,
                }));
            }

            BridgeCommand::PortalLinkResponse {
                lamprey_channel_id,
                lamprey_room_id,
                accepted,
                lamprey_last_id,
            } => {
                // 1. Remove from pending_links
                if let Some(pending) = self.pending_links.remove(&lamprey_channel_id) {
                    // 2. If accepted, create Portal in DB, broadcast PortalCreated
                    if accepted {
                        let portal_id = PortalId::new();
                        let portal = Portal {
                            id: portal_id,
                            realm_id: None,
                            lamprey: Some(PortalLamprey {
                                channel_id: pending.lamprey_channel_id,
                                room_id: lamprey_room_id,
                                last_id: lamprey_last_id,
                            }),
                            discord: Some(PortalDiscord {
                                guild_id: pending.discord_guild_id,
                                parent_id: None,
                                channel_id: pending.discord_channel_id,
                                webhook_url: pending.webhook_url,
                                webhook_id: Some(pending.webhook_id),
                                last_id: pending.discord_last_id,
                            }),
                        };

                        match self.db.portal_create(portal.clone()).await {
                            Ok(()) => {
                                let handle = self.events.bridge.create_portal_handle(portal.id);
                                let _ = self
                                    .events
                                    .send(Arc::new(BridgeEvent::PortalCreated(portal, handle)));
                            }
                            Err(err) => error!(
                                portal_id = %portal.id,
                                "failed to store linked portal: {err}"
                            ),
                        }
                    }

                    // TODO: more granular link response status
                    // enum LinkResponseStatus {
                    //     Accepted,
                    //     Rejected,
                    //     Errored, // with eg. sqlx db error
                    // }

                    // 3. Broadcast LinkResult to Discord
                    let _ = self.events.send(Arc::new(BridgeEvent::PortalLinkResponse {
                        discord_channel_id: pending.discord_channel_id,
                        accepted,
                    }));
                }
            }

            BridgeCommand::PortalUnlink { discord_channel_id } => {
                let portal = match self
                    .db
                    .portal_get_by_discord_channel(discord_channel_id.to_string())
                    .await
                {
                    Ok(Some(portal)) => portal,
                    Ok(None) => return,
                    Err(err) => {
                        error!(%discord_channel_id, "failed to look up portal to unlink: {err}");
                        return;
                    }
                };

                if let Err(err) = self.db.portal_delete(portal.id).await {
                    error!(portal_id = %portal.id, "failed to delete portal: {err}");
                    return;
                }

                let _ = self
                    .events
                    .send(Arc::new(BridgeEvent::PortalDeleted(portal.id)));
            }
            BridgeCommand::RealmLinkRequest {
                discord_guild_id,
                discord_channel_id,
                lamprey_room_id,
                continuous,
            } => {
                // 1. Check DB for existing link (both sides)
                if let Ok(realms) = self.db.realm_list().await {
                    let existing = realms.iter().any(|realm| {
                        realm
                            .discord
                            .as_ref()
                            .is_some_and(|d| d.guild_id == discord_guild_id)
                            || realm
                                .lamprey
                                .as_ref()
                                .is_some_and(|l| l.room_id == lamprey_room_id)
                    });
                    if existing {
                        let _ = self.events.send(Arc::new(BridgeEvent::RealmLinkResponse {
                            discord_guild_id,
                            discord_channel_id,
                            accepted: false,
                        }));
                        return;
                    }
                }

                // 2. Check self.pending_realm_links
                if self.pending_realm_links.contains_key(&lamprey_room_id) {
                    // already pending
                    return;
                }

                // 3. Store in pending_realm_links
                let pending_id = PendingLinkId::new();
                self.pending_realm_links.insert(
                    lamprey_room_id,
                    PendingRealmLink {
                        id: pending_id,
                        discord_guild_id,
                        discord_channel_id,
                        lamprey_room_id,
                        continuous,
                        confirmation_message_id: None,
                    },
                );

                // 4. Send BridgeEvent::RealmLinkRequest to Lamprey
                let _ = self
                    .events
                    .send(Arc::new(BridgeEvent::RealmLinkRequest { lamprey_room_id }));
            }
            BridgeCommand::RealmLinkResponse {
                lamprey_room_id,
                accepted,
            } => {
                // 1. Remove from pending_links
                if let Some(pending) = self.pending_realm_links.remove(&lamprey_room_id) {
                    // 2. If accepted, create Realm in DB, broadcast RealmCreated (or similar)
                    if accepted {
                        let realm_id = RealmId::new();
                        let realm = Realm {
                            id: realm_id,
                            continuous: pending.continuous,
                            lamprey: Some(RealmLamprey {
                                room_id: pending.lamprey_room_id,
                            }),
                            discord: Some(RealmDiscord {
                                guild_id: pending.discord_guild_id,
                            }),
                        };

                        if self.db.realm_create(realm.clone()).await.is_ok() {
                            let handle = self.events.bridge.create_realm_handle(realm.id);
                            let _ = self
                                .events
                                .send(Arc::new(BridgeEvent::RealmInit(realm, handle)));
                        }
                    }

                    // 3. Broadcast LinkResult to Discord
                    let _ = self.events.send(Arc::new(BridgeEvent::RealmLinkResponse {
                        discord_guild_id: pending.discord_guild_id,
                        discord_channel_id: pending.discord_channel_id,
                        accepted,
                    }));
                }
            }
            BridgeCommand::RealmUnlink { discord_guild_id } => {
                let realms = match self.db.realm_list().await {
                    Ok(realms) => realms,
                    Err(err) => {
                        error!(%discord_guild_id, "failed to list realms to unlink: {err}");
                        return;
                    }
                };

                let Some(realm) = realms.into_iter().find(|realm| {
                    realm
                        .discord
                        .as_ref()
                        .is_some_and(|d| d.guild_id == discord_guild_id)
                }) else {
                    return;
                };

                // delete all child portals and the realm in one transaction so a
                // failed unlink cannot leave partial portal deletions behind
                let deleted_portals = match self.db.realm_delete_with_portals(realm.id).await {
                    Ok(portals) => portals,
                    Err(err) => {
                        error!(realm_id = %realm.id, "failed to unlink realm: {err}");
                        return;
                    }
                };

                for portal_id in deleted_portals {
                    let _ = self
                        .events
                        .send(Arc::new(BridgeEvent::PortalDeleted(portal_id)));
                }

                let _ = self
                    .events
                    .send(Arc::new(BridgeEvent::RealmDeleted(realm.id)));
            }
        }
    }
}
