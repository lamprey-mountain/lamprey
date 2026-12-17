use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use bytes::Bytes;
use common::v1::types::redex::{
    Deploy, EvalCreateManual, EvalInput, EvalStatus, Redex, RedexFormat, RedexHandler,
    RedexHandlerType, RedexMetadata, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{BookmarkId, ChangeId, ChannelId, DeployId, RedexId, RepoId, UserId};
use http::Request;
use kerosene_core::error::ErrorCode;
use lamprey_script::{Engine, Limits, RedexSnapshot};
use tokio::sync::Notify;
use tokio::time::timeout;

use super::ServiceRedexes;
use super::eval::EvalStore;
use super::tests::{BlockingTriggerExecutor, MockEvalStore, test_config};
use crate::globals::Globals;
use crate::prelude::*;

pub(super) fn seed_redex_and_valid_deploy(
    store: &MockEvalStore,
    user_id: UserId,
) -> (Redex, Deploy) {
    let redex_id = RedexId::new();
    let channel_id = ChannelId::new();
    let repo_id = RepoId::new();
    let change_id = ChangeId::new();
    let deploy_id = DeployId::new();
    let now = Time::now_utc();

    let handler = RedexHandler {
        id: "job".to_string(),
        label: "Job".to_string(),
        ty: RedexHandlerType::Manual,
        capibilities: vec![],
    };

    let deploy = Deploy {
        id: deploy_id,
        redex_id,
        change_id,
        format: RedexFormat::Javascript,
        metadata: RedexMetadata::new("seeded".to_string()),
        status: RedexStatus::Valid,
        handlers: vec![handler.clone()],
        creator_id: user_id,
        created_at: now,
        deleted_at: None,
    };

    let redex = Redex {
        id: redex_id,
        channel_id,
        shortname: "seeded123456".to_string(),
        repo_id,
        default_bookmark_id: BookmarkId::new(),
        format: RedexFormat::Javascript,
        permissions: vec![],
        handlers: vec![handler],
        latest_deploy: Some(deploy.clone()),
        creator_id: user_id,
        created_at: now,
        deleted_at: None,
    };

    store
        .redexes
        .lock()
        .unwrap()
        .insert(redex_id, redex.clone());
    store
        .deploys
        .lock()
        .unwrap()
        .insert((redex_id, deploy_id), deploy.clone());
    store.snapshots.lock().unwrap().insert(
        (repo_id, change_id),
        RedexSnapshot::single_file(
            "index.js",
            br#"
                import { Response } from "lamprey:http";
                export default { name: "seeded" };
                export function register(ctl) {
                    ctl.onTrigger().id("job").run(() => {});
                    ctl.onHttp().id("http").run(() => new Response("ok", { status: 200 }));
                }
            "#,
        ),
    );

    (redex, deploy)
}

#[tokio::test]
async fn deploy_delete_force_true_stops_running_eval_and_matches_get_and_list() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let engine = Engine::new(Limits::strict()).unwrap();
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        Some(engine),
        store.clone(),
    ));

    let user_id = UserId::new();
    let (redex, deploy) = seed_redex_and_valid_deploy(&store, user_id);

    let started = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalStatus::Exited,
    });

    let srv_trigger = Arc::clone(&srv);
    let trigger_task = tokio::spawn(async move {
        srv_trigger
            .trigger_loaded(
                redex.channel_id,
                redex.id,
                deploy.id,
                exec,
                user_id,
                EvalCreateManual {
                    run_async: false,
                    trigger_id: "job".to_string(),
                },
            )
            .await
    });

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("manual run entered Active");

    srv.delete_deploy(redex.id, deploy.id, true)
        .await
        .expect("delete_deploy with force=true succeeds");

    assert!(
        store
            .get_deploy(redex.id, deploy.id)
            .await
            .expect("get_deploy")
            .is_none(),
        "deleted deploy must no longer be returned"
    );

    let blocking_eval = timeout(Duration::from_secs(2), trigger_task)
        .await
        .expect("blocking trigger returns promptly")
        .expect("join")
        .expect("blocking trigger returns terminal Stopped eval");

    assert!(matches!(blocking_eval.status, EvalStatus::Stopped));
    assert!(blocking_eval.stopped_at.is_some());

    let got_eval = store
        .get_eval(blocking_eval.id)
        .await
        .expect("get_eval")
        .expect("eval row exists");
    assert!(matches!(got_eval.status, EvalStatus::Stopped));
    assert_eq!(got_eval.stopped_at, blocking_eval.stopped_at);

    let listed = store.list_evals(redex.id);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, blocking_eval.id);
    assert!(matches!(listed[0].status, EvalStatus::Stopped));
    assert_eq!(listed[0].stopped_at, blocking_eval.stopped_at);

    let post_delete_trigger = srv
        .trigger(
            redex.id,
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "job".to_string(),
            },
        )
        .await
        .expect_err("new triggers against deleted deploy must fail");
    assert!(matches!(
        post_delete_trigger,
        Error::ApiError(ref api) if api.code == ErrorCode::RedexNotDeployed
    ));
}

#[tokio::test]
async fn deploy_delete_force_false_lets_running_eval_finish_cleanly_while_rejecting_new_triggers() {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let engine = Engine::new(Limits::strict()).unwrap();
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        Some(engine),
        store.clone(),
    ));

    let user_id = UserId::new();
    let (redex, deploy) = seed_redex_and_valid_deploy(&store, user_id);

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalStatus::Exited,
    });

    let srv_trigger = Arc::clone(&srv);
    let trigger_task = tokio::spawn(async move {
        srv_trigger
            .trigger_loaded(
                redex.channel_id,
                redex.id,
                deploy.id,
                exec,
                user_id,
                EvalCreateManual {
                    run_async: false,
                    trigger_id: "job".to_string(),
                },
            )
            .await
    });

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("manual run entered Active");
    let running_eval_id = *store.evals.lock().unwrap().keys().next().unwrap();

    srv.delete_deploy(redex.id, deploy.id, false)
        .await
        .expect("delete_deploy with force=false succeeds");

    assert!(
        store
            .get_deploy(redex.id, deploy.id)
            .await
            .expect("get_deploy")
            .is_none(),
        "deploy must be soft-deleted immediately"
    );
    assert!(
        srv.handles.contains_key(&running_eval_id),
        "force=false must leave already-running eval handle intact"
    );

    let new_trigger_err = srv
        .trigger(
            redex.id,
            user_id,
            EvalCreateManual {
                run_async: false,
                trigger_id: "job".to_string(),
            },
        )
        .await
        .expect_err("new triggers must be rejected after deploy soft-delete");
    assert!(matches!(
        new_trigger_err,
        Error::ApiError(ref api) if api.code == ErrorCode::RedexNotDeployed
    ));

    let req = Request::builder()
        .method("GET")
        .uri("/after-delete")
        .body(Bytes::new())
        .unwrap();
    let new_spawn_err = match srv
        .spawn(redex.id, deploy.id, EvalInput::Http { request: req })
        .await
    {
        Ok(_) => panic!("new spawn against soft-deleted deploy must fail"),
        Err(err) => err,
    };
    assert!(matches!(
        new_spawn_err,
        Error::ApiError(ref api) if api.code == ErrorCode::UnknownDeploy
    ));

    release.notify_one();

    let blocking_eval = timeout(Duration::from_secs(2), trigger_task)
        .await
        .expect("running eval finishes cleanly")
        .expect("join")
        .expect("blocking caller receives Exited eval");

    assert_eq!(blocking_eval.id, running_eval_id);
    assert!(matches!(blocking_eval.status, EvalStatus::Exited));
    assert!(blocking_eval.stopped_at.is_some());

    let got_eval = store
        .get_eval(running_eval_id)
        .await
        .expect("get_eval")
        .expect("persisted row");
    assert!(matches!(got_eval.status, EvalStatus::Exited));
    assert_eq!(got_eval.stopped_at, blocking_eval.stopped_at);

    let listed = store.list_evals(redex.id);
    assert_eq!(listed.len(), 1);
    assert!(matches!(listed[0].status, EvalStatus::Exited));
    assert_eq!(listed[0].stopped_at, blocking_eval.stopped_at);
}

#[tokio::test]
async fn concurrent_trigger_and_spawn_paused_after_deploy_load_fail_cleanly_after_deploy_delete() {
    for force in [false, true] {
        // Case A: trigger() paused after loading deploy and before registering eval.
        {
            let owned = Globals::new_for_test(test_config());
            let store = Arc::new(MockEvalStore::default());
            let gate_entered = Arc::new(Notify::new());
            let gate_release = Arc::new(Notify::new());
            *store.post_deploy_load_gate.lock().unwrap() =
                Some((Arc::clone(&gate_entered), Arc::clone(&gate_release)));

            let engine = Engine::new(Limits::strict()).unwrap();
            let srv = Arc::new(ServiceRedexes::new_with_store(
                owned.handle(),
                Some(engine),
                store.clone(),
            ));

            let user_id = UserId::new();
            let (redex, deploy) = seed_redex_and_valid_deploy(&store, user_id);

            let srv_trigger = Arc::clone(&srv);
            let trigger_task = tokio::spawn(async move {
                srv_trigger
                    .trigger(
                        redex.id,
                        user_id,
                        EvalCreateManual {
                            run_async: false,
                            trigger_id: "job".to_string(),
                        },
                    )
                    .await
            });

            timeout(Duration::from_secs(2), gate_entered.notified())
                .await
                .expect("trigger loaded deploy and paused before eval registration");

            srv.delete_deploy(redex.id, deploy.id, force)
                .await
                .expect("delete_deploy succeeds while trigger is paused");

            gate_release.notify_one();

            let err = timeout(Duration::from_secs(2), trigger_task)
                .await
                .expect("resumed trigger completes")
                .expect("join")
                .expect_err("resumed trigger must fail cleanly on deleted deploy");
            assert!(
                matches!(
                    err,
                    Error::ApiError(ref api) if api.code == ErrorCode::RedexNotDeployed
                ),
                "expected RedexNotDeployed for force={force}, got {err:?}"
            );
            assert!(
                store.evals.lock().unwrap().is_empty(),
                "deleted deploy must never record an eval row (force={force})"
            );
            assert!(
                srv.handles.is_empty(),
                "deleted deploy must never register an active handle (force={force})"
            );
            assert!(
                store.room_messages.lock().unwrap().is_empty(),
                "deleted deploy must never emit room run events (force={force})"
            );
        }

        // Case B: spawn() paused after loading deploy and before registering eval.
        {
            let owned = Globals::new_for_test(test_config());
            let store = Arc::new(MockEvalStore::default());
            let gate_entered = Arc::new(Notify::new());
            let gate_release = Arc::new(Notify::new());
            *store.post_deploy_load_gate.lock().unwrap() =
                Some((Arc::clone(&gate_entered), Arc::clone(&gate_release)));

            let engine = Engine::new(Limits::strict()).unwrap();
            let srv = Arc::new(ServiceRedexes::new_with_store(
                owned.handle(),
                Some(engine),
                store.clone(),
            ));

            let user_id = UserId::new();
            let (redex, deploy) = seed_redex_and_valid_deploy(&store, user_id);

            let req = Request::builder()
                .method("GET")
                .uri("/race")
                .body(Bytes::new())
                .unwrap();
            let srv_spawn = Arc::clone(&srv);
            let spawn_task = tokio::spawn(async move {
                srv_spawn
                    .spawn(redex.id, deploy.id, EvalInput::Http { request: req })
                    .await
            });

            timeout(Duration::from_secs(2), gate_entered.notified())
                .await
                .expect("spawn loaded deploy and paused before eval registration");

            srv.delete_deploy(redex.id, deploy.id, force)
                .await
                .expect("delete_deploy succeeds while spawn is paused");

            gate_release.notify_one();

            let err = match timeout(Duration::from_secs(2), spawn_task)
                .await
                .expect("resumed spawn completes")
                .expect("join")
            {
                Ok(_) => panic!("resumed spawn must fail cleanly on deleted deploy"),
                Err(err) => err,
            };
            assert!(
                matches!(
                    err,
                    Error::ApiError(ref api) if api.code == ErrorCode::UnknownDeploy
                ),
                "expected UnknownDeploy for force={force}, got {err:?}"
            );
            assert!(
                store.evals.lock().unwrap().is_empty(),
                "deleted deploy must never record an eval row on spawn (force={force})"
            );
            assert!(
                srv.handles.is_empty(),
                "deleted deploy must never register an active handle on spawn (force={force})"
            );
        }
    }
}
