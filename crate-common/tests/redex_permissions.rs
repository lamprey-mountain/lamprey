use std::collections::HashSet;

use lamprey_common::util::routes::Endpoint;
use lamprey_common::v1::routes::document as doc_routes;
use lamprey_common::v1::routes::redex as redex_routes;
use lamprey_common::v1::routes::repo as repo_routes;
use lamprey_common::v1::types::permission::defaults::{
    ADMIN_ROOM, EVERYONE_TRUSTED, EVERYONE_UNTRUSTED, MODERATOR, SERVER_EVERYONE, SERVER_REGISTERED,
};
use lamprey_common::v1::types::permission::{Permission, PermissionBits};
use lamprey_common::v2::routes::redex as v2_redex_routes;
use strum::IntoEnumIterator;

const REDEX_PERMS: &[Permission] = &[
    Permission::RedexManage,
    Permission::RedexInspect,
    Permission::RedexEdit,
    Permission::RedexDeploy,
];

#[test]
fn redex_permissions_roundtrip_serde_and_bits() {
    let mut seen_bits = HashSet::new();

    for perm in [
        Permission::ChannelView,
        Permission::DocumentEdit,
        Permission::RedexInspect,
        Permission::RedexEdit,
        Permission::RedexDeploy,
        Permission::RedexManage,
    ] {
        let raw = perm as u32;
        assert_eq!(Permission::try_from(raw), Ok(perm));

        let bits = PermissionBits::from(perm);
        assert!(bits.has(perm));
        assert!(seen_bits.insert(bits.bits()));
        assert_eq!(bits.to_vec(), vec![perm]);

        let json = serde_json::to_string(&perm).expect("serialize permission");
        let back: Permission = serde_json::from_str(&json).expect("deserialize permission");
        assert_eq!(back, perm);
    }

    assert_eq!(
        serde_json::to_string(&Permission::RedexEdit).unwrap(),
        r#""RedexEdit""#
    );
    assert_eq!(
        serde_json::to_string(&Permission::RedexDeploy).unwrap(),
        r#""RedexDeploy""#
    );

    for perm in REDEX_PERMS {
        assert!(!perm.is_server());
        assert!(!perm.is_pack());
        assert!(!perm.is_webhook_usable());
    }

    assert!(Permission::iter().count() <= 128);
}

#[test]
fn redex_edit_and_deploy_are_disabled_by_default_and_independent_of_document_edit() {
    for list in [
        EVERYONE_TRUSTED,
        EVERYONE_UNTRUSTED,
        MODERATOR,
        SERVER_EVERYONE,
        SERVER_REGISTERED,
    ] {
        for perm in REDEX_PERMS {
            assert!(
                !list.contains(perm),
                "{perm:?} must not be granted in default permission sets"
            );
        }
    }

    assert!(EVERYONE_TRUSTED.contains(&Permission::DocumentEdit));
    assert!(!EVERYONE_TRUSTED.contains(&Permission::RedexEdit));

    for perm in REDEX_PERMS {
        assert!(
            ADMIN_ROOM.contains(perm),
            "{perm:?} should be listed in ADMIN_ROOM"
        );
    }
}

#[test]
fn redex_route_metadata_matches_five_tier_spec() {
    assert_eq!(
        redex_routes::redex_list::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );
    assert_eq!(
        redex_routes::redex_get::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );
    assert_eq!(
        redex_routes::redex_deploy_list::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );
    assert_eq!(
        redex_routes::redex_deploy_get::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );
    assert_eq!(
        redex_routes::redex_trigger::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );

    assert_eq!(
        redex_routes::redex_eval_list::Endpoint::metadata().permissions,
        &[Permission::RedexInspect]
    );
    assert_eq!(
        redex_routes::redex_eval_get::Endpoint::metadata().permissions,
        &[Permission::RedexInspect]
    );
    assert_eq!(
        redex_routes::redex_eval_log::Endpoint::metadata().permissions,
        &[Permission::RedexInspect]
    );

    assert_eq!(
        redex_routes::redex_deploy_create::Endpoint::metadata().permissions,
        &[Permission::RedexDeploy]
    );

    assert_eq!(
        redex_routes::redex_create::Endpoint::metadata().permissions,
        &[Permission::RedexManage]
    );
    assert_eq!(
        redex_routes::redex_update::Endpoint::metadata().permissions,
        &[Permission::RedexManage]
    );
    assert_eq!(
        redex_routes::redex_delete::Endpoint::metadata().permissions,
        &[Permission::RedexManage]
    );
    assert_eq!(
        redex_routes::redex_deploy_delete::Endpoint::metadata().permissions,
        &[Permission::RedexManage]
    );
    assert_eq!(
        redex_routes::redex_eval_stop::Endpoint::metadata().permissions,
        &[Permission::RedexManage]
    );

    assert_eq!(
        v2_redex_routes::redex_deploy::Endpoint::metadata().permissions,
        &[Permission::RedexDeploy]
    );
    assert_eq!(
        v2_redex_routes::redex_trigger::Endpoint::metadata().permissions,
        &[Permission::ChannelView]
    );
    assert_eq!(
        v2_redex_routes::redex_eval_list::Endpoint::metadata().permissions,
        &[Permission::RedexInspect]
    );

    assert_eq!(
        repo_routes::repo_bookmark_create::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        repo_routes::repo_file_create::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        repo_routes::repo_file_update::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        repo_routes::repo_file_delete::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        repo_routes::repo_bookmark_flush::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        repo_routes::repo_bookmark_merge::Endpoint::metadata().permissions_optional,
        &[
            Permission::DocumentEdit,
            Permission::RedexEdit,
            Permission::ThreadManage,
            Permission::RedexManage,
        ]
    );
    assert_eq!(
        doc_routes::document_content_put::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        doc_routes::document_crdt_apply::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
    assert_eq!(
        doc_routes::document_media_attach::Endpoint::metadata().permissions_optional,
        &[Permission::DocumentEdit, Permission::RedexEdit]
    );
}
