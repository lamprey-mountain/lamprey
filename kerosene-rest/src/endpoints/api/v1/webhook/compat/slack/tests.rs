use serde_json::{Value, json};

use super::*;

fn convert(payload: Value) -> ApiResult<MessageCreate> {
    serde_json::from_value::<SlackPayload>(payload)
        .unwrap()
        .into_message()
}

#[test]
fn slack_text_ignores_native_options_and_suppresses_mentions() {
    let message = convert(json!({
        "text":"hello <@everyone>", "mentions":{"everyone":true},
        "ephemeral":true, "channel":"#elsewhere", "username":"someone",
        "blocks":[{"type":"actions", "elements":[]}]
    }))
    .unwrap();
    assert_eq!(message.content.as_deref(), Some("hello <@everyone>"));
    assert_eq!(message.mentions.users, Some(vec![]));
    assert_eq!(message.mentions.roles, Some(vec![]));
    assert!(!message.mentions.everyone);
    assert!(!message.ephemeral);
}

#[test]
fn slack_blocks_prefer_visible_text_to_the_notification_fallback() {
    let message = convert(json!({
        "text":"fallback", "blocks":[
            {"type":"header", "text":{"type":"plain_text", "text":"Results"}},
            {"type":"section", "text":{"type":"mrkdwn", "text":"Summary"},
                "fields":[{"type":"mrkdwn", "text":"Success"}]},
            {"type":"context", "elements":[{"type":"plain_text", "text":"Finished"}]}
        ]
    }))
    .unwrap();
    assert_eq!(
        message.content.as_deref(),
        Some("Results\nSummary\nSuccess\nFinished")
    );
}

#[test]
fn slack_attachment_only_message_uses_embeds_and_legacy_fallback() {
    let message = convert(json!({"attachments":[
        {"color":"good", "title":"Build", "title_link":"https://example.org/build",
            "text":"complete", "fields":[{"title":"Status", "value":"ok"}]},
        {"fallback":"Details unavailable"}
    ]}))
    .unwrap();
    assert_eq!(message.content, None);
    assert_eq!(
        message.embeds[0].description.as_deref(),
        Some("complete\n**Status**: ok")
    );
    assert_eq!(message.embeds[0].color, Some("#36a64f".parse().unwrap()));
    assert_eq!(
        message.embeds[1].description.as_deref(),
        Some("Details unavailable")
    );
}

#[test]
fn slack_rejects_empty_unsafe_and_oversize_payloads() {
    for payload in [
        json!({"text":" ", "attachments":[{}]}),
        json!({"blocks":[{"type":"divider"}]}),
        json!({"attachments":[{"title":"bad", "title_link":"javascript:bad"}]}),
        json!({"text":"a".repeat(8193)}),
        json!({"attachments":[{"text":"a".repeat(4097)}]}),
    ] {
        assert!(convert(payload).is_err());
    }
}
