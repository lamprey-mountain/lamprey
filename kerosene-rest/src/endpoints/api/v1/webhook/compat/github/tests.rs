use serde_json::json;

use super::*;

#[test]
fn github_push_uses_git_names_and_handles_short_ids_and_empty_pushes() {
    let mut push = json!({
        "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
        "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
        "commits":[
            {"id":"ab", "message":"first\nbody", "author":{"name":"Bob"}},
            {"id":"12345678", "message":"second", "author":{"name":"Alice"}}
        ]
    });
    let message = notification("push", push.to_string().as_bytes())
        .unwrap()
        .unwrap();
    let embed = &message.embeds[0];
    assert_eq!(
        embed.title.as_deref(),
        Some("[org/repo:main] 2 new commits")
    );
    assert_eq!(
        embed.description.as_deref(),
        Some("`ab` first — Bob\n`1234567` second — Alice")
    );
    assert!(!message.mentions.everyone);
    push["commits"][0]["id"] = json!("abc😀def");
    assert!(notification("push", push.to_string().as_bytes()).is_err());
    push["commits"] = json!([]);
    for (flag, expected) in [
        ("created", "created"),
        ("forced", "force-pushed"),
        ("deleted", "deleted"),
        ("", "updated"),
    ] {
        if !flag.is_empty() {
            push[flag] = json!(true);
        }
        let message = notification("push", push.to_string().as_bytes())
            .unwrap()
            .unwrap();
        let embed = &message.embeds[0];
        assert_eq!(
            embed.title.as_ref().unwrap(),
            &format!("[org/repo:main] {expected}")
        );
        assert!(embed.description.is_none());
        push.as_object_mut().unwrap().remove(flag);
    }
}

#[test]
fn github_push_shows_only_the_first_ten_commits() {
    let commits: Vec<_> = (1..=11)
        .map(|i| {
            json!({
                "id": i.to_string(), "message": format!("commit {i}"), "author": {"name":"Bob"}
            })
        })
        .collect();
    let push = json!({
        "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
        "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
        "commits": commits
    });
    let message = notification("push", &serde_json::to_vec(&push).unwrap())
        .unwrap()
        .unwrap();
    let embed = &message.embeds[0];
    assert_eq!(
        embed.title.as_deref(),
        Some("[org/repo:main] 11 new commits")
    );
    let lines: Vec<_> = embed.description.as_deref().unwrap().lines().collect();
    assert_eq!(lines.len(), 11);
    assert_eq!(lines[0], "`1` commit 1 — Bob");
    assert_eq!(lines[9], "`10` commit 10 — Bob");
    assert_eq!(lines[10], "… and 1 more");
}

#[test]
fn github_issues_and_merged_pull_requests_use_sender_login_and_bound_titles() {
    let mut change = json!({
        "repository":{"full_name":"org/repo"}, "action":"closed", "sender":{"login":"alice"},
        "issue":{"number":1,"title":"📌".repeat(300),"html_url":"https://github.com/org/repo/issues/1"}
    });
    let bytes = serde_json::to_vec(&change).unwrap();
    let message = notification("issues", &bytes).unwrap().unwrap();
    let embed = &message.embeds[0];
    assert_eq!(embed.author_name.as_deref(), Some("alice"));
    assert!(embed.title.as_ref().unwrap().chars().count() <= 256);
    assert!(notification("pull_request", &bytes).is_err());
    change["pull_request"] = json!({"number":2,"title":"fix", "html_url":"https://github.com/org/repo/pull/2", "merged":true});
    let message = notification("pull_request", change.to_string().as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(
        message.embeds[0].description.as_deref(),
        Some("Pull request merged")
    );
    change["pull_request"]["html_url"] = json!("javascript:bad");
    assert!(notification("pull_request", change.to_string().as_bytes()).is_err());
}

#[test]
fn github_ignores_ping_and_unsupported_events_but_rejects_bad_payloads() {
    assert!(notification("ping", b"{}").unwrap().is_none());
    assert!(notification("watch", b"{}").unwrap().is_none());
    assert!(notification("push", b"{}").is_err());
    assert!(notification("ping", b"{").is_err());
}

#[test]
fn github_push_links_valid_commit_urls_and_keeps_plain_shas_otherwise() {
    let push = json!({
        "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
        "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
        "commits": [
            {
                "id":"abcdef0123", "message":"linked\nbody", "author":{"name":"Bob"},
                "url":"https://api.github.com/repos/org/repo/commits/abcdef0123",
                "html_url":"https://github.com/org/repo/commit/abcdef0123"
            },
            {
                "id":"abc1234", "message":"fallback link", "author":{"name":"Alice"},
                "url":"javascript:alert(1)",
                "html_url":"https://github.com/org/repo/commit/abc1234"
            },
            {
                "id":"deadbeef", "message":"unsafe links", "author":{"name":"Eve"},
                "url":"ftp://example.com/commit", "html_url":"javascript:bad"
            },
            {
                "id":"1234", "message":"missing link", "author":{"name":"Bob"},
                "url":{"not":"a string"}
            },
            {
                "id":"9abc", "message":"parens", "author":{"name":"Bob"},
                "html_url":"https://github.com/org/repo/commit/9abc(test)"
            }
        ]
    });
    let message = notification("push", push.to_string().as_bytes())
        .unwrap()
        .unwrap();
    let lines: Vec<_> = message.embeds[0]
        .description
        .as_deref()
        .unwrap()
        .lines()
        .collect();
    assert_eq!(
        lines[0],
        "[`abcdef0`](https://api.github.com/repos/org/repo/commits/abcdef0123) linked — Bob"
    );
    assert_eq!(
        lines[1],
        "[`abc1234`](https://github.com/org/repo/commit/abc1234) fallback link — Alice"
    );
    assert_eq!(lines[2], "`deadbee` unsafe links — Eve");
    assert_eq!(lines[3], "`1234` missing link — Bob");
    assert_eq!(
        lines[4],
        "[`9abc`](https://github.com/org/repo/commit/9abc%28test%29) parens — Bob"
    );
}

#[test]
fn github_markdown_url_caps_length_and_scheme() {
    let prefix = "https://github.com/";
    let max_url = format!("{prefix}{}", "a".repeat(MAX_URL_LEN - prefix.len()));
    let too_long = format!("{prefix}{}", "a".repeat(MAX_URL_LEN + 1 - prefix.len()));
    assert_eq!(markdown_url(&max_url), Some(max_url.clone()));
    assert_eq!(markdown_url(&too_long), None);
    assert_eq!(markdown_url("javascript:alert(1)"), None);
    assert_eq!(markdown_url("ftp://example.com/commit"), None);
    assert_eq!(
        markdown_url("https://github.com/org/repo/commit/9abc(test)"),
        Some("https://github.com/org/repo/commit/9abc%28test%29".to_string())
    );
}

#[test]
fn github_push_links_only_within_description_budget() {
    let prefix = "https://github.com/";
    let plain = "`1234567` subject — Bob";
    let exact_url_len = MAX_DESCRIPTION_CHARS - plain.chars().count() - 4;
    let make_url = |len: usize| format!("{prefix}{}", "a".repeat(len - prefix.len()));
    for (len, linked) in [(exact_url_len, true), (exact_url_len + 1, false)] {
        let url = make_url(len);
        let push = json!({
            "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
            "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
            "commits": [{"id":"1234567", "message":"subject", "author":{"name":"Bob"}, "html_url": url}]
        });
        let message = notification("push", push.to_string().as_bytes())
            .unwrap()
            .unwrap();
        let line = message.embeds[0].description.as_deref().unwrap();
        assert!(line.chars().count() <= MAX_DESCRIPTION_CHARS);
        if linked {
            assert_eq!(
                line,
                format!("[`1234567`]({url}) subject — Bob")
            );
            assert_eq!(line.chars().count(), MAX_DESCRIPTION_CHARS);
        } else {
            assert_eq!(line, plain);
        }
    }
}

#[test]
fn github_push_budgets_cumulative_links_and_keeps_omitted_count() {
    let prefix = "https://github.com/";
    let plain_lines: Vec<_> = (0..10)
        .map(|i| format!("`000000{i}` subject — Bob"))
        .collect();
    let omitted = "… and 1 more";
    let plain_chars = plain_lines
        .iter()
        .map(|line| line.chars().count())
        .sum::<usize>()
        + omitted.chars().count()
        + plain_lines.len();
    let remaining = MAX_DESCRIPTION_CHARS - plain_chars;
    let third_cost = 844;
    let first_cost = remaining - third_cost;
    let blocked_cost = third_cost + 1;
    let make_url = |cost: usize| {
        let len = cost - 4;
        format!("{prefix}{}", "a".repeat(len - prefix.len()))
    };
    let mut commits = Vec::new();
    for i in 0..10 {
        let mut commit = json!({
            "id": format!("000000{i}"), "message": "subject", "author": {"name": "Bob"}
        });
        match i {
            0 => commit["html_url"] = json!(make_url(first_cost)),
            1 => commit["html_url"] = json!(make_url(blocked_cost)),
            2 => commit["html_url"] = json!(make_url(third_cost)),
            3 => commit["html_url"] = json!("https://x"),
            _ => {}
        }
        commits.push(commit);
    }
    let push = json!({
        "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
        "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
        "commits": commits
    });
    let message = notification("push", push.to_string().as_bytes())
        .unwrap()
        .unwrap();
    let description = message.embeds[0].description.as_deref().unwrap();
    assert_eq!(description.chars().count(), MAX_DESCRIPTION_CHARS);
    let lines: Vec<_> = description.lines().collect();
    assert_eq!(lines.len(), 11);
    assert!(lines[0].starts_with("[`0000000`](https://github.com/"));
    assert!(lines[0].ends_with(") subject — Bob"));
    assert_eq!(lines[1], plain_lines[1]);
    assert!(lines[2].starts_with("[`0000002`](https://github.com/"));
    assert!(lines[2].ends_with(") subject — Bob"));
    assert_eq!(lines[3], plain_lines[3]);
    assert_eq!(lines[10], omitted);
}

#[test]
fn github_embeds_use_event_colors() {
    let push = json!({
        "ref": "refs/heads/main", "repository": {"full_name":"org/repo"},
        "pusher": {"name":"alice"}, "compare":"https://github.com/org/repo/compare/a...b",
        "commits": []
    });
    let message = notification("push", push.to_string().as_bytes())
        .unwrap()
        .unwrap();
    assert_eq!(
        message.embeds[0].color.as_ref().unwrap().to_string(),
        COLOR_GREEN
    );

    for (event, action, merged, expected) in [
        ("issues", "opened", false, COLOR_GREEN),
        ("issues", "closed", false, COLOR_RED),
        ("issues", "edited", false, COLOR_BLUE),
        ("pull_request", "opened", false, COLOR_GREEN),
        ("pull_request", "closed", true, COLOR_PURPLE),
        ("pull_request", "closed", false, COLOR_RED),
    ] {
        let payload = json!({
            "repository":{"full_name":"org/repo"}, "action":action, "sender":{"login":"alice"},
            "issue":{"number":1,"title":"Issue","html_url":"https://github.com/org/repo/issues/1"},
            "pull_request":{"number":2,"title":"PR","html_url":"https://github.com/org/repo/pull/2","merged":merged}
        });
        let message = notification(event, payload.to_string().as_bytes())
            .unwrap()
            .unwrap();
        assert_eq!(
            message.embeds[0].color.as_ref().unwrap().to_string(),
            expected,
            "{event} {action} merged={merged}"
        );
    }
}
