use lamprey_macros::endpoint;

/// Dm initialize
///
/// Get or create a direct message thread.
#[endpoint(
    post,
    path = "/user/@self/dm/{target_id}",
    tags = ["dm"],
    scopes = [Full],
    permissions = [DmCreate],
    response(CREATED, body = Channel, description = "new dm created"),
    response(OK, body = Channel, description = "already exists"),
)]
#[deprecated = "use channel_create_dm"]
pub mod dm_init {
    use crate::v1::types::{Channel, UserId};

    pub struct Request {
        #[path]
        pub target_id: UserId,
    }

    pub struct Response {
        #[json]
        pub channel: Channel,
    }
}

/// Dm get
///
/// Get a direct message room.
#[endpoint(
    get,
    path = "/user/@self/dm/{target_id}",
    tags = ["dm"],
    scopes = [Full],
    response(OK, body = Channel, description = "success"),
)]
pub mod dm_get {
    use crate::v1::types::{Channel, UserId};

    pub struct Request {
        #[path]
        pub target_id: UserId,
    }

    pub struct Response {
        #[json]
        pub channel: Channel,
    }
}

/// Dm list
///
/// List direct message channels.
#[endpoint(
    get,
    path = "/user/{user_id}/dm",
    tags = ["dm"],
    scopes = [Full],
    response(OK, body = PaginationResponse<Channel>, description = "success"),
)]
pub mod dm_list {
    use crate::v1::types::misc::UserIdReq;
    use crate::v1::types::{Channel, MessageVerId, PaginationQuery, PaginationResponse};

    pub struct Request {
        #[path]
        pub user_id: UserIdReq,

        #[query]
        pub pagination: PaginationQuery<MessageVerId>,
    }

    pub struct Response {
        #[json]
        pub channels: PaginationResponse<Channel>,
    }
}

/// Channel hide dm
///
/// Hide a direct message or group direct message channel from the dm list. It
/// will be shown again when a message is sent, when it's searched for, or when
/// a dm is started with the other user.
#[endpoint(
    put,
    path = "/channel/{channel_id}/hide",
    tags = ["dm"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Channel, description = "success"),
)]
pub mod dm_hide {
    use crate::v1::types::{Channel, ChannelId};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,
    }

    pub struct Response {
        #[json]
        pub channel: Channel,
    }
}

/// Channel unhide dm
///
/// Show a hidden direct message or group direct message channel in the dm list
/// again.
#[endpoint(
    post,
    path = "/channel/{channel_id}/unhide",
    tags = ["dm"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Channel, description = "success"),
)]
pub mod dm_unhide {
    use crate::v1::types::{Channel, ChannelId};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,
    }

    pub struct Response {
        #[json]
        pub channel: Channel,
    }
}
