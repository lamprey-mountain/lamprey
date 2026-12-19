use lamprey_macros::endpoint;

/// Thread member list
#[endpoint(
    get,
    path = "/thread/{thread_id}/member",
    tags = ["thread"],
    scopes = [Full],
    response(OK, body = PaginationResponse<ThreadMember>, description = "success"),
)]
pub mod thread_member_list {
    use crate::v1::types::{ChannelId, PaginationQuery, PaginationResponse, ThreadMember, UserId};

    pub struct Request {
        #[path]
        pub thread_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<UserId>,
    }

    pub struct Response {
        #[json]
        pub members: PaginationResponse<ThreadMember>,
    }
}

/// Thread member get
#[endpoint(
    get,
    path = "/thread/{thread_id}/member/{user_id}",
    tags = ["thread"],
    scopes = [Full],
    response(OK, body = ThreadMember, description = "success"),
)]
pub mod thread_member_get {
    use crate::v1::types::misc::UserIdReq;
    use crate::v1::types::{ChannelId, ThreadMember};

    pub struct Request {
        #[path]
        pub thread_id: ChannelId,

        #[path]
        pub user_id: UserIdReq,
    }

    pub struct Response {
        #[json]
        pub member: ThreadMember,
    }
}

/// Thread member add
#[endpoint(
    put,
    path = "/thread/{thread_id}/member/{user_id}",
    tags = ["thread"],
    scopes = [Full],
    permissions_optional = [MemberKick],
    audit_log_events = ["ThreadMemberAdd"],
    response(OK, body = ThreadMember, description = "success"),
    response(NOT_MODIFIED, description = "not modified"),
)]
pub mod thread_member_add {
    use crate::v1::types::misc::UserIdReq;
    use crate::v1::types::{ChannelId, ThreadMember, ThreadMemberCreate};

    pub struct Request {
        #[path]
        pub thread_id: ChannelId,

        #[path]
        pub user_id: UserIdReq,

        #[json]
        pub member: ThreadMemberCreate,
    }

    pub struct Response {
        #[json]
        pub member: ThreadMember,
    }
}

/// Thread member delete
#[endpoint(
    delete,
    path = "/thread/{thread_id}/member/{user_id}",
    tags = ["thread"],
    scopes = [Full],
    permissions_optional = [MemberKick],
    audit_log_events = ["ThreadMemberRemove"],
    response(NO_CONTENT, description = "success"),
)]
pub mod thread_member_delete {
    use crate::v1::types::ChannelId;
    use crate::v1::types::misc::UserIdReq;

    pub struct Request {
        #[path]
        pub thread_id: ChannelId,

        #[path]
        pub user_id: UserIdReq,
    }

    pub struct Response {}
}

/// Thread list
#[endpoint(
    get,
    path = "/channel/{channel_id}/thread",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = ThreadList, description = "List channel threads success"),
)]
pub mod thread_list {
    use crate::v1::types::{
        ChannelId, PaginationQuery,
        thread::{ThreadInclude, ThreadList},
    };

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<ChannelId>,

        #[query]
        pub include: ThreadInclude,
    }

    pub struct Response {
        #[json]
        pub body: ThreadList,
    }
}

/// Thread list archived
#[endpoint(
    get,
    path = "/channel/{channel_id}/thread/archived",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = ThreadList, description = "List archived threads success"),
)]
pub mod thread_list_archived {
    use crate::v1::types::{
        ChannelId, PaginationQuery,
        thread::{ThreadInclude, ThreadList},
    };

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<ChannelId>,

        #[query]
        pub include: ThreadInclude,
    }

    pub struct Response {
        #[json]
        pub body: ThreadList,
    }
}

/// Thread list removed
#[endpoint(
    get,
    path = "/channel/{channel_id}/thread/removed",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ThreadManage],
    response(OK, body = ThreadList, description = "List removed threads success"),
)]
pub mod thread_list_removed {
    use crate::v1::types::{
        ChannelId, PaginationQuery,
        thread::{ThreadInclude, ThreadList},
    };

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<ChannelId>,

        #[query]
        pub include: ThreadInclude,
    }

    pub struct Response {
        #[json]
        pub body: ThreadList,
    }
}

/// Thread create
#[endpoint(
    post,
    path = "/channel/{channel_id}/thread",
    tags = ["thread"],
    scopes = [Full],
    permissions_optional = [ThreadCreatePublic, ThreadCreatePrivate],
    response(CREATED, body = Channel, description = "Create thread success"),
)]
pub mod thread_create {
    use crate::v1::types::{Channel, ChannelCreate, ChannelId};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[json]
        pub thread: ChannelCreate,
    }

    pub struct Response {
        #[json]
        pub thread: Channel,
    }
}

/// Thread create from message
#[endpoint(
    post,
    path = "/channel/{channel_id}/message/{message_id}/thread",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ThreadCreatePublic],
    response(CREATED, body = Channel, description = "Create thread success"),
    response(CONFLICT, description = "A thread for this message already exists"),
)]
pub mod thread_create_from_message {
    use crate::v1::types::{Channel, ChannelCreate, ChannelId, MessageId};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[path]
        pub message_id: MessageId,

        #[json]
        pub thread: ChannelCreate,
    }

    pub struct Response {
        #[json]
        pub thread: Channel,
    }
}

/// Thread list room
///
/// List all active threads in a room
#[endpoint(
    get,
    path = "/room/{room_id}/thread",
    tags = ["thread"],
    scopes = [Full],
    response(OK, body = ThreadList, description = "List room threads success"),
)]
pub mod thread_list_room {
    use crate::v1::types::RoomId;
    use crate::v1::types::thread::{ThreadInclude, ThreadList};

    pub struct Request {
        #[path]
        pub room_id: RoomId,

        #[query]
        pub include: ThreadInclude,
    }

    pub struct Response {
        #[json]
        pub content: ThreadList,
    }
}

/// Thread activity
#[endpoint(
    get,
    path = "/channel/{channel_id}/activity",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = MessageList, description = "List activity success"),
)]
pub mod thread_activity {
    use crate::v1::types::{ChannelId, MessageId, MessageList, PaginationQuery};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<MessageId>,
    }

    pub struct Response {
        #[json]
        pub body: MessageList,
    }
}

/// Channel member search
///
/// If this is a thread, search thread members. Otherwise, search all room members who can view this thread.
#[endpoint(
    get,
    path = "/channel/{channel_id}/member/search",
    tags = ["thread"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = ChannelMemberSearchResponse, description = "success"),
)]
pub mod channel_member_search {
    use crate::v1::types::{ChannelId, ChannelMemberSearch, ChannelMemberSearchResponse};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub search: ChannelMemberSearch,
    }

    pub struct Response {
        #[json]
        pub results: ChannelMemberSearchResponse,
    }
}

/// Thread list atom/rss (TODO)
///
/// Get an atom or rss feed of threads for this channel
// TODO: implement this
// TODO: implement a version for all {room,category} threads?
#[endpoint(
    get,
    path = "/channel/{channel_id}/thread.atom",
    tags = ["thread"],
    scopes = [Full],
    response(OK, description = "success"),
)]
pub mod thread_list_atom {
    use crate::v1::types::{ChannelId, PaginationQuery};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<ChannelId>,
    }

    pub struct Response {
        // TODO: how do i type this?
    }
}
