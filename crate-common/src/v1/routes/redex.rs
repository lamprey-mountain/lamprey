use lamprey_macros::endpoint;

/// Redex create
///
/// Create a new redex in a channel
#[endpoint(
    post,
    path = "/channel/{channel_id}/redex",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    audit_log_events = ["RedexCreate"],
    response(CREATED, body = Redex, description = "Create redex success"),
)]
pub mod redex_create {
    use crate::v1::types::{
        ChannelId,
        redex::{Redex, RedexCreate},
    };

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[json]
        pub redex: RedexCreate,
    }

    pub struct Response {
        #[json]
        pub redex: Redex,
    }
}

/// Redex list
///
/// List redexes in a channel
#[endpoint(
    get,
    path = "/channel/{channel_id}/redex",
    tags = ["redex", "badge.public"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = PaginationResponse<Redex>, description = "List redexes success"),
)]
pub mod redex_list {
    use crate::v1::types::{ChannelId, PaginationQuery, PaginationResponse, RedexId, redex::Redex};

    pub struct Request {
        #[path]
        pub channel_id: ChannelId,

        #[query]
        pub pagination: PaginationQuery<RedexId>,
    }

    pub struct Response {
        #[json]
        pub redexes: PaginationResponse<Redex>,
    }
}

/// Redex get
///
/// Get a redex by ID
#[endpoint(
    get,
    path = "/redex/{redex_id}",
    tags = ["redex", "badge.public"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Redex, description = "Get redex success"),
)]
pub mod redex_get {
    use crate::v1::types::{RedexId, redex::Redex};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,
    }

    pub struct Response {
        #[json]
        pub redex: Redex,
    }
}

/// Redex update
///
/// Update a redex
#[endpoint(
    patch,
    path = "/redex/{redex_id}",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    response(OK, body = Redex, description = "Update redex success"),
)]
pub mod redex_update {
    use crate::v1::types::{
        RedexId,
        redex::{Redex, RedexUpdate},
    };

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[json]
        pub update: RedexUpdate,
    }

    pub struct Response {
        #[json]
        pub redex: Redex,
    }
}

/// Redex delete
///
/// Soft-delete a redex and unload it from the runtime
#[endpoint(
    delete,
    path = "/redex/{redex_id}",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    audit_log_events = ["RedexDelete"],
    response(NO_CONTENT, description = "Delete redex success"),
)]
pub mod redex_delete {
    use crate::v1::types::RedexId;

    pub struct Request {
        #[path]
        pub redex_id: RedexId,
    }

    pub struct Response {}
}

/// Redex deploy create
///
/// Flush a bookmark into a Change or pin an existing Change, extract metadata/handlers, and activate a Deploy
#[endpoint(
    post,
    path = "/redex/{redex_id}/deploy",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    audit_log_events = ["RedexDeployCreate"],
    response(CREATED, body = Deploy, description = "Create deploy success"),
)]
pub mod redex_deploy_create {
    use crate::v1::types::{
        RedexId,
        redex::{Deploy, DeployCreate},
    };

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[json]
        pub deploy: DeployCreate,
    }

    pub struct Response {
        #[json]
        pub deploy: Deploy,
    }
}

/// Redex deploy list
///
/// List deploys for a redex
#[endpoint(
    get,
    path = "/redex/{redex_id}/deploy",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = PaginationResponse<Deploy>, description = "List deploys success"),
)]
pub mod redex_deploy_list {
    use crate::v1::types::{DeployId, PaginationQuery, PaginationResponse, RedexId, redex::Deploy};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[query]
        pub pagination: PaginationQuery<DeployId>,
    }

    pub struct Response {
        #[json]
        pub deploys: PaginationResponse<Deploy>,
    }
}

/// Redex deploy get
///
/// Get a specific deploy
#[endpoint(
    get,
    path = "/redex/{redex_id}/deploy/{deploy_id}",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Deploy, description = "Get deploy success"),
)]
pub mod redex_deploy_get {
    use crate::v1::types::{DeployId, RedexId, redex::Deploy};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[path]
        pub deploy_id: DeployId,
    }

    pub struct Response {
        #[json]
        pub deploy: Deploy,
    }
}

/// Redex deploy delete
///
/// Soft-delete a specific deploy
#[endpoint(
    delete,
    path = "/redex/{redex_id}/deploy/{deploy_id}",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    audit_log_events = ["RedexDeployDelete"],
    response(NO_CONTENT, description = "Delete deploy success"),
)]
pub mod redex_deploy_delete {
    use crate::v1::types::{DeployId, RedexId, redex::DeployDeleteQuery};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[path]
        pub deploy_id: DeployId,

        #[query]
        pub query: DeployDeleteQuery,
    }

    pub struct Response {}
}

/// Redex trigger
///
/// Run a manual trigger against the active deploy of a redex
#[endpoint(
    post,
    path = "/redex/{redex_id}/trigger",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ChannelView],
    response(OK, body = Eval, description = "Redex eval finished"),
    response(ACCEPTED, body = Eval, description = "Redex eval started in background"),
)]
pub mod redex_trigger {
    use http::StatusCode;

    use crate::v1::types::{
        RedexId,
        redex::{Eval, EvalCreateManual},
    };

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[json]
        pub run: EvalCreateManual,
    }

    pub struct Response {
        #[status]
        pub status: StatusCode,

        #[json]
        pub run: Eval,
    }
}

/// Redex eval list
///
/// List evals for a redex
#[endpoint(
    get,
    path = "/redex/{redex_id}/eval",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptInspect],
    response(OK, body = PaginationResponse<Eval>, description = "List redex evals success"),
)]
pub mod redex_eval_list {
    use crate::v1::types::{EvalId, PaginationQuery, PaginationResponse, RedexId, redex::Eval};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[query]
        pub pagination: PaginationQuery<EvalId>,
    }

    pub struct Response {
        #[json]
        pub evals: PaginationResponse<Eval>,
    }
}

/// Redex eval get
///
/// Get a specific eval
#[endpoint(
    get,
    path = "/redex/{redex_id}/eval/{eval_id}",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptInspect],
    response(OK, body = Eval, description = "Get redex eval success"),
)]
pub mod redex_eval_get {
    use crate::v1::types::{EvalId, RedexId, redex::Eval};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[path]
        pub eval_id: EvalId,
    }

    pub struct Response {
        #[json]
        pub eval: Eval,
    }
}

/// Redex eval stop
///
/// Stop a running eval
#[endpoint(
    post,
    path = "/redex/{redex_id}/eval/{eval_id}/stop",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptManage],
    response(NO_CONTENT, description = "Stop redex eval success"),
)]
pub mod redex_eval_stop {
    use crate::v1::types::{EvalId, RedexId};

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[path]
        pub eval_id: EvalId,
    }

    pub struct Response {}
}

/// Redex eval log
///
/// Get paginated logs from a redex eval
#[endpoint(
    get,
    path = "/redex/{redex_id}/eval/{eval_id}/log",
    tags = ["redex"],
    scopes = [Full],
    permissions = [ScriptInspect],
    response(OK, body = PaginationResponse<EvalLogEntry>, description = "Get redex eval logs success"),
)]
pub mod redex_eval_log {
    use crate::v1::types::{
        EvalId, PaginationQuery, PaginationResponse, RedexId, redex::EvalLogEntry,
    };

    pub struct Request {
        #[path]
        pub redex_id: RedexId,

        #[path]
        pub eval_id: EvalId,

        #[query]
        pub pagination: PaginationQuery<u64>,
    }

    pub struct Response {
        #[json]
        pub logs: PaginationResponse<EvalLogEntry>,
    }
}
