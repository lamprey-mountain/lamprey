//! services and other shared logic

// TODO: use a (proc)macro for this? read all files in service, create services
//
// ```rs
// // services/foo/mod.rs
// #[service]
// pub struct ServiceFoo {
//     globals: Globals,
//     ...
// }
//
// impl Service for ServiceFoo { ... }
// ```
//
// then in services/mod.rs expand out
// - pub mod foo;
// - use foo::ServiceFoo;
// - fn new() body
// - fn start_background_tasks() body
// - fn shutdown() body

use auth::ServiceAuth;
use cache::ServiceCache;
use channel::ServiceChannels;
use config::ServiceConfig;
use connections::ServiceConnections;
use email::ServiceEmail;
use embed::ServiceEmbed;
use emoji::ServiceEmoji;
use federation::ServiceFederation;
use harvest::ServiceHarvest;
use health::ServiceHealth;
use ips::ServiceIps;
use lamprey_script::Engine;
use media::ServiceMedia;
use messages::ServiceMessages;
use oauth_provider::ServiceOauthProvider;
use oauth2::ServiceOauth;
use permissions::ServicePermissions;
use redexes::ServiceRedexes;
use role::ServiceRoles;
use room_analytics::ServiceRoomAnalytics;
use room_template::ServiceRoomTemplates;
use rooms::ServiceRooms;
use sessions::ServiceSessions;
use tag::ServiceTags;
use tracing::error;
use users::ServiceUsers;
use webhook::ServiceWebhooks;

use crate::{
    prelude::*,
    services::{
        admin::ServiceAdmin, audit_logs::ServiceAuditLogs, automod::ServiceAutomod,
        calendar::ServiceCalendar, documents::ServiceDocuments, http::ServiceHttp,
        interactions::ServiceInteractions, member_lists::ServiceMemberLists,
        notifications::ServiceNotifications, presence::ServicePresence,
        read_states::ServiceReadStates, search::ServiceSearch, voice::ServiceVoice,
    },
};

pub mod admin;
pub mod audit_logs;
pub mod auth;
pub mod automod;
pub mod cache;
pub mod calendar;
pub mod channel;
pub mod config;
pub mod connections;
pub mod documents;
pub mod e2ee;
pub mod email;
pub mod embed;
pub mod emoji;
pub mod federation;
pub mod harvest;
pub mod health;
pub mod http;
pub mod interactions;
pub mod invites;
pub mod ips;
pub mod media;
pub mod member_lists;
pub mod messages;
pub mod notifications;
pub mod oauth2;
pub mod oauth_provider;
pub mod permissions;
pub mod presence;
pub mod read_states;
pub mod redexes;
pub mod role;
pub mod room_analytics;
pub mod room_template;
pub mod rooms;
pub mod search;
pub mod sessions;
pub mod tag;
pub mod users;
pub mod voice;
pub mod webhook;

pub struct Services {
    pub admin: ServiceAdmin,
    pub audit_logs: ServiceAuditLogs,
    pub auth: ServiceAuth,
    pub automod: ServiceAutomod,
    pub cache: ServiceCache,
    pub calendar: ServiceCalendar,
    pub channels: ServiceChannels,
    pub config: ServiceConfig,
    pub connections: ServiceConnections,
    pub documents: ServiceDocuments,
    pub email: ServiceEmail,
    pub embed: ServiceEmbed,
    pub emoji: ServiceEmoji,
    pub federation: ServiceFederation,
    pub harvest: ServiceHarvest,
    pub health: ServiceHealth,
    pub http: ServiceHttp,
    pub interactions: ServiceInteractions,
    pub ips: ServiceIps,
    pub media: ServiceMedia,
    pub member_lists: ServiceMemberLists,
    pub messages: ServiceMessages,
    pub notifications: ServiceNotifications,
    pub oauth: ServiceOauth,
    pub oauth_provider: ServiceOauthProvider,
    pub perms: ServicePermissions,
    pub presence: ServicePresence,
    pub read_states: ServiceReadStates,
    pub redexes: ServiceRedexes,
    pub role: ServiceRoles,
    pub room_analytics: ServiceRoomAnalytics,
    pub room_templates: ServiceRoomTemplates,
    pub rooms: ServiceRooms,
    pub search: ServiceSearch,
    pub sessions: ServiceSessions,
    pub tag: ServiceTags,
    pub users: ServiceUsers,
    pub voice: ServiceVoice,
    pub webhook: ServiceWebhooks,
    pub state: Globals,
}

impl Services {
    pub fn new(globals: Globals, redex_engine: Option<Engine>) -> Self {
        Self {
            admin: ServiceAdmin::new(globals.clone()),
            audit_logs: ServiceAuditLogs::new(globals.clone()),
            auth: ServiceAuth::new(globals.clone()),
            automod: ServiceAutomod::new(globals.clone()),
            cache: ServiceCache::new(globals.clone()),
            calendar: ServiceCalendar::new(globals.clone()),
            channels: ServiceChannels::new(globals.clone()),
            config: ServiceConfig::new(globals.clone()),
            connections: ServiceConnections::new(globals.clone()),
            documents: ServiceDocuments::new(globals.clone()),
            email: ServiceEmail::new(globals.clone()),
            embed: ServiceEmbed::new(globals.clone()),
            emoji: ServiceEmoji::new(globals.clone()),
            federation: ServiceFederation::new(globals.clone()),
            harvest: ServiceHarvest::new(globals.clone()),
            health: ServiceHealth::new(globals.clone()),
            http: ServiceHttp::new(globals.clone()),
            interactions: ServiceInteractions::new(globals.clone()),
            ips: ServiceIps::new(globals.clone()),
            media: ServiceMedia::new(globals.clone()),
            member_lists: ServiceMemberLists::new(globals.clone()),
            messages: ServiceMessages::new(globals.clone()),
            notifications: ServiceNotifications::new(globals.clone()),
            oauth: ServiceOauth::new(globals.clone()),
            oauth_provider: ServiceOauthProvider::new(globals.clone()),
            perms: ServicePermissions::new(globals.clone()),
            presence: ServicePresence::new(globals.clone()),
            read_states: ServiceReadStates::new(globals.clone()),
            redexes: ServiceRedexes::new(globals.clone(), redex_engine),
            role: ServiceRoles::new(globals.clone()),
            room_analytics: ServiceRoomAnalytics::new(globals.clone()),
            rooms: ServiceRooms::new(globals.clone()),
            room_templates: ServiceRoomTemplates::new(globals.clone()),
            search: ServiceSearch::new(globals.clone()),
            sessions: ServiceSessions::new(globals.clone()),
            tag: ServiceTags::new(globals.clone()),
            users: ServiceUsers::new(globals.clone()),
            voice: ServiceVoice::new(globals.clone()),
            webhook: ServiceWebhooks::new(globals.clone()),
            state: globals,
        }
    }

    pub async fn start_background_tasks(&self) {
        self.admin.start_background_tasks();
        self.cache.start_background_tasks();
        self.channels.start_background_tasks();
        self.documents.start_background_tasks();
        self.email.start_background_tasks();
        self.embed.start_workers().await;
        self.federation.start_background_tasks();
        self.harvest.start_background_tasks();
        self.member_lists.start_background_tasks();
        self.notifications.start_background_tasks();
        self.oauth.start_background_tasks();
        self.read_states.start_background_tasks();
        self.room_analytics.spawn_snapshot_task();
        self.search.start_background_tasks();
    }

    // TODO: cleanly shutdown
    pub async fn shutdown(&self) {
        // only shut own the services that need to be shut down
        self.documents.unload_all().await;
        if let Err(err) = self.read_states.flush().await {
            error!("failed to flush read states on shutdown: {err}");
        }
    }
}

pub trait Service {
    fn new(state: Globals) -> Self;

    /// start background tasks
    fn start_background_tasks(&self) {}

    // /// cleanly shutdown
    // fn shutdown(&self) -> impl Future {}
}

// pub trait ResourceService {
//     type Id;
//     type Item;

//     async fn get(&self, id: Self::Id) -> Result<Option<Self::Item>>;
// }

// pub trait CreatableResourceService: ResourceService {
//     type Create;

//     fn create(&self, create: Self::Create) -> Result<Self::Item>;
// }

// pub trait UpdateableResourceService: ResourceService {}
// pub trait DeleteableResourceService: ResourceService {}
// pub trait ListableResourceService: ResourceService {}
