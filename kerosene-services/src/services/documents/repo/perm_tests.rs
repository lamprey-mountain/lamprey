use common::v1::types::defaults::{ADMIN_ROOM, EVERYONE_TRUSTED, EVERYONE_UNTRUSTED, MODERATOR};
use common::v1::types::repo::RepoOwner;
use common::v1::types::{ChannelId, Permission, PermissionBits, RedexId, RoomId};
use lamprey_backend_core::types::permission::{
    CheckPermissions, CheckVisibility, Permissions2, Permissions2Metadata, ResourceContext,
};

use super::{ensure_repo_edit_perm, ensure_repo_manage_perm};

fn channel_perms(perms: &[Permission]) -> Permissions2<CheckPermissions> {
    let bits = PermissionBits::from_slice(perms);
    let visible = bits.has(Permission::Admin) || bits.has(Permission::ChannelView);
    Permissions2 {
        visible,
        context: ResourceContext::Channel(Some(RoomId::new()), ChannelId::new()),
        bits,
        metadata: Permissions2Metadata::default(),
        state: CheckVisibility,
    }
    .ensure_view()
    .expect("test fixture expects visible channel")
}

#[test]
fn redex_repo_edit_requires_redex_edit_without_inheritance() {
    let owner = RepoOwner::Redex {
        channel_id: ChannelId::new(),
        redex_id: RedexId::new(),
    };

    for denied in [
        &[Permission::ChannelView][..],
        &[Permission::ChannelView, Permission::DocumentEdit],
        &[Permission::ChannelView, Permission::RedexInspect],
        &[Permission::ChannelView, Permission::RedexDeploy],
        &[Permission::ChannelView, Permission::RedexManage],
        &[Permission::ChannelView, Permission::ThreadManage],
        &[
            Permission::ChannelView,
            Permission::DocumentEdit,
            Permission::RedexInspect,
            Permission::RedexDeploy,
            Permission::RedexManage,
        ],
    ] {
        let mut perms = channel_perms(denied);
        assert!(
            ensure_repo_edit_perm(&owner, &mut perms).is_err(),
            "redex edit must fail with only {denied:?}"
        );
    }

    let mut edit_only = channel_perms(&[Permission::ChannelView, Permission::RedexEdit]);
    assert!(ensure_repo_edit_perm(&owner, &mut edit_only).is_ok());

    let mut admin = channel_perms(&[Permission::Admin]);
    assert!(ensure_repo_edit_perm(&owner, &mut admin).is_ok());
}

#[test]
fn channel_repo_edit_remains_independent_of_redex_edit() {
    let owner = RepoOwner::Channel {
        channel_id: ChannelId::new(),
    };

    for denied in [
        &[Permission::ChannelView][..],
        &[Permission::ChannelView, Permission::RedexEdit],
        &[Permission::ChannelView, Permission::RedexDeploy],
        &[Permission::ChannelView, Permission::RedexInspect],
        &[Permission::ChannelView, Permission::RedexManage],
        &[Permission::ChannelView, Permission::ThreadManage],
    ] {
        let mut perms = channel_perms(denied);
        assert!(
            ensure_repo_edit_perm(&owner, &mut perms).is_err(),
            "channel doc edit must fail with only {denied:?}"
        );
    }

    let mut doc_edit = channel_perms(&[Permission::ChannelView, Permission::DocumentEdit]);
    assert!(ensure_repo_edit_perm(&owner, &mut doc_edit).is_ok());

    let mut admin = channel_perms(&[Permission::Admin]);
    assert!(ensure_repo_edit_perm(&owner, &mut admin).is_ok());
}

#[test]
fn repo_manage_permission_is_isolated_by_owner_kind() {
    let redex_owner = RepoOwner::Redex {
        channel_id: ChannelId::new(),
        redex_id: RedexId::new(),
    };
    let channel_owner = RepoOwner::Channel {
        channel_id: ChannelId::new(),
    };

    for denied in [
        &[Permission::ChannelView][..],
        &[Permission::ChannelView, Permission::DocumentEdit],
        &[Permission::ChannelView, Permission::ThreadManage],
        &[Permission::ChannelView, Permission::RedexInspect],
        &[Permission::ChannelView, Permission::RedexEdit],
        &[Permission::ChannelView, Permission::RedexDeploy],
    ] {
        let mut perms = channel_perms(denied);
        assert!(
            ensure_repo_manage_perm(&redex_owner, &mut perms).is_err(),
            "redex manage must fail with only {denied:?}"
        );
    }

    let mut redex_manage = channel_perms(&[Permission::ChannelView, Permission::RedexManage]);
    assert!(ensure_repo_manage_perm(&redex_owner, &mut redex_manage).is_ok());

    let mut redex_manage_on_channel =
        channel_perms(&[Permission::ChannelView, Permission::RedexManage]);
    assert!(ensure_repo_manage_perm(&channel_owner, &mut redex_manage_on_channel).is_err());

    let mut thread_manage_on_channel =
        channel_perms(&[Permission::ChannelView, Permission::ThreadManage]);
    assert!(ensure_repo_manage_perm(&channel_owner, &mut thread_manage_on_channel).is_ok());
}

#[test]
fn five_redex_tiers_have_no_implicit_inheritance_and_default_roles_deny_editing() {
    let tiers = [
        Permission::RedexInspect,
        Permission::RedexEdit,
        Permission::RedexDeploy,
        Permission::RedexManage,
    ];

    for granted in tiers {
        for required in tiers {
            let mut perms = channel_perms(&[Permission::ChannelView, granted]);
            let res = perms.needs(required).check();
            assert_eq!(
                res.is_ok(),
                granted == required,
                "granted={granted:?} required={required:?}"
            );
        }
    }

    let mut view_only = channel_perms(&[Permission::ChannelView]);
    assert!(view_only.check().is_ok());
    for required in tiers {
        let mut view_only = channel_perms(&[Permission::ChannelView]);
        assert!(view_only.needs(required).check().is_err());
    }

    for default_set in [EVERYONE_TRUSTED, EVERYONE_UNTRUSTED, MODERATOR] {
        let redex_owner = RepoOwner::Redex {
            channel_id: ChannelId::new(),
            redex_id: RedexId::new(),
        };
        let mut perms = channel_perms(default_set);
        assert!(
            ensure_repo_edit_perm(&redex_owner, &mut perms).is_err(),
            "default role sets must not grant RedexEdit"
        );
        for required in tiers {
            let mut perms = channel_perms(default_set);
            assert!(
                perms.needs(required).check().is_err(),
                "default role sets must not grant {required:?}"
            );
        }
    }

    let mut admin_room = channel_perms(ADMIN_ROOM);
    for required in tiers {
        admin_room.needs(required);
    }
    assert!(admin_room.check().is_ok());
}
