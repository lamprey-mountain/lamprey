pub mod ack;
pub mod admin;
pub mod application;
pub mod audit_logs;
pub mod auth;
pub mod automod;
pub mod calendar;
pub mod channel;
pub mod components;
pub mod document;
pub mod e2ee;
pub mod email;
pub mod embed;
pub mod emoji;
pub mod error;
pub mod federation;
pub mod harvest;
pub mod headers;
pub mod ids;
pub mod interactions;
pub mod invite;
pub mod media;
pub mod message;
pub mod mirror;
pub mod misc;
pub mod moderation;
pub mod notifications;
pub mod oauth;
pub mod pack;
pub mod pagination;
pub mod permission;
pub mod preferences;
pub mod presence;
pub mod push;
#[cfg(feature = "serde")]
pub mod query;
pub mod reaction;
pub mod redex;
pub mod repo;
pub mod role;
pub mod room;
pub mod room_analytics;
pub mod room_ban;
pub mod room_member;
pub mod room_template;
pub mod search;
pub mod server;
pub mod session;
pub mod sync;
pub mod tag;
pub mod text;
pub mod thread;
pub mod thread_member;
pub mod unfurl;
pub mod user;
pub mod user_connection;
pub mod util;
pub mod visibility;
pub mod voice;
pub mod webhook;

pub use media::{
    Audio, Image, MediaTrack, MediaTrackInfo, MediaV0, Mime, Mixed, Text, TimedText, TrackSource,
    Video,
};

// TODO: probably should stop exporting *everything*
pub use audit_logs::*;
pub use channel::*;
pub use embed::*;
pub use ids::*;
pub use invite::*;
pub use message::*;
pub use pagination::*;
pub use permission::*;
pub use role::*;
pub use room::*;
pub use room_member::*;
pub use session::*;
pub use sync::*;
pub use thread_member::*;
pub use user::*;

// TEMP: reexport
pub use mirror::ChannelSync;

use crate::util::registry::export_models;

export_models!(
    use ack,
    use application,
    use audit_logs,
    use auth,
    use automod,
    use calendar,
    use channel,
    use components,
    use document,
    use e2ee,
    use email,
    use embed,
    use emoji,
    use error,
    use harvest,
    use ids,
    use interactions,
    use invite,
    // use media, // the v1 api uses v2 media types
    use message,
    use notifications,
    use oauth,
    use pack,
    use preferences,
    use presence,
    use push,
    use reaction,
    use redex,
    use repo,
    use role,
    use room,
    use room_analytics,
    use room_ban,
    use room_member,
    use room_template,
    use search,
    use server,
    use session,
    use sync,
    use tag,
    use thread,
    use thread_member,
    use unfurl,
    use user,
    use user_connection,
    use voice,
    use webhook
);
