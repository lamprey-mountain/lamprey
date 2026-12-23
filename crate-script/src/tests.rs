use std::time::Duration;

use bytes::Bytes;
use common::{
    v1::types::redex::{EvalInput, EvalOutcome},
    v2::types::{DeployId, EvalId, FileId, RedexId, UserId},
};

use crate::{
    Engine, Error, Limits, RedexSnapshot, RedexSnapshotFile, Result, engine::ExecutionEvent,
};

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
            ExecutionEvent::Finished(_) => break,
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
async fn returning_an_imported_file_does_not_buffer_it_on_the_js_heap() {
    // The host has the snapshot. Neither a partial read nor handing it back to
    // HTTP should need another file-sized allocation inside QuickJS.
    let size = Limits::strict().max_memory + 17;
    let mut snapshot = RedexSnapshot::single_file(
        "index.js",
        br#"
            import image from "./image.bin" with { type: "file" };
            export default { name: "file response" };
            export function register(ctl) {
                ctl.onHttp().id("http").run(async (req) => {
                    const reader = image.stream().getReader();
                    const { value } = await reader.read();
                    log.info(String(value.length));
                    value[0] = 0;
                    await reader.cancel();

                    // Reading the whole file incrementally must also fit. Check
                    // the final partial chunk and independence from the first read.
                    let total = 0;
                    for await (const chunk of image.stream()) {
                        if (chunk[0] !== 42) throw Error("unexpected bytes");
                        total += chunk.byteLength;
                    }
                    if (total !== image.size) throw Error("truncated file");
                    return new Response(image, { headers: { "x-asset": image.name } });
                });
            }
        "#
        .to_vec(),
    );
    snapshot.files.push(RedexSnapshotFile {
        id: FileId::new(),
        parent_id: None,
        name: "image.bin".into(),
        content: Some(vec![42; size]),
    });
    let input = EvalInput::Http {
        request: http::Request::new(Bytes::new()),
    };
    let (logs, response) = run_snapshot(snapshot, input).await.unwrap();
    assert_eq!(logs, ["65536"]);
    let response = response.unwrap();
    assert_eq!(response.headers()["x-asset"], "image.bin");
    assert_eq!(response.body().len(), size);
    assert!(response.body().iter().all(|&b| b == 42));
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
                if matches!(&*ev, ExecutionEvent::Finished(EvalOutcome::Succeeded)) {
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

    let mut outcomes = Vec::new();
    loop {
        match handle.poll().await {
            Ok(ev) => {
                if let ExecutionEvent::Finished(outcome) = &*ev {
                    outcomes.push(*outcome);
                    break;
                }
            }
            Err(Error::BroadcastLagged(_)) => continue,
            Err(_) => break,
        }
    }

    assert_eq!(outcomes, vec![EvalOutcome::Killed]);
    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Killed);
}

#[cfg(feature = "wasm")]
#[tokio::test]
async fn wasm_stop_cancels_active_eval_without_panicking() {
    use common::v1::types::UserId;

    let wat = r#"
        (component
            (import "lamprey:scripting/types@0.1.0" (instance $types
                (type $script-input-kind' (variant (case "trigger") (case "http")))
                (export "script-input-kind" (type $script-input-kind (eq $script-input-kind')))
                (type $script-input' (record
                    (field "id" string)
                    (field "label" string)
                    (field "kind" $script-input-kind)
                ))
                (export "script-input" (type $script-input (eq $script-input')))
                (type $script-metadata' (record
                    (field "name" string)
                    (field "description" (option string))
                    (field "version" (option string))
                    (field "license" (option string))
                    (field "authors" (list string))
                    (field "inputs" (list $script-input))
                ))
                (export "script-metadata" (type (eq $script-metadata')))
            ))
            (import "lamprey:scripting/network@0.1.0" (instance $network
                (type $http-request' (record
                    (field "method" string)
                    (field "url" string)
                    (field "headers" (list (tuple string string)))
                    (field "body" (option (list u8)))
                ))
                (export "http-request" (type (eq $http-request')))
                (type $http-response' (record
                    (field "status" u16)
                    (field "headers" (list (tuple string string)))
                    (field "body" (option (list u8)))
                ))
                (export "http-response" (type (eq $http-response')))
            ))
            (alias export $types "script-metadata" (type $script-metadata))
            (alias export $network "http-request" (type $http-request))
            (alias export $network "http-response" (type $http-response))
            (import "script-metadata" (type $script-metadata-use (eq $script-metadata)))
            (import "http-request" (type $http-request-use (eq $http-request)))
            (import "http-response" (type $http-response-use (eq $http-response)))

            (core module $m
                (memory (export "memory") 1)
                (data (i32.const 64) "looper")
                (func (export "realloc") (param i32 i32 i32 i32) (result i32)
                    (i32.const 128)
                )
                (func (export "get-metadata") (result i32)
                    (i32.store (i32.const 0) (i32.const 64))
                    (i32.store (i32.const 4) (i32.const 6))
                    (i32.const 0)
                )
                (func (export "handle-http") (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)
                    unreachable
                )
                (func (export "handle-trigger") (param i32 i32)
                    (loop $inf
                        (br $inf)
                    )
                )
            )
            (core instance $i (instantiate $m))
            (alias core export $i "memory" (core memory $mem))
            (alias core export $i "realloc" (core func $realloc))
            (alias core export $i "get-metadata" (core func $core-get-metadata))
            (alias core export $i "handle-http" (core func $core-handle-http))
            (alias core export $i "handle-trigger" (core func $core-handle-trigger))
            (func $get-metadata (result $script-metadata-use)
                (canon lift (core func $core-get-metadata) (memory $mem))
            )
            (func $handle-http (param "id" string) (param "req" $http-request-use) (result $http-response-use)
                (canon lift (core func $core-handle-http) (memory $mem) (realloc $realloc))
            )
            (func $handle-trigger (param "id" string)
                (canon lift (core func $core-handle-trigger) (memory $mem) (realloc $realloc))
            )
            (export "get-metadata" (func $get-metadata))
            (export "handle-http" (func $handle-http))
            (export "handle-trigger" (func $handle-trigger))
        )
    "#;

    let engine = Engine::new(Limits::strict()).unwrap();
    let snap = RedexSnapshot::single_file("index.wasm", wat.as_bytes());
    let exec = engine
        .load_wasm(RedexId::new(), DeployId::new(), snap)
        .await
        .unwrap();
    let mut handle = exec
        .spawn(
            EvalInput::Manual {
                id: "spin".to_string(),
                user_id: UserId::new(),
            },
            EvalId::new(),
        )
        .await
        .unwrap();

    // Wait for get-metadata to complete so execution is actively inside handle-trigger's loop
    let extracted = tokio::time::timeout(Duration::from_secs(2), handle.done())
        .await
        .expect("timed out waiting for wasm metadata")
        .unwrap();
    assert_eq!(extracted.metadata.name, "looper");

    handle.stop();

    let outcomes = tokio::time::timeout(Duration::from_secs(2), async {
        let mut out = Vec::new();
        loop {
            match handle.poll().await {
                Ok(ev) => {
                    if let ExecutionEvent::Finished(outcome) = &*ev {
                        out.push(*outcome);
                        break;
                    }
                }
                Err(Error::BroadcastLagged(_)) => continue,
                Err(_) => break,
            }
        }
        out
    })
    .await
    .expect("timed out waiting for Killed outcome after WasmHandle::stop()");

    assert_eq!(outcomes, vec![EvalOutcome::Killed]);
    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Killed);
}

#[tokio::test]
async fn js_wall_timeout_emits_timeout_outcome() {
    let limits = Limits {
        max_memory: 8 * 1024 * 1024,
        max_cpu_wall: Duration::from_millis(80),
        max_cpu_process: Duration::from_secs(5),
    };
    let engine = Engine::new(limits).unwrap();
    let script = r#"
        export default { name: "timeout-wall" };

        export function register(ctl) {
            ctl.onTrigger().id("hang").run(async () => {
                while (true) {
                    await Promise.resolve();
                }
            });
        }
    "#;
    let exec = engine
        .load_js(
            RedexId::new(),
            DeployId::new(),
            RedexSnapshot::single_file("index.js", script),
        )
        .await
        .unwrap();

    let mut handle = exec
        .spawn(
            EvalInput::Manual {
                id: "hang".to_string(),
                user_id: UserId::new(),
            },
            EvalId::new(),
        )
        .await
        .unwrap();

    let mut saw_started = false;
    let mut final_outcome = None;
    loop {
        match handle.poll().await {
            Ok(ev) => match &*ev {
                ExecutionEvent::Started => saw_started = true,
                ExecutionEvent::Finished(outcome) => {
                    final_outcome = Some(*outcome);
                    break;
                }
                _ => {}
            },
            Err(Error::BroadcastLagged(_)) => continue,
            Err(_) => break,
        }
    }

    assert!(saw_started, "expected Started event before Timeout");
    assert_eq!(final_outcome, Some(EvalOutcome::Timeout));
    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Timeout);
    assert!(matches!(handle.done().await, Err(Error::Timeout)));
}

#[tokio::test]
async fn js_cpu_interrupt_emits_timeout_outcome() {
    let limits = Limits {
        max_memory: 8 * 1024 * 1024,
        max_cpu_wall: Duration::from_secs(5),
        max_cpu_process: Duration::from_millis(60),
    };
    let engine = Engine::new(limits).unwrap();
    let script = r#"
        export default { name: "timeout-spin" };

        export function register(ctl) {
            ctl.onTrigger().id("spin").run(() => {
                while (true) {}
            });
        }
    "#;
    let exec = engine
        .load_js(
            RedexId::new(),
            DeployId::new(),
            RedexSnapshot::single_file("index.js", script),
        )
        .await
        .unwrap();

    let mut handle = exec
        .spawn(
            EvalInput::Manual {
                id: "spin".to_string(),
                user_id: UserId::new(),
            },
            EvalId::new(),
        )
        .await
        .unwrap();

    let mut final_outcome = None;
    loop {
        match handle.poll().await {
            Ok(ev) => {
                if let ExecutionEvent::Finished(outcome) = &*ev {
                    final_outcome = Some(*outcome);
                    break;
                }
            }
            Err(Error::BroadcastLagged(_)) => continue,
            Err(_) => break,
        }
    }

    assert_eq!(final_outcome, Some(EvalOutcome::Timeout));
    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Timeout);
    assert!(
        matches!(handle.done().await, Err(Error::Timeout)),
        "expected Error::Timeout from done() on CPU interrupt"
    );
}

#[tokio::test]
async fn js_extraction_cpu_interrupt_done_returns_timeout() {
    let limits = Limits {
        max_memory: 8 * 1024 * 1024,
        max_cpu_wall: Duration::from_secs(5),
        max_cpu_process: Duration::from_millis(60),
    };
    let engine = Engine::new(limits).unwrap();
    let script = r#"
        while (true) {}
        export default { name: "timeout-extract" };
    "#;
    let exec = engine
        .load_js(
            RedexId::new(),
            DeployId::new(),
            RedexSnapshot::single_file("index.js", script),
        )
        .await
        .unwrap();

    let handle = exec
        .spawn(EvalInput::Extraction, EvalId::new())
        .await
        .unwrap();

    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Timeout);
    assert!(
        matches!(handle.done().await, Err(Error::Timeout)),
        "expected Error::Timeout from done() on extraction CPU interrupt"
    );
}

#[tokio::test]
async fn js_sync_log_burst_preserves_started_event() {
    let engine = Engine::new(Limits::strict()).unwrap();
    let script = r#"
        export default { name: "burst-logger" };

        export function register(ctl) {
            ctl.onTrigger().id("burst").run(() => {
                for (let i = 0; i < 1500; i++) {
                    log.info("burst-" + i);
                }
            });
        }
    "#;
    let exec = engine
        .load_js(
            RedexId::new(),
            DeployId::new(),
            RedexSnapshot::single_file("index.js", script),
        )
        .await
        .unwrap();

    let mut handle = exec
        .spawn(
            EvalInput::Manual {
                id: "burst".to_string(),
                user_id: UserId::new(),
            },
            EvalId::new(),
        )
        .await
        .unwrap();

    // wait until the eval finishes before polling so all 1500 logs are buffered
    assert_eq!(handle.terminated().await.unwrap(), EvalOutcome::Succeeded);

    let mut saw_started = false;
    let mut saw_lagged = false;
    let mut log_count = 0usize;
    let mut final_outcome = None;
    loop {
        match handle.poll().await {
            Ok(ev) => match &*ev {
                ExecutionEvent::Started => saw_started = true,
                ExecutionEvent::Log(_) => log_count += 1,
                ExecutionEvent::Finished(outcome) => {
                    final_outcome = Some(*outcome);
                    break;
                }
                _ => {}
            },
            Err(Error::BroadcastLagged(_)) => saw_lagged = true,
            Err(_) => break,
        }
    }

    assert!(
        saw_lagged,
        "expected log broadcast channel to lag under 1500-line burst"
    );
    assert!(
        saw_started,
        "Started lifecycle event must never be evicted by log bursts"
    );
    assert_eq!(final_outcome, Some(EvalOutcome::Succeeded));
    assert!(
        log_count > 0,
        "expected buffered tail logs to be drained before Finished"
    );
}

#[tokio::test]
async fn http_globals_are_the_module_constructors() {
    let (logs, _) = run(
        r#"
            import * as http from "lamprey:http";
            export const name = "http";
            export function register() {}
            for (const cls of [Headers, Request, Response, FormData]) {
                if (typeof cls !== "function" || cls !== http[cls.name]) throw Error(cls.name);
            }
            log.info("same");
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(logs, ["same"]);
}

#[tokio::test]
async fn form_data_preserves_files_and_replaces_duplicate_fields_in_place() {
    let (logs, _) = run(
        r#"
            export const name = "files";
            export function register() {}
            const data = new FormData();
            const file = new File(["ok"], "orig", { type: "text/plain", lastModified: 12 });
            data.append("a", file);
            data.append("b", new Blob(["hi"]));
            data.append("a", 42);
            log.info([data.get("a") === file, data.getAll("a")[1], data.get("b").name].join());
            data.set("a", file, "renamed");
            const f = data.get("a");
            log.info([[...data.keys()].join(), f.name, f.lastModified, f.type, await f.text()].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(logs, ["true,42,blob", "a,b,renamed,12,text/plain,ok"]);
}

#[tokio::test]
async fn base64_uses_binary_strings_even_without_crypto() {
    let (logs, _) = run(
        r#"
            export const name = "binary";
            export function register() {}
            log.info(btoa("\x00\xff") + " " + atob(" /x\n").charCodeAt(0));
            for (const f of [() => atob("YQ="), () => btoa("\u0100")]) {
                try { f(); } catch (e) { log.info(e.name); }
            }
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        ["AP8= 255", "InvalidCharacterError", "InvalidCharacterError"]
    );
}

#[tokio::test]
async fn search_params_stay_live_across_url_and_query_assignment() {
    let (logs, _) = run(
        r#"
            export const name = "url";
            export function register() {}
            const u = new URL("https://example.org/?b=1&a=a+b&b=2#ok");
            const p = u.searchParams;
            p.sort();
            p.append("c", "~=");
            log.info(u.href);
            u.search = "?b=1&b=2";
            log.info([...p.values()].join());
            u.href = "https://example.org/?z=%2B";
            log.info([u.searchParams === p, p.get("z"), new URLSearchParams({ q: " " })].join());
            p.delete("z", "+");
            log.info(u.href);
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "https://example.org/?a=a+b&b=1&b=2&c=%7E%3D#ok",
            "1,2",
            "true,+,q=+",
            "https://example.org/"
        ]
    );
}

#[tokio::test]
async fn url_components_keep_their_own_case_and_brand_rules() {
    let (logs, _) = run(
        r#"
            export const name = "url components";
            export function register() {}
            const get = Object.getOwnPropertyDescriptor(URL.prototype, "searchParams").get;
            for (const bad of [{}, Object.create(URL.prototype)]) {
                try { get.call(bad); } catch (e) { log.info(e.name); }
            }
            const keys = ["username", "password", "pathname", "search", "hash"];
            log.info(keys.map((key) => {
                const p = new URLPattern({ [key]: "Abc" }, { ignoreCase: true });
                return p.test({ [key]: "abc" });
            }).join());
            const p = new URLPattern({ pathname: "/:__proto__" });
            const g = p.exec({ pathname: "/ok" }).pathname.groups;
            log.info([Object.getPrototypeOf(g) === Object.prototype, g.__proto__].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "TypeError",
            "TypeError",
            "false,false,true,true,true",
            "true,ok"
        ]
    );
}

#[tokio::test]
async fn url_patterns_parse_relative_patterns_and_capture_groups() {
    let (logs, _) = run(
        r#"
            export const name = "pattern";
            export function register() {}
            const base = "https://example.org/";
            const p = new URLPattern("/files/:id", base, { ignoreCase: true });
            const m = p.exec("/FILES/hello", base);
            log.info([m.inputs[1], m.pathname.groups.id, p.test("/x", base), p.hostname].join());
            const digits = new URLPattern({ pathname: "/:id([0-9]+)" });
            log.info([digits.test({ pathname: "/12" }), digits.exec("bad") === null, digits.hasRegExpGroups].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "https://example.org/,hello,false,example.org",
            "true,true,true"
        ]
    );
}

#[tokio::test]
async fn http_bodies_track_direct_reads_and_clone_independent_bytes() {
    let (logs, response) = run(
        r#"
            export const name = "http body";
            export function register(ctl) {
                ctl.onHttp().id("http").run(async (req) => {
                    const copy = req.clone();
                    const reader = req.body.getReader();
                    log.info([req.bodyUsed, req.body.locked].join());
                    (await reader.read()).value[0] = 0;
                    reader.releaseLock();
                    log.info([req.bodyUsed, copy.bodyUsed].join());
                    try { await req.text(); } catch (e) { log.info(e.name); }
                    const response = new Response(copy.body, { status: 201, headers: [["X-Test", "1"]] });
                    response.headers.append("x-test", " 2 ");
                    response.headers.append("set-cookie", "a=b");
                    response.headers.append("set-cookie", "c=d");
                    return response;
                });
            }
        "#,
        EvalInput::Http {
            request: http::Request::post("/").body(Bytes::from_static(b"ok")).unwrap(),
        },
    ).await;
    assert_eq!(logs, ["false,true", "true,false", "TypeError"]);
    let response = response.unwrap();
    assert_eq!(response.headers()["x-test"], "1, 2");
    assert_eq!(response.headers().get_all("set-cookie").iter().count(), 2);
    assert_eq!(response.body().as_ref(), b"ok");
}

#[tokio::test]
async fn transferred_request_bodies_forward_errors_cancel_and_detach_null_signal() {
    let (logs, _) = run(
        r#"
            export const name = "transfer";
            export function register() {}
            const url = "https://example.org";
            const post = (body) => new Request(url, { method: "POST", body });
            const failed = post(new ReadableStream({
                pull(c) { c.error(new Error("source failed")); },
            }));
            try { await new Request(failed).text(); } catch (e) { log.info(e.message); }
            const pending = post(new ReadableStream({ cancel(r) { log.info(r); } }));
            await new Request(pending).body.cancel("stopped");
            log.info([pending.bodyUsed, pending.body.locked, failed.body.locked].join());
            const abort = new AbortController();
            abort.abort();
            const q = new Request(url, { signal: abort.signal });
            log.info([new Request(q).signal.aborted, new Request(q, { signal: null }).signal.aborted].join());
            const src = post("abc");
            try { new Request(src, { method: "GET", body: null }); } catch (e) { log.info(e.name); }
            const moved = new Request(src, { body: null });
            log.info([src.bodyUsed, await moved.text()].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "source failed",
            "stopped",
            "true,false,false",
            "true,false",
            "TypeError",
            "true,abc"
        ]
    );
}

#[tokio::test]
async fn form_parameters_preserve_backslashes_and_decode_fields_independently() {
    let (logs, _) = run(
        r#"
            export const name = "form fields";
            export function register() {}
            const f = new FormData();
            f.append("a\\", new File(["ok"], "b\\"));
            f.append("b", new File([], "C:\\tmp\\a.bin"));
            f.append("s", "\ufeffone");
            f.append("s", "\ufefftwo");
            const form = await new Response(f).formData();
            log.info([form.get("a\\").name, form.get("b").name, ...form.getAll("s")].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(logs, [r"b\,C:\tmp\a.bin,one,two"]);
}

#[tokio::test]
async fn http_form_readers_preserve_binary_file_payloads_and_repeated_values() {
    let (logs, _) = run(
        r#"
            export const name = "form";
            export function register() {}
            const data = new FormData();
            data.append("f", "first");
            data.append("f", new File([new Uint8Array([0,255,1])], "雪.bin", { type: "a/b" }));
            const req = new Request("https://example.org", { method: "POST", body: data });
            const [text, file] = (await req.formData()).getAll("f");
            log.info([text, file.name, file.type, ...await file.bytes()].join());
            const encoded = new Response(new URLSearchParams("q=one+two&q=three"));
            log.info((await encoded.formData()).getAll("q").join());
            const blob = await Response.json({ a: true }).blob();
            log.info([blob.type, await blob.text()].join());
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "first,雪.bin,a/b,0,255,1",
            "one two,three",
            "application/json,{\"a\":true}"
        ]
    );
}

#[tokio::test]
async fn http_native_types_expose_iterators_body_readers_and_metadata() {
    let (logs, _) = run(
        r#"
            export const name = "http surface";
            export function register() {}
            for (const fields of [new Headers(), new FormData()]) {
                fields.append("x", "one");
                fields.append("y", "two");
                const pairs = [];
                fields.forEach((v, k, obj) => { if (obj === fields) pairs.push(k, v); });
                log.info([[...fields.keys()], [...fields.values()], pairs].join("/"));
            }
            const url = "https://example.org/";
            const req = new Request(url, { method: "post", redirect: "manual", body: "42" });
            const res = new Response("42", { statusText: "Fine" });
            log.info([req.method, new Request(req.clone()).redirect, res.clone().statusText].join());
            log.info([new Request(url).redirect, new Request(url, { method: "CuStOm" }).method].join());
            for (const init of [{ method: "Trace" }, { method: "a b" }, { redirect: "invalid" }]) {
                try { new Request(url, init); } catch (e) { log.info(e.name); }
            }
            for (const obj of [req, res]) {
                for (const key of ["text", "json", "bytes", "blob", "arrayBuffer", "formData"]) {
                    if (typeof obj[key] !== "function") throw Error(key);
                }
                log.info([obj.bodyUsed, await obj.json(), obj.bodyUsed].join());
            }
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(
        logs,
        [
            "x,y/one,two/x,one,y,two",
            "x,y/one,two/x,one,y,two",
            "POST,manual,Fine",
            "follow,CuStOm",
            "TypeError",
            "TypeError",
            "TypeError",
            "false,42,true",
            "false,42,true"
        ]
    );
}

#[tokio::test]
async fn malformed_forms_reject_after_consuming_the_body() {
    let (logs, _) = run(
        r#"
            export const name = "malformed forms";
            export function register() {}
            for (const type of ["text/plain", "multipart/form-data", "multipart/form-data; boundary=x"]) {
                const res = new Response("broken", { headers: { "content-type": type } });
                try { await res.formData(); } catch (e) { log.info([e.name, res.bodyUsed].join()); }
            }
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(logs, ["TypeError,true"; 3]);
}

#[tokio::test]
async fn multipart_encoder_snapshots_fields_and_escapes_only_header_parameters() {
    let (logs, _) = run(
        r#"
            export const name = "multipart encoding";
            export function register() {}
            const f = new FormData();
            f.append('a\r\nb\rc\n"', 'snow 雪\r\nx\ry\n"');
            f.append('image', new File(['a\nb'], 'b\rc\n".bin'));
            f.append('tail', 'end');
            const r = new Response(f);
            f.set('tail', 'mutated');
            const type = r.headers.get('content-type');
            const mark = '--' + type.split('boundary=')[1];
            const expected = [mark, 'Content-Disposition: form-data; name="a%0D%0Ab%0D%0Ac%0D%0A%22"',
                '', 'snow 雪', 'x', 'y', '"', mark,
                'Content-Disposition: form-data; name="image"; filename="b%0Dc%0A%22.bin"',
                'Content-Type: application/octet-stream', '', 'a\nb', mark,
                'Content-Disposition: form-data; name="tail"', '', 'end', mark + '--', ''].join('\r\n');
            log.info(String(await r.text() === expected));
            const empty = new Response(new FormData());
            const boundary = empty.headers.get('content-type').split('boundary=')[1];
            log.info(String(await empty.text() === `--${boundary}--\r\n`));
        "#,
        EvalInput::Extraction,
    )
    .await;
    assert_eq!(logs, ["true", "true"]);
}
