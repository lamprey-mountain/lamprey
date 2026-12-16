use bytes::Bytes;
use common::{
    v1::types::redex::{EvalInput, EvalStatus},
    v2::types::{DeployId, EvalId, FileId, RedexId, UserId},
};

use crate::{Engine, Limits, RedexSnapshot, RedexSnapshotFile, Result, engine::ExecutionEvent};

/// spawn an eval from a snapshot and collect logs + optional http response
async fn run_snapshot(
    snapshot: RedexSnapshot,
    input: EvalInput,
) -> Result<(Vec<String>, Option<http::Response<Bytes>>)> {
    let engine = Engine::new(Limits::strict()).unwrap();
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snapshot)
        .await?;
    let mut handle = exec.spawn(input, EvalId::new()).await?;

    let mut logs = vec![];
    let mut response = None;

    while let Ok(event) = handle.poll().await {
        match &*event {
            ExecutionEvent::Log(entry) => logs.push(entry.content.clone()),
            ExecutionEvent::HttpResponse(res) => response = Some(res.clone()),
            ExecutionEvent::Status(status) if status.is_terminal() => break,
            _ => {}
        }
    }

    handle.done().await?;
    Ok((logs, response))
}

/// spawn an eval for a single-file script (panics on error)
async fn run(script: &str, input: EvalInput) -> (Vec<String>, Option<http::Response<Bytes>>) {
    run_snapshot(
        RedexSnapshot::single_file("index.js", script.as_bytes()),
        input,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn runs_top_level_await() {
    let (logs, _) = run(
        r#"
            await null;
            log.info("before define");
            export const name = "async";
            export function register() {}
        "#,
        EvalInput::Extraction,
    )
    .await;

    assert_eq!(logs, ["before define"]);
}

#[tokio::test]
async fn settles_async_trigger() {
    let (logs, _) = run(
        r#"
            export default { name: "async trigger" };

            export function register(ctl) {
                ctl.onTrigger().id("go").run(async () => {
                    log.info("before await");
                    await Promise.resolve();
                    log.info("after await");
                });
            }
        "#,
        EvalInput::Manual {
            id: "go".to_string(),
            user_id: UserId::new(),
        },
    )
    .await;

    assert_eq!(logs, ["before await", "after await"]);
}

#[tokio::test]
async fn settles_async_http_handler() {
    let (_, response) = run(
        r#"
            import { Response } from "lamprey:http";

            export default { name: "async http" };

            export function register(ctl) {
                ctl.onHttp().id("http").run(async (req) => {
                    await Promise.resolve();
                    return new Response(`got ${req.method}`, { status: 201 });
                });
            }
        "#,
        EvalInput::Http {
            request: http::Request::builder()
                .method("POST")
                .uri("/")
                .body(Bytes::new())
                .unwrap(),
        },
    )
    .await;

    let response = response.expect("handler should have responded");
    assert_eq!(response.status(), 201);
    assert_eq!(response.body().as_ref(), b"got POST");
}

#[tokio::test]
async fn imports_relative_sibling_and_subdirectory() {
    let entry_id = FileId::new();
    let lib_dir_id = FileId::new();
    let math_id = FileId::new();
    let consts_id = FileId::new();

    let snapshot = RedexSnapshot {
        entrypoint: entry_id,
        files: vec![
            RedexSnapshotFile {
                id: entry_id,
                parent_id: None,
                name: "index.js".to_string(),
                content: Some(
                    br#"
                        import { doubleBase } from "./lib/math.js";
                        log.info(`result=${doubleBase()}`);
                        export const name = "multi-file";
                    "#
                    .to_vec(),
                ),
            },
            RedexSnapshotFile {
                id: lib_dir_id,
                parent_id: None,
                name: "lib".to_string(),
                content: None,
            },
            RedexSnapshotFile {
                id: math_id,
                parent_id: Some(lib_dir_id),
                name: "math.js".to_string(),
                content: Some(
                    br#"
                        import { BASE } from "../constants.js";
                        export function doubleBase() { return BASE * 2; }
                    "#
                    .to_vec(),
                ),
            },
            RedexSnapshotFile {
                id: consts_id,
                parent_id: None,
                name: "constants.js".to_string(),
                content: Some(b"export const BASE = 21;".to_vec()),
            },
        ],
    };

    let (logs, _) = run_snapshot(snapshot, EvalInput::Extraction).await.unwrap();
    assert_eq!(logs, ["result=42"]);
}

#[tokio::test]
async fn imports_hierarchical_file_children() {
    let entry_id = FileId::new();
    let foo_id = FileId::new();
    let bar_id = FileId::new();
    let shared_id = FileId::new();

    let snapshot = RedexSnapshot {
        entrypoint: entry_id,
        files: vec![
            RedexSnapshotFile {
                id: entry_id,
                parent_id: None,
                name: "index.js".to_string(),
                content: Some(
                    br#"
                        import { msg } from "./index.js/foo.js";
                        log.info(msg);
                        export const name = "nested-children";
                    "#
                    .to_vec(),
                ),
            },
            RedexSnapshotFile {
                id: foo_id,
                parent_id: Some(entry_id),
                name: "foo.js".to_string(),
                content: Some(
                    br#"
                        import { suffix } from "./bar.js";
                        import { prefix } from "../shared.js";
                        export const msg = `${prefix}:${suffix}`;
                    "#
                    .to_vec(),
                ),
            },
            RedexSnapshotFile {
                id: bar_id,
                parent_id: Some(entry_id),
                name: "bar.js".to_string(),
                content: Some(b"export const suffix = 'child';".to_vec()),
            },
            RedexSnapshotFile {
                id: shared_id,
                parent_id: None,
                name: "shared.js".to_string(),
                content: Some(b"export const prefix = 'root';".to_vec()),
            },
        ],
    };

    let (logs, _) = run_snapshot(snapshot, EvalInput::Extraction).await.unwrap();
    assert_eq!(logs, ["root:child"]);
}

#[tokio::test]
async fn rejects_path_escape_above_root() {
    let snapshot = RedexSnapshot::single_file(
        "index.js",
        br#"
            import { x } from "../escape.js";
            log.info(String(x));
        "#,
    );

    assert!(run_snapshot(snapshot, EvalInput::Extraction).await.is_err());
}

#[tokio::test]
async fn requires_exact_filename() {
    let entry_id = FileId::new();
    let helper_id = FileId::new();

    let snapshot = RedexSnapshot {
        entrypoint: entry_id,
        files: vec![
            RedexSnapshotFile {
                id: entry_id,
                parent_id: None,
                name: "index.js".to_string(),
                content: Some(b"import { x } from './helper'; log.info(String(x));".to_vec()),
            },
            RedexSnapshotFile {
                id: helper_id,
                parent_id: None,
                name: "helper.js".to_string(),
                content: Some(b"export const x = 1;".to_vec()),
            },
        ],
    };

    assert!(run_snapshot(snapshot, EvalInput::Extraction).await.is_err());
}

#[tokio::test]
async fn rejects_redex_scheme_import() {
    let snapshot = RedexSnapshot::single_file(
        "index.js",
        br#"
            import { foo } from "redex:00000000-0000-0000-0000-000000000000";
            log.info(String(foo));
        "#,
    );

    assert!(run_snapshot(snapshot, EvalInput::Extraction).await.is_err());
}

#[tokio::test]
async fn rejects_binary_module_import() {
    let entry_id = FileId::new();
    let bin_id = FileId::new();

    let snapshot = RedexSnapshot {
        entrypoint: entry_id,
        files: vec![
            RedexSnapshotFile {
                id: entry_id,
                parent_id: None,
                name: "index.js".to_string(),
                content: Some(b"import './asset.bin';".to_vec()),
            },
            RedexSnapshotFile {
                id: bin_id,
                parent_id: None,
                name: "asset.bin".to_string(),
                content: Some(vec![0xff, 0xfe, 0x00, 0x01]),
            },
        ],
    };

    assert!(run_snapshot(snapshot, EvalInput::Extraction).await.is_err());
}

#[tokio::test]
async fn supports_circular_esm_imports() {
    let entry_id = FileId::new();
    let b_id = FileId::new();

    let snapshot = RedexSnapshot {
        entrypoint: entry_id,
        files: vec![
            RedexSnapshotFile {
                id: entry_id,
                parent_id: None,
                name: "a.js".to_string(),
                content: Some(
                    br#"
                        import { getFromB } from "./b.js";
                        export const A_VAL = "hello";
                        log.info(getFromB());
                        export const name = "circular";
                    "#
                    .to_vec(),
                ),
            },
            RedexSnapshotFile {
                id: b_id,
                parent_id: None,
                name: "b.js".to_string(),
                content: Some(
                    br#"
                        import { A_VAL } from "./a.js";
                        export function getFromB() { return `from-b:${A_VAL}`; }
                    "#
                    .to_vec(),
                ),
            },
        ],
    };

    let (logs, _) = run_snapshot(snapshot, EvalInput::Extraction).await.unwrap();
    assert_eq!(logs, ["from-b:hello"]);
}

#[tokio::test]
async fn caches_and_unloads_by_deploy_id() {
    let engine = Engine::new(Limits::strict()).unwrap();
    let redex_id = RedexId::new();
    let deploy_id = DeployId::new();

    let snap_v1 = RedexSnapshot::single_file("index.js", b"export const name = 'v1';");
    let snap_v2 = RedexSnapshot::single_file("index.js", b"export const name = 'v2';");

    let exec1 = engine.load_js(redex_id, deploy_id, snap_v1).await.unwrap();
    let ext1 = exec1
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap()
        .done()
        .await
        .unwrap();
    assert_eq!(ext1.metadata.name, "v1");

    // Same deploy_id hits cache and returns v1 even if different snapshot passed
    let exec_cached = engine
        .load_js(redex_id, deploy_id, snap_v2.clone())
        .await
        .unwrap();
    let ext_cached = exec_cached
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap()
        .done()
        .await
        .unwrap();
    assert_eq!(ext_cached.metadata.name, "v1");

    // After unloading deploy, reload compiles v2
    engine.unload_deploy(deploy_id);
    let exec2 = engine.load_js(redex_id, deploy_id, snap_v2).await.unwrap();
    let ext2 = exec2
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap()
        .done()
        .await
        .unwrap();
    assert_eq!(ext2.metadata.name, "v2");

    // Unload by redex_id also clears cache
    engine.unload_redex(redex_id);
}

#[tokio::test]
async fn poll_reports_lag_without_losing_terminal_status() {
    let engine = Engine::new(Limits::strict()).unwrap();
    let snap = RedexSnapshot::single_file(
        "index.js",
        br#"
            export const name = "noisy";
            for (let i = 0; i < 1500; i++) {
                log.info("line " + i);
            }
        "#,
    );
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snap)
        .await
        .unwrap();
    let mut handle = exec
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap();

    // Let execution finish before polling so the 1024-slot broadcast channel overflows
    let extracted = handle.done().await.unwrap();
    assert_eq!(extracted.metadata.name, "noisy");

    let mut saw_lag = false;
    let mut saw_exited = false;
    loop {
        match handle.poll().await {
            Ok(ev) => {
                if matches!(&*ev, ExecutionEvent::Status(EvalStatus::Exited)) {
                    saw_exited = true;
                    break;
                }
            }
            Err(crate::Error::BroadcastLagged(skipped)) => {
                assert!(skipped > 0);
                saw_lag = true;
            }
            Err(_) => break,
        }
    }

    assert!(
        saw_lag,
        "expected BroadcastLagged after overflowing channel"
    );
    assert!(saw_exited, "expected terminal Exited status after lag");
}

#[tokio::test]
async fn stop_emits_stopped_status_instead_of_crashed() {
    let engine = Engine::new(Limits::strict()).unwrap();
    let snap = RedexSnapshot::single_file(
        "index.js",
        br#"
            while (true) {}
        "#,
    );
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snap)
        .await
        .unwrap();
    let mut handle = exec
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap();

    handle.stop();

    let mut statuses = Vec::new();
    loop {
        match handle.poll().await {
            Ok(ev) => {
                if let ExecutionEvent::Status(status) = &*ev {
                    statuses.push(status.clone());
                    if status.is_terminal() {
                        break;
                    }
                }
            }
            Err(crate::Error::BroadcastLagged(_)) => continue,
            Err(_) => break,
        }
    }

    assert!(
        statuses.iter().any(|s| matches!(s, EvalStatus::Stopped)),
        "expected Stopped status, got {statuses:?}"
    );
    assert!(
        !statuses.iter().any(|s| matches!(s, EvalStatus::Crashed)),
        "must not emit Crashed after stop(), got {statuses:?}"
    );
}
