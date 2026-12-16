//! dispatch events for redexes, deploys, and evals

use lamprey_macros::record;

use crate::v1::types::{
    ChannelId, DeployId, RedexId,
    redex::{Deploy, Eval, Redex},
};

/// something happened to a redex in a channel
#[record]
#[serde(tag = "type")]
pub enum DispatchRedex {
    RedexCreate(RedexCreate),
    RedexUpdate(RedexUpdate),
    RedexDelete(RedexDelete),
    DeployCreate(DeployCreate),
    DeployUpdate(DeployUpdate),
    DeployDelete(DeployDelete),
    EvalCreate(EvalCreate),
    EvalUpdate(EvalUpdate),
}

/// a redex was created
#[record]
pub struct RedexCreate {
    pub redex: Box<Redex>,
}

/// a redex was updated
#[record]
pub struct RedexUpdate {
    pub redex: Box<Redex>,
}

/// a redex was deleted
#[record]
pub struct RedexDelete {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
}

/// a deploy was created for a redex
#[record]
pub struct DeployCreate {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
    pub deploy: Box<Deploy>,
}

/// a deploy was updated (e.g. finished processing/extraction)
#[record]
pub struct DeployUpdate {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
    pub deploy: Box<Deploy>,
}

/// a deploy was deleted
#[record]
pub struct DeployDelete {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
    pub deploy_id: DeployId,
}

/// an eval was created for a redex
#[record]
pub struct EvalCreate {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
    pub eval: Box<Eval>,
}

/// an eval was updated
#[record]
pub struct EvalUpdate {
    pub channel_id: ChannelId,
    pub redex_id: RedexId,
    pub eval: Box<Eval>,
}

impl DispatchRedex {
    /// id of the channel this event happened in
    pub fn channel_id(&self) -> ChannelId {
        match self {
            DispatchRedex::RedexCreate(a) => a.redex.channel_id,
            DispatchRedex::RedexUpdate(a) => a.redex.channel_id,
            DispatchRedex::RedexDelete(a) => a.channel_id,
            DispatchRedex::DeployCreate(a) => a.channel_id,
            DispatchRedex::DeployUpdate(a) => a.channel_id,
            DispatchRedex::DeployDelete(a) => a.channel_id,
            DispatchRedex::EvalCreate(a) => a.channel_id,
            DispatchRedex::EvalUpdate(a) => a.channel_id,
        }
    }

    /// id of the redex this event happened for
    pub fn redex_id(&self) -> RedexId {
        match self {
            DispatchRedex::RedexCreate(a) => a.redex.id,
            DispatchRedex::RedexUpdate(a) => a.redex.id,
            DispatchRedex::RedexDelete(a) => a.redex_id,
            DispatchRedex::DeployCreate(a) => a.redex_id,
            DispatchRedex::DeployUpdate(a) => a.redex_id,
            DispatchRedex::DeployDelete(a) => a.redex_id,
            DispatchRedex::EvalCreate(a) => a.redex_id,
            DispatchRedex::EvalUpdate(a) => a.redex_id,
        }
    }
}
