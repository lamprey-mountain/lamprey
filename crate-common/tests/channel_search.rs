#![cfg(feature = "serde")]

use lamprey_common::v1::types::search::{ChannelSearchOrderField, ChannelSearchRequest};

#[test]
fn thread_search_without_sort_defaults_to_created() {
    let body = r#"{"query":"+(zxcv) +channel_id:01a0eae6-6b56-7b72-b891-188e13ac597d +subtype: IN [ThreadPublic ThreadPrivate ThreadForum2]","limit":50,"offset":0}"#;
    let req: ChannelSearchRequest = serde_json::from_str(body).unwrap();
    assert_eq!(req.sort_field, ChannelSearchOrderField::Created);
    assert_eq!(req.inner.limit, 50);
    assert_eq!(req.inner.offset, 0);
    assert_eq!(
        req.inner.query.unwrap(),
        serde_json::from_str::<serde_json::Value>(body).unwrap()["query"]
    );
}

#[test]
fn explicit_sort_still_requires_a_valid_tag_and_payload() {
    let req: ChannelSearchRequest = serde_json::from_str(r#"{"field":"Relevancy"}"#).unwrap();
    assert_eq!(req.sort_field, ChannelSearchOrderField::Relevancy);
    for invalid in [
        r#"{"field":"bogus"}"#,
        r#"{"field":"Reactions"}"#,
        r#"{"field":null}"#,
    ] {
        assert!(serde_json::from_str::<ChannelSearchRequest>(invalid).is_err());
    }
}
