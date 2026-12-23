use super::*;

#[tokio::test]
async fn discord_json_embeds_are_native_and_do_not_grant_mentions() {
    let body = Body::from(
        r##"{
        "content": "<@everyone>", "allowed_mentions": {"parse": ["everyone"]},
        "embeds": [{"title":"build", "color":255, "author":{"name":"CI"},
                    "thumbnail":{"url":"https://example.org/thumb.png"},
                    "fields":[{"name":"result", "value":"passed"}], "footer":{"text":"done"}}]
    }"##,
    );
    let (payload, files) = parse_body("application/json; charset=utf-8", body, 1024)
        .await
        .unwrap();
    let (message, uploads) = payload.into_message(files).unwrap();
    assert!(uploads.is_empty());
    assert!(!message.mentions.everyone);
    assert_eq!(message.mentions.users, Some(vec![]));
    let embed = &message.embeds[0];
    assert_eq!(embed.author_name.as_deref(), Some("CI"));
    assert_eq!(embed.color, Some("#0000ff".parse().unwrap()));
    assert_eq!(
        embed.description.as_deref(),
        Some("**result**: passed\ndone")
    );
    assert!(embed.thumbnail.is_none());
}

#[tokio::test]
async fn discord_multipart_matches_metadata_by_index_and_enforces_limits() {
    let multipart = concat!(
        "--b\r\nContent-Disposition: form-data; name=\"files[1]\"; filename=\"one.txt\"\r\n\r\none\r\n",
        "--b\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"zero.txt\"\r\n\r\nzero\r\n",
        "--b\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n",
        r#"{"attachments":[{"id":0,"description":"first"},{"id":"1","filename":"second.txt"}]}"#,
        "\r\n--b--\r\n"
    );
    let ct = "multipart/form-data; boundary=b";
    let (payload, files) = parse_body(ct, Body::from(multipart), 4).await.unwrap();
    let (_, uploads) = payload.into_message(files).unwrap();
    assert_eq!(uploads[0].0.alt.as_deref(), Some("first"));
    assert_eq!(uploads[0].0.source.filename(), Some("zero.txt"));
    assert_eq!(uploads[1].0.source.filename(), Some("second.txt"));
    assert_eq!(uploads[1].1.as_ref(), b"one");
    assert!(parse_body(ct, Body::from(multipart), 3).await.is_err());
}

#[test]
fn discord_limits_embed_and_author_urls_independently() {
    let prefix = "https://example.org/";
    for len in [4096, 4097] {
        let url = format!("{prefix}{}", "a".repeat(len - prefix.len()));
        for value in [
            serde_json::json!({"title": "build", "url": url}),
            serde_json::json!({"author": {"name": "CI", "url": url}}),
        ] {
            let embed: DiscordEmbed = serde_json::from_value(value).unwrap();
            assert_eq!(embed.into_embed().is_ok(), len == 4096);
        }
    }
}

#[test]
fn discord_rejects_empty_unsafe_and_unmatched_payloads() {
    for value in [
        serde_json::json!({"content":" "}),
        serde_json::json!({"content":"x".repeat(2001)}),
        serde_json::json!({"embeds":[{}]}),
        serde_json::json!({"embeds":[{"title":"bad", "url":"javascript:bad"}]}),
        serde_json::json!({"content":"hi", "attachments":[{"id":1}]}),
    ] {
        let payload: DiscordPayload = serde_json::from_value(value).unwrap();
        assert!(payload.into_message(BTreeMap::new()).is_err());
    }
}
