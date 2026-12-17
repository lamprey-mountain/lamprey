use std::collections::HashMap;
use std::env;

use common::v1::types::redex::{
    Deploy, Eval, EvalInputSummary, EvalLogEntry, EvalLogLevel, EvalLogSource, EvalStatus,
    RedexFormat, RedexMetadata, RedexStatus,
};
use common::v1::types::repo::{RepoKind, RepoOwner};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChannelId, DeployId, EvalId, PaginationDirection, PaginationQuery, RedexId, RepoId,
    RoomId, UserId,
};
use lamprey_backend_data_postgres::DbRepoCreate;
use lamprey_backend_data_postgres::data::Database;
use lamprey_backend_data_postgres::data::postgres::PostgresPool;
use sqlx::PgPool;

struct PgFixture {
    pool: PgPool,
    db: PostgresPool,
    user_id: UserId,
    room_id: RoomId,
}

impl PgFixture {
    async fn connect() -> Option<Self> {
        let url = env::var("TEST_DATABASE_URL").ok()?;
        let pool = PgPool::connect(&url)
            .await
            .expect("failed to connect to TEST_DATABASE_URL");
        let db = PostgresPool::new(pool.clone());

        let user_id = UserId::new();
        let room_id = RoomId::new();

        sqlx::query(
            "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled, bot, system)
             VALUES ($1, $1, 'log-tester', false, false, false, false)",
        )
        .bind(*user_id)
        .execute(&pool)
        .await
        .expect("insert usr");

        sqlx::query(
            "INSERT INTO room (id, version_id, name, owner_id, public, type, security_require_mfa, security_require_sudo, afk_channel_timeout)
             VALUES ($1, $1, 'log-test-room', NULL, false, 'Default', false, false, 300)",
        )
        .bind(*room_id)
        .execute(&pool)
        .await
        .expect("insert room");

        Some(Self {
            pool,
            db,
            user_id,
            room_id,
        })
    }

    async fn create_eval_fixture(&self) -> (RedexId, EvalId) {
        let channel_id = ChannelId::new();
        sqlx::query(
            "INSERT INTO channel (id, version_id, creator_id, room_id, name, type, locked, nsfw, invitable, locked_roles)
             VALUES ($1, $1, $2, $3, 'log-test-chan', 'Text'::channel_type, false, false, true, '{}')",
        )
        .bind(*channel_id)
        .bind(*self.user_id)
        .bind(*self.room_id)
        .execute(&self.pool)
        .await
        .expect("insert channel");

        let redex_id = RedexId::new();
        let repo_id = RepoId::new();
        let bookmark_id = BookmarkId::new();
        let deploy_id = DeployId::new();
        let eval_id = EvalId::new();
        let now = Time::now_utc();
        let shortname = format!("t{}", &redex_id.to_string().replace("-", "")[..11]);

        let mut tx = self.db.begin().await.expect("begin tx");
        tx.script_create(
            redex_id,
            &shortname,
            channel_id,
            repo_id,
            RedexFormat::Javascript,
            self.user_id,
        )
        .await
        .expect("script_create");

        let (_, _, init_change) = tx
            .repo_create(DbRepoCreate {
                id: repo_id,
                kind: RepoKind::Files,
                owner: RepoOwner::Redex {
                    channel_id,
                    redex_id,
                },
                creator_id: self.user_id,
                default_bookmark_id: bookmark_id,
                default_bookmark_name: Some("production".to_string()),
            })
            .await
            .expect("repo_create");

        let deploy = Deploy {
            id: deploy_id,
            redex_id,
            change_id: init_change.id,
            format: RedexFormat::Javascript,
            metadata: RedexMetadata::new("log-test".to_string()),
            status: RedexStatus::Valid,
            handlers: vec![],
            creator_id: self.user_id,
            created_at: now,
            deleted_at: None,
        };
        tx.script_deploy_create(&deploy)
            .await
            .expect("script_deploy_create");

        let eval = Eval {
            id: eval_id,
            redex_id,
            deploy_id,
            created_at: now,
            stopped_at: None,
            status: EvalStatus::Active,
            input: EvalInputSummary::Extraction,
        };
        tx.script_run_create(&eval)
            .await
            .expect("script_run_create");
        tx.commit().await.expect("commit fixture");

        (redex_id, eval_id)
    }
}

fn make_log_entry(redex_id: RedexId, id: u64) -> EvalLogEntry {
    EvalLogEntry {
        id,
        created_at: Time::now_utc(),
        level: EvalLogLevel::Info,
        source: EvalLogSource::Redex {
            redex_id,
            trace_id: None,
            target: None,
            line: None,
            column: None,
        },
        content: format!("live-line-{id}"),
        attributes: Default::default(),
    }
}

#[tokio::test]
async fn script_log_insert_batch_preserves_supplied_live_ids_across_overflow_gap() {
    let Some(fx) = PgFixture::connect().await else {
        return;
    };

    let (redex_id, eval_id) = fx.create_eval_fixture().await;

    // Persist live IDs 0..=63, drop live ID 64 (overflow), then persist 65 and 66.
    let before_gap: Vec<EvalLogEntry> = (0..64).map(|id| make_log_entry(redex_id, id)).collect();
    let after_gap = vec![make_log_entry(redex_id, 65), make_log_entry(redex_id, 66)];

    let mut tx = fx.db.begin().await.expect("begin batch 1");
    tx.script_log_insert_batch(eval_id, &before_gap)
        .await
        .expect("insert before_gap");
    tx.commit().await.expect("commit batch 1");

    let mut tx = fx.db.begin().await.expect("begin batch 2");
    tx.script_log_insert_batch(eval_id, &after_gap)
        .await
        .expect("insert after_gap");
    tx.commit().await.expect("commit batch 2");

    let mut rd = fx.db.begin_read().await.expect("begin read");
    let page = rd
        .script_log_list(
            eval_id,
            PaginationQuery {
                from: None,
                to: None,
                dir: Some(PaginationDirection::F),
                limit: Some(100),
            },
        )
        .await
        .expect("script_log_list");

    assert_eq!(page.items.len(), 66);
    let by_id: HashMap<u64, String> = page
        .items
        .into_iter()
        .map(|entry| (entry.id, entry.content))
        .collect();

    assert!(
        !by_id.contains_key(&64),
        "dropped live ID 64 must remain a gap instead of aliasing entry 65"
    );
    assert_eq!(
        by_id.get(&65).map(String::as_str),
        Some("live-line-65"),
        "first accepted entry after overflow must preserve live ID 65"
    );
    assert_eq!(by_id.get(&66).map(String::as_str), Some("live-line-66"));

    for (id, content) in &by_id {
        assert_eq!(content, &format!("live-line-{id}"));
    }
}
