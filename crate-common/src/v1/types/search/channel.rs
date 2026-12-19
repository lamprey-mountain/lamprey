use lamprey_macros::record;

use crate::v1::types::thread::ThreadEnrichment;

use crate::{
    util::registry::export_models,
    v1::types::{Channel, ChannelId, reaction::ReactionKeyField, search::common::SearchRequest},
};

#[record]
pub struct ChannelSearchRequest {
    #[serde(flatten)]
    pub inner: SearchRequest,

    /// field to sort by
    #[serde(flatten, deserialize_with = "deserialize_sort_field")]
    pub sort_field: ChannelSearchOrderField,

    /// whether to include nsfw channels
    pub include_nsfw: Option<bool>,
}

/// which field to order channel search results by
#[record]
#[derive(Default, PartialEq, Eq)]
#[serde(tag = "field")]
pub enum ChannelSearchOrderField {
    /// sort by creation time
    #[default]
    Created,

    /// sort by relevancy
    Relevancy,

    /// sort by last activity time
    Activity,

    /// sort by archival time
    Archived,

    /// sort by channel name
    Name,

    /// sort by channel id
    Id,

    /// sort by score
    Score,

    /// sort by number of reactions
    Reactions { reaction: ReactionKeyField },
}

#[record]
pub struct ChannelSearch {
    /// the ids of the matched channels
    pub results: Vec<ChannelId>,

    /// the channels
    pub channels: Vec<Channel>,

    #[serde(flatten)]
    pub enrichment: ThreadEnrichment,

    /// whether there are more threads
    pub has_more: bool,

    /// approximate count of total results that match this query
    pub total: u64,

    /// current page cursor
    pub cursor: Option<String>,
}

export_models!(ChannelSearchRequest, ChannelSearchOrderField, ChannelSearch);

// Serde always supplies a map for a flattened field, so `default` on the
// enum never runs. Only default an absent tag, not a malformed sort.
#[cfg(feature = "serde")]
fn deserialize_sort_field<'de, D>(deserializer: D) -> Result<ChannelSearchOrderField, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;

    let value = serde_json::Value::deserialize(deserializer)?;
    if value.get("field").is_none() {
        return Ok(ChannelSearchOrderField::default());
    }
    ChannelSearchOrderField::deserialize(value).map_err(serde::de::Error::custom)
}
