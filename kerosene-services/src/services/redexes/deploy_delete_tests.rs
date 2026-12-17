use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use bytes::Bytes;
use common::v1::types::redex::{
    Deploy, EvalCreateManual, EvalInput, EvalOutcome, Redex, RedexFormat, RedexHandler,
    RedexHandlerType, RedexMetadata, RedexStatus,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DeployId, EvalId, MessageSync, RedexId, RepoId, UserId,
};
use http::Request;
use kerosene_core::error::ErrorCode;
use lamprey_script::{Engine, Limits, RedexSnapshot};
use tokio::sync::Notify;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::yield_now;
use tokio::time::timeout;

use super::eval::EvalStore;
use super::tests::{BlockingTriggerExecutor, DeleteHook, MockEvalStore, test_config};
use super::{RedexSubscription, ServiceRedexes};
use crate::globals::{Globals, GlobalsOwned};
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
        terminal_on_release: EvalOutcome::Succeeded,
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

    assert_eq!(blocking_eval.outcome(), Some(EvalOutcome::Killed));

    let got_eval = store
        .get_eval(blocking_eval.id)
        .await
        .expect("get_eval")
        .expect("eval row exists");
    assert_eq!(got_eval.outcome(), Some(EvalOutcome::Killed));
    assert_eq!(got_eval.result, blocking_eval.result);

    let listed = store.list_evals(redex.id);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, blocking_eval.id);
    assert_eq!(listed[0].outcome(), Some(EvalOutcome::Killed));
    assert_eq!(listed[0].result, blocking_eval.result);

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
        terminal_on_release: EvalOutcome::Succeeded,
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
    assert_eq!(blocking_eval.outcome(), Some(EvalOutcome::Succeeded));

    let got_eval = store
        .get_eval(running_eval_id)
        .await
        .expect("get_eval")
        .expect("persisted row");
    assert_eq!(got_eval.outcome(), Some(EvalOutcome::Succeeded));
    assert_eq!(got_eval.result, blocking_eval.result);

    let listed = store.list_evals(redex.id);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].outcome(), Some(EvalOutcome::Succeeded));
    assert_eq!(listed[0].result, blocking_eval.result);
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

async fn assert_deploy_evicted_from_engine_cache(
    srv: &ServiceRedexes,
    redex_id: RedexId,
    deploy_id: DeployId,
) {
    // Loading an invalid snapshot for the same deploy_id only fails if the cached bytecode was evicted.
    let invalid = RedexSnapshot::single_file("index.js", b"export const = broken syntax {{{");
    let res = srv
        .engine()
        .expect("engine configured")
        .load_js(redex_id, deploy_id, invalid)
        .await;
    assert!(
        res.is_err(),
        "deploy {deploy_id} must be evicted from compiled engine cache"
    );
}

#[tokio::test]
async fn delete_deploy_runs_post_commit_cleanup_when_force_stop_fails() {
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

    // Prime the compiled bytecode cache for this deploy.
    let snapshot = store
        .snapshots
        .lock()
        .unwrap()
        .get(&(redex.repo_id, deploy.change_id))
        .unwrap()
        .clone();
    srv.load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
        .await
        .expect("cache deploy bytecode");

    let started = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalOutcome::Succeeded,
    });

    let handle = srv
        .spawn_loaded(
            redex.channel_id,
            redex.id,
            deploy.id,
            exec,
            EvalInput::Extraction,
        )
        .await
        .expect("spawn_loaded succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("eval active");
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && row.started_at.is_some()
                && !row.is_terminal()
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("Active committed");

    // Fail the first Stopped write while letting readback see Active and the owner retry succeed.
    *store.fail_next_stop_updates.lock().unwrap() = 1;

    let err = srv
        .delete_deploy(redex.id, deploy.id, true)
        .await
        .expect_err("delete_deploy must still propagate the stop error to the caller");
    assert!(
        err.to_string().contains("Killed"),
        "expected Killed persistence error, got {err}"
    );

    // Post-commit cleanup must have run despite the stop error.
    assert!(
        store
            .get_deploy(redex.id, deploy.id)
            .await
            .expect("get_deploy")
            .is_none(),
        "deploy tombstone must remain committed"
    );
    assert!(
        store
            .redex_update_broadcasts
            .lock()
            .unwrap()
            .contains(&redex.id),
        "deploy delete must still broadcast redex update on stop failure"
    );
    assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;

    // Wait for the persistence owner retry to finish finalizing Stopped.
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && row.outcome() == Some(EvalOutcome::Killed)
                && !srv.handles.contains_key(&eval_id)
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("persistence retry must finish Stopped and clear handle");
}

#[tokio::test]
async fn delete_redex_runs_post_commit_cleanup_when_stop_fails() {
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
    let mut sub = srv.subscribe_redex(redex.id);

    let snapshot = store
        .snapshots
        .lock()
        .unwrap()
        .get(&(redex.repo_id, deploy.change_id))
        .unwrap()
        .clone();
    srv.load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
        .await
        .expect("cache deploy bytecode");

    let started = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalOutcome::Succeeded,
    });

    let handle = srv
        .spawn_loaded(
            redex.channel_id,
            redex.id,
            deploy.id,
            exec,
            EvalInput::Extraction,
        )
        .await
        .expect("spawn_loaded succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("eval active");
    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && row.started_at.is_some()
                && !row.is_terminal()
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("Active committed");

    *store.fail_next_stop_updates.lock().unwrap() = 1;

    let err = srv
        .delete_redex(redex.id)
        .await
        .expect_err("delete_redex must still propagate the stop error to the caller");
    assert!(
        err.to_string().contains("Killed"),
        "expected Killed persistence error, got {err}"
    );

    // Tombstone, stream/lock cleanup, engine cache unload, and ScriptDelete room broadcast must all complete.
    assert!(
        store
            .get_redex(redex.id)
            .await
            .expect("get_redex")
            .is_none(),
        "redex tombstone must remain committed"
    );
    assert!(
        !srv.redex_txs.contains_key(&redex.id),
        "redex_txs entry must be removed on committed redex delete"
    );
    assert!(
        !srv.redex_locks.contains_key(&redex.id),
        "redex_locks entry must be removed on committed redex delete"
    );
    timeout(Duration::from_secs(2), async {
        loop {
            match sub.recv().await {
                Ok(_) => continue,
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) => continue,
            }
        }
    })
    .await
    .expect("redex stream subscriber must observe Closed after committed delete");

    assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;

    let saw_script_delete = store.room_messages.lock().unwrap().iter().any(|(ch, msg)| {
        *ch == redex.channel_id
            && matches!(
                msg,
                MessageSync::ScriptDelete {
                    channel_id,
                    redex_id,
                } if *channel_id == redex.channel_id && *redex_id == redex.id
            )
    });
    assert!(
        saw_script_delete,
        "room must receive ScriptDelete notification despite stop error"
    );

    timeout(Duration::from_secs(2), async {
        loop {
            if let Some(row) = store.get(eval_id)
                && row.outcome() == Some(EvalOutcome::Killed)
                && !srv.handles.contains_key(&eval_id)
            {
                break;
            }
            yield_now().await;
        }
    })
    .await
    .expect("persistence retry must finalize Stopped and clear handle");
}

async fn setup_cached_active_eval() -> (
    GlobalsOwned,
    Arc<ServiceRedexes>,
    Arc<MockEvalStore>,
    Redex,
    Deploy,
    EvalId,
) {
    let owned = Globals::new_for_test(test_config());
    let store = Arc::new(MockEvalStore::default());
    let engine = Engine::new(Limits::strict()).unwrap();
    let srv = Arc::new(ServiceRedexes::new_with_store(
        owned.handle(),
        Some(engine),
        store.clone(),
    ));
    let (redex, deploy) = seed_redex_and_valid_deploy(&store, UserId::new());
    let snapshot = store
        .snapshots
        .lock()
        .unwrap()
        .get(&(redex.repo_id, deploy.change_id))
        .unwrap()
        .clone();
    srv.load_snapshot(redex.id, deploy.id, deploy.format, snapshot)
        .await
        .expect("cache deploy bytecode");

    let started = Arc::new(Notify::new());
    let exec = Box::new(BlockingTriggerExecutor {
        redex_id: redex.id,
        deploy_id: deploy.id,
        started: Arc::clone(&started),
        release: Arc::new(Notify::new()),
        stopped: Arc::new(AtomicBool::new(false)),
        terminal_on_release: EvalOutcome::Succeeded,
    });
    let handle = srv
        .spawn_loaded(
            redex.channel_id,
            redex.id,
            deploy.id,
            exec,
            EvalInput::Extraction,
        )
        .await
        .expect("spawn_loaded succeeds");
    let eval_id = handle.eval().id;

    timeout(Duration::from_secs(2), async {
        started.notified().await;
        while !store
            .get(eval_id)
            .is_some_and(|e| e.started_at.is_some() && !e.is_terminal())
        {
            yield_now().await;
        }
    })
    .await
    .expect("eval reached Active");
    (owned, srv, store, redex, deploy, eval_id)
}

async fn wait_stream_closed(sub: &mut RedexSubscription) {
    timeout(Duration::from_secs(2), async {
        while !matches!(sub.recv().await, Err(RecvError::Closed)) {}
    })
    .await
    .expect("stream subscriber closes after redex cleanup");
}

#[tokio::test]
async fn committed_delete_cleanup_completes_when_caller_aborts_mid_commit() {
    // Case A: delete_deploy(force=true) caller aborted while paused inside delete_deploy after tombstone.
    {
        let (_owned, srv, store, redex, deploy, eval_id) = setup_cached_active_eval().await;
        let (delete_entered, delete_release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *store.delete_deploy_hook.lock().unwrap() = Some(DeleteHook::Gate(
            Arc::clone(&delete_entered),
            Arc::clone(&delete_release),
        ));

        let srv_del = Arc::clone(&srv);
        let del_task =
            tokio::spawn(async move { srv_del.delete_deploy(redex.id, deploy.id, true).await });

        timeout(Duration::from_secs(2), delete_entered.notified())
            .await
            .expect("delete_deploy tombstoned row and paused before returning");
        assert!(
            store
                .get_deploy(redex.id, deploy.id)
                .await
                .unwrap()
                .is_none()
        );

        del_task.abort();
        let _ = del_task.await;
        delete_release.notify_one();

        timeout(Duration::from_secs(2), async {
            while !(store
                .redex_update_broadcasts
                .lock()
                .unwrap()
                .contains(&redex.id)
                && store
                    .get(eval_id)
                    .is_some_and(|e| e.outcome() == Some(EvalOutcome::Killed))
                && !srv.handles.contains_key(&eval_id))
            {
                yield_now().await;
            }
        })
        .await
        .expect("detached deploy delete must finish cleanup after mid-commit caller abort");
        assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;
    }

    // Case B: delete_redex caller aborted while paused inside delete_redex after tombstone.
    {
        let (_owned, srv, store, redex, deploy, eval_id) = setup_cached_active_eval().await;
        let mut sub = srv.subscribe_redex(redex.id);
        let (delete_entered, delete_release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *store.delete_redex_hook.lock().unwrap() = Some(DeleteHook::Gate(
            Arc::clone(&delete_entered),
            Arc::clone(&delete_release),
        ));

        let srv_del = Arc::clone(&srv);
        let del_task = tokio::spawn(async move { srv_del.delete_redex(redex.id).await });

        timeout(Duration::from_secs(2), delete_entered.notified())
            .await
            .expect("delete_redex tombstoned row and paused before returning");
        assert!(store.get_redex(redex.id).await.unwrap().is_none());

        del_task.abort();
        let _ = del_task.await;
        delete_release.notify_one();

        timeout(Duration::from_secs(2), async {
            loop {
                let saw_delete = store.room_messages.lock().unwrap().iter().any(|(_, msg)| {
                    matches!(msg, MessageSync::ScriptDelete { redex_id, .. } if *redex_id == redex.id)
                });
                let stopped = store
                    .get(eval_id)
                    .is_some_and(|e| e.outcome() == Some(EvalOutcome::Killed));
                if saw_delete
                    && stopped
                    && !srv.handles.contains_key(&eval_id)
                    && !srv.redex_txs.contains_key(&redex.id)
                    && !srv.redex_locks.contains_key(&redex.id)
                {
                    break;
                }
                yield_now().await;
            }
        })
        .await
        .expect("detached redex delete must finish cleanup after mid-commit caller abort");

        wait_stream_closed(&mut sub).await;
        assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;
    }
}

#[tokio::test]
async fn ambiguous_delete_error_reconciles_storage_before_cleanup() {
    // Case A: delete_deploy commits tombstone then returns Err -> reconciles and cleans up.
    {
        let (_owned, srv, store, redex, deploy, eval_id) = setup_cached_active_eval().await;
        *store.delete_deploy_hook.lock().unwrap() = Some(DeleteHook::CommitThenFail);
        let err = srv
            .delete_deploy(redex.id, deploy.id, true)
            .await
            .expect_err("ambiguous delete_deploy error must propagate");
        assert!(
            err.to_string().contains("post-commit delete_deploy"),
            "{err}"
        );
        assert!(
            store
                .get_deploy(redex.id, deploy.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            store.get(eval_id).and_then(|e| e.outcome()),
            Some(EvalOutcome::Killed)
        ));
        assert!(!srv.handles.contains_key(&eval_id));
        assert!(
            store
                .redex_update_broadcasts
                .lock()
                .unwrap()
                .contains(&redex.id)
        );
        assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;
    }

    // Case B: delete_redex commits tombstone then returns Err -> reconciles and cleans up.
    {
        let (_owned, srv, store, redex, deploy, eval_id) = setup_cached_active_eval().await;
        let mut sub = srv.subscribe_redex(redex.id);
        *store.delete_redex_hook.lock().unwrap() = Some(DeleteHook::CommitThenFail);
        let err = srv
            .delete_redex(redex.id)
            .await
            .expect_err("ambiguous delete_redex error must propagate");
        assert!(
            err.to_string().contains("post-commit delete_redex"),
            "{err}"
        );
        assert!(store.get_redex(redex.id).await.unwrap().is_none());
        assert!(matches!(
            store.get(eval_id).and_then(|e| e.outcome()),
            Some(EvalOutcome::Killed)
        ));
        assert!(!srv.handles.contains_key(&eval_id));
        assert!(!srv.redex_txs.contains_key(&redex.id));
        assert!(!srv.redex_locks.contains_key(&redex.id));
        assert!(store.room_messages.lock().unwrap().iter().any(|(_, msg)| {
            matches!(msg, MessageSync::ScriptDelete { redex_id, .. } if *redex_id == redex.id)
        }));
        wait_stream_closed(&mut sub).await;
        assert_deploy_evicted_from_engine_cache(&srv, redex.id, deploy.id).await;
    }

    // Case C: pre-commit delete error leaves rows live -> no cleanup or stop runs.
    {
        let (_owned, srv, store, redex, deploy, eval_id) = setup_cached_active_eval().await;
        *store.delete_deploy_hook.lock().unwrap() = Some(DeleteHook::FailBeforeCommit);
        assert!(srv.delete_deploy(redex.id, deploy.id, true).await.is_err());
        assert!(
            store
                .get_deploy(redex.id, deploy.id)
                .await
                .unwrap()
                .is_some()
        );
        assert!(matches!(
            store
                .get(eval_id)
                .map(|e| (e.started_at.is_some(), e.result)),
            Some((true, None))
        ));
        assert!(store.redex_update_broadcasts.lock().unwrap().is_empty());

        *store.delete_redex_hook.lock().unwrap() = Some(DeleteHook::FailBeforeCommit);
        assert!(srv.delete_redex(redex.id).await.is_err());
        assert!(store.get_redex(redex.id).await.unwrap().is_some());
        assert!(matches!(
            store
                .get(eval_id)
                .map(|e| (e.started_at.is_some(), e.result)),
            Some((true, None))
        ));
        assert!(srv.handles.contains_key(&eval_id));
        assert!(
            !store
                .room_messages
                .lock()
                .unwrap()
                .iter()
                .any(|(_, msg)| { matches!(msg, MessageSync::ScriptDelete { .. }) })
        );
    }
}
