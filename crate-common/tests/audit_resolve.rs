use std::collections::HashSet;

use lamprey_common::v1::types::{
    AuditLogChange, AuditLogEntry, AuditLogEntryId, AuditLogEntryStatus, AuditLogEntryType,
    ChannelId, ChannelType, RoomId, TagId, UserId, audit_logs::resolve::AuditLogResolve,
    util::Time,
};
use serde_json::json;

#[test]
fn channel_changes_resolve_ids_from_both_sides_in_the_right_namespace() {
    let (a, b) = (TagId::new(), TagId::new());
    let thread = ChannelId::new();
    let channel_id = ChannelId::new();
    let changes = [
        ("tags", json!([a, null, "invalid"]), json!([a, b])),
        ("pinned_thread_ids", json!([thread]), json!(null)),
        ("roles", json!(null), json!([UserId::new()])),
    ]
    .into_iter()
    .map(|(key, old, new)| AuditLogChange {
        key: key.into(),
        old,
        new,
    })
    .collect();
    let mut resolved = AuditLogResolve::default();
    resolved.add(&AuditLogEntry {
        id: AuditLogEntryId::new(),
        room_id: RoomId::new(),
        user_id: UserId::new(),
        session_id: None,
        reason: None,
        status: AuditLogEntryStatus::Success,
        started_at: Time::now_utc(),
        ended_at: Time::now_utc(),
        ip_addr: None,
        user_agent: None,
        application_id: None,
        ty: AuditLogEntryType::ChannelUpdate {
            channel_id,
            channel_type: ChannelType::ThreadForum2,
            changes,
        },
    });
    assert_eq!(resolved.tags, HashSet::from([a, b]));
    assert_eq!(resolved.threads, HashSet::from([thread, channel_id]));
}
