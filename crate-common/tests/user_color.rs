#![cfg(feature = "serde")]

use lamprey_common::v1::types::UserPatch;

#[test]
fn name_color_patch_distinguishes_omit_set_and_clear() {
    let patch = serde_json::from_str::<UserPatch>;
    assert_eq!(patch("{}").unwrap().color, None);
    assert!(
        serde_json::to_value(UserPatch::default())
            .unwrap()
            .get("color")
            .is_none()
    );
    let set = patch(r#"{"color":"accent"}"#).unwrap();
    assert_eq!(set.color, Some(Some("accent".parse().unwrap())));
    let clear = patch(r#"{"color":null}"#).unwrap();
    assert_eq!(clear.color, Some(None));
    assert!(patch(r#"{"color":"not-a-color"}"#).is_err());
}
