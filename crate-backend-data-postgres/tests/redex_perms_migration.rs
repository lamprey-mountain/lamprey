use common::v1::types::{Permission, PermissionBits};
use lamprey_backend_data_postgres::types::DbPermission;

#[test]
fn db_permission_roundtrips_all_variants() {
    let all = PermissionBits::EVERYTHING.to_vec();
    assert!(all.contains(&Permission::RedexEdit));
    assert!(all.contains(&Permission::RedexDeploy));

    for perm in all {
        let db: DbPermission = perm.into();
        let back: Permission = db.into();
        assert_eq!(back, perm);
    }

    assert_eq!(
        DbPermission::from(Permission::RedexEdit),
        DbPermission::RedexEdit
    );
    assert_eq!(
        DbPermission::from(Permission::RedexDeploy),
        DbPermission::RedexDeploy
    );
}

#[test]
fn redex_perm_migrations_split_enum_add_and_idempotent_backfill() {
    let add_sql = include_str!("../migrations/0375_add_redex_edit_deploy_perms.sql");
    let backfill_sql = include_str!("../migrations/0376_backfill_redex_edit_deploy_perms.sql");

    assert!(add_sql.contains("ADD VALUE IF NOT EXISTS 'RedexEdit'"));
    assert!(add_sql.contains("ADD VALUE IF NOT EXISTS 'RedexDeploy'"));
    assert!(
        !add_sql.contains("UPDATE "),
        "enum ADD VALUE must commit before DML references the new enum values"
    );

    assert!(backfill_sql.contains("UPDATE role"));
    assert!(backfill_sql.contains("UPDATE permission_overwrite"));
    assert!(backfill_sql.contains("NOT ('RedexEdit'::permission = ANY(allow))"));
    assert!(backfill_sql.contains("NOT ('RedexDeploy'::permission = ANY(allow))"));
    assert!(backfill_sql.contains("NOT (allow ? 'RedexEdit')"));
    assert!(backfill_sql.contains("NOT (allow ? 'RedexDeploy')"));
}
