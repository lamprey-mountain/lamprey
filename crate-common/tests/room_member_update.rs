#![cfg(feature = "serde")]

use lamprey_common::v1::types::RoomMemberUpdate;

#[test]
fn member_update_distinguishes_omitted_and_empty_roles() {
    let mute: RoomMemberUpdate = serde_json::from_str(r#"{"mute":true}"#).unwrap();
    assert_eq!(mute.mute, Some(true));
    assert_eq!(mute.roles, None);

    let clear: RoomMemberUpdate = serde_json::from_str(r#"{"roles":[]}"#).unwrap();
    assert_eq!(clear.roles, Some(vec![]));
}
