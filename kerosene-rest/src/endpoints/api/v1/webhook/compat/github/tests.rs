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
