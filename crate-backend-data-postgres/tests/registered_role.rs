use common::v1::types::permission::defaults::{SERVER_EVERYONE, SERVER_REGISTERED};
use common::v1::types::{
    Permission, RoomId, SERVER_REGISTERED_ROLE_ID, SERVER_ROOM_ID, UserId, util::Time,
};
use lamprey_backend_data_postgres::{Data, DataRoleMember, DataRoomMember, DataUser, Postgres};
use sqlx::PgPool;

#[test]
fn server_defaults_separate_invited_and_public_joins() {
    use Permission::*;
    for perm in [
        UserManageSelf,
        UserProfileSelf,
        RoomJoin,
        DmCreate,
        FriendCreate,
    ] {
        assert!(SERVER_EVERYONE.contains(&perm));
    }
    for perm in [RoomCreate, ApplicationCreate, RoomJoinPublic, InviteCreate] {
        assert!(!SERVER_EVERYONE.contains(&perm));
        assert!(SERVER_REGISTERED.contains(&perm));
    }
    assert!(RoomJoinPublic.is_server());
}

#[tokio::test]
async fn registration_is_once_and_only_affects_the_server() -> Result<(), Box<dyn std::error::Error>>
{
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        return Ok(());
    };
    let pool = PgPool::connect(&url).await?;
    let mut tx = pool.begin().await?;
    let uid = UserId::new();
    let room = RoomId::new();
    let server = SERVER_ROOM_ID;
    let role = SERVER_REGISTERED_ROLE_ID;
    sqlx::query(
        "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled)
         VALUES ($1, $1, 'guest', false, false)",
    )
    .bind(*uid)
    .execute(&mut *tx)
    .await?;
    // Tests may run on a migrated database before the backend has bootstrapped it.
    sqlx::query(
        "INSERT INTO room (id, version_id, name, public, type, security_require_mfa,
                           security_require_sudo, afk_channel_timeout)
         VALUES ($1, $1, 'server', false, 'Server', false, false, 0),
                ($2, $2, 'ordinary', false, 'Default', false, false, 0)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(*server)
    .bind(*room)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO role (id, version_id, room_id, name, allow, deny, is_self_applicable,
                           is_mentionable, position, hoist, sticky)
         VALUES ($1, $1, $2, 'registered', '{}', '{}', false, false, 1, false, false)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(*role)
    .bind(*server)
    .execute(&mut *tx)
    .await?;
    let mut db = Postgres {
        pool,
        txn: Some(tx),
        use_legacy_behavior: false,
    };
    for id in [server, room] {
        db.room_member_put(id, uid, None, Default::default())
            .await?;
    }
    assert!(db.room_member_get(server, uid).await?.roles.is_empty());
    let before = db.role_member_count(server, role).await?;
    let now = Time::now_utc();
    assert!(db.user_register(uid, now, Some("first".into())).await?);
    let first = db.user_get(uid).await?.registered_at.unwrap();
    let later = now + std::time::Duration::from_secs(60);
    assert!(!db.user_register(uid, later, None).await?);
    assert_eq!(db.user_get(uid).await?.registered_at, Some(first));
    assert_eq!(db.role_member_count(server, role).await?, before + 1);
    assert_eq!(db.room_member_get(server, uid).await?.roles, [role]);
    let members = db
        .room_member_get_many_for_user(uid, &[server, room])
        .await?;
    assert_eq!(members.len(), 2);
    for member in members {
        assert_eq!(member.roles.contains(&role), member.room_id == server);
    }
    let (parent, explicit): (String, bool) = sqlx::query_as(
        "SELECT parent_invite, EXISTS(SELECT FROM role_member WHERE user_id = $1 AND role_id = $2)
         FROM usr WHERE id = $1",
    )
    .bind(*uid)
    .bind(*role)
    .fetch_one(&mut **db.txn.as_mut().unwrap())
    .await?;
    assert_eq!(parent, "first");
    assert!(explicit);

    db.role_member_delete(server, uid, role).await?;
    assert!(!db.user_register(uid, later, None).await?);
    assert_eq!(db.user_get(uid).await?.registered_at, Some(first));
    assert!(db.room_member_get(server, uid).await?.roles.is_empty());

    let local = |registered_at| lamprey_backend_data_postgres::DbUserCreate {
        id: None,
        parent_id: None,
        name: "local".into(),
        description: None,
        puppet: None,
        registered_at,
        system: false,
        bot: false,
        remote: None,
    };
    let account = db.user_create_on_server(local(Some(now))).await?;
    assert_eq!(db.room_member_get(server, account.id).await?.roles, [role]);
    let guest = db.user_create_on_server(local(None)).await?;
    assert!(db.room_member_get(server, guest.id).await?.roles.is_empty());
    assert!(db.user_set_registered(guest.id, now, None).await?);
    db.role_member_put(server, guest.id, role).await?;
    assert_eq!(db.room_member_get(server, guest.id).await?.roles, [role]);
    assert!(db.user_get(guest.id).await?.registered_at.is_some());
    Box::new(db).rollback().await?;
    Ok(())
}
