use super::*;

#[tokio::test]
async fn discord_json_embeds_are_native_and_do_not_grant_mentions() {
    let body = Body::from(
        r##"{
        "content": "<@everyone>", "allowed_mentions": {"parse": ["everyone"]},
        "embeds": [{"title":"build", "color":255, "author":{"name":"CI", "icon_url":"https://example.org/ci.png"},
                    "image":{"url":"https://example.org/build.png"},
                    "thumbnail":{"url":"https://example.org/thumb.png"},
                    "fields":[{"name":"result", "value":"passed"}], "footer":{"text":"done"}}]
    }"##,
    );
    let (payload, files) = parse_body("application/json; charset=utf-8", body, 1024)
        .await
        .unwrap();
    let (message, uploads) = payload.into_message(files, UserId::new()).unwrap();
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
    for (actual, name) in [
        (&embed.media, "build"),
        (&embed.thumbnail, "thumb"),
        (&embed.author_avatar, "ci"),
    ] {
        let expected = Url::parse(&format!("https://example.org/{name}.png")).unwrap();
        assert_eq!(
            actual.as_ref(),
            Some(&MediaReference::new_download(expected))
        );
    }
}

#[tokio::test]
async fn discord_multipart_matches_metadata_by_index_and_enforces_limits() {
    let multipart = concat!(
        "--b\r\nContent-Disposition: form-data; name=\"files[1]\"; filename=\"one.txt\"\r\n\r\none\r\n",
        "--b\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"zero.txt\"\r\n\r\nzero\r\n",
        "--b\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n",
        r#"{"embeds":[{"image":{"url":"attachment://second%20file.png"}}],"attachments":[{"id":0,"description":"first"},{"id":"1","filename":"second file.png"}]}"#,
        "\r\n--b--\r\n"
    );
    let ct = "multipart/form-data; boundary=b";
    let (payload, files) = parse_body(ct, Body::from(multipart), 4).await.unwrap();
    let author = UserId::new();
    let (message, uploads) = payload.into_message(files, author).unwrap();
    assert!(!uploads[0].embedded);
    assert!(uploads[1].embedded);
    assert_eq!(uploads[1].import.user_id, author);
    assert_eq!(
        message.embeds[0].media,
        Some(MediaReference::new(uploads[1].import.media_id))
    );
    assert_eq!(uploads[0].import.alt.as_deref(), Some("first"));
    assert_eq!(uploads[0].import.filename.as_deref(), Some("zero.txt"));
    assert_eq!(
        uploads[1].import.filename.as_deref(),
        Some("second file.png")
    );
    assert_eq!(uploads[1].bytes.as_ref(), b"one");
    assert!(parse_body(ct, Body::from(multipart), 3).await.is_err());
}

#[test]
fn discord_limits_embed_urls_independently() {
    let prefix = "https://example.org/";
    for len in [4096, 4097] {
        let url = format!("{prefix}{}", "a".repeat(len - prefix.len()));
        for value in [
            serde_json::json!({"title": "build", "url": url}),
            serde_json::json!({"image": {"url": url}}),
            serde_json::json!({"thumbnail": {"url": url}}),
            serde_json::json!({"author": {"name": "CI", "icon_url": url}}),
            serde_json::json!({"author": {"name": "CI", "url": url}}),
        ] {
            let embed: DiscordEmbed = serde_json::from_value(value).unwrap();
            assert_eq!(embed.into_embed(&mut []).is_ok(), len == 4096);
        }
    }
}

#[test]
fn discord_rejects_empty_unsafe_and_unmatched_payloads() {
    for value in [
        serde_json::json!({"content":" "}),
        serde_json::json!({"content":"x".repeat(2001)}),
        serde_json::json!({"embeds":[{}]}),
        serde_json::json!({"embeds":[{"title":"bad", "image":{"url":"file:///x"}}]}),
        serde_json::json!({"embeds":[{"title":"bad", "thumbnail":{"url":"https://user@example.org/"}}]}),
        serde_json::json!({"embeds":[{"author":{"name":"CI", "icon_url":"attachment://missing"}}]}),
        serde_json::json!({"embeds":[{"title":"bad", "url":"javascript:bad"}]}),
        serde_json::json!({"content":"hi", "attachments":[{"id":1}]}),
    ] {
        let payload: DiscordPayload = serde_json::from_value(value).unwrap();
        assert!(
            payload
                .into_message(BTreeMap::new(), UserId::new())
                .is_err()
        );
    }
}

#[test]
fn discord_rejects_repeated_or_ambiguous_embedded_files() {
    let embed = serde_json::json!({"thumbnail":{"url":"attachment://icon.png"}});
    for (count, embeds) in [(1, vec![&embed, &embed]), (2, vec![&embed])] {
        let files = (0..count)
            .map(|id| {
                (
                    id,
                    Upload {
                        filename: "icon.png".into(),
                        bytes: Bytes::from_static(b"png"),
                    },
                )
            })
            .collect();
        let payload: DiscordPayload =
            serde_json::from_value(serde_json::json!({"embeds":embeds})).unwrap();
        assert!(payload.into_message(files, UserId::new()).is_err());
    }
}
