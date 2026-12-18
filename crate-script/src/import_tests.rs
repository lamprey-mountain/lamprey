use bytes::Bytes;
use common::{
    v1::types::redex::EvalInput,
    v2::types::{DeployId, EvalId, FileId, RedexId},
};

use crate::{
    Engine, Executor, Limits, RedexSnapshot, RedexSnapshotFile, Result, engine::ExecutionEvent,
};

async fn collect_run(
    exec: &dyn Executor,
    input: EvalInput,
) -> Result<(Vec<String>, Option<http::Response<Bytes>>)> {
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

async fn run_snapshot(
    snapshot: RedexSnapshot,
    input: EvalInput,
) -> Result<(Vec<String>, Option<http::Response<Bytes>>)> {
    let engine = Engine::new(Limits::strict()).unwrap();
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snapshot)
        .await?;
    collect_run(&*exec, input).await
}

fn snapshot_with_files(entry: &str, files: &[(&str, &[u8])]) -> RedexSnapshot {
    let mut dir_ids = std::collections::HashMap::<String, FileId>::new();
    let mut out = Vec::new();
    let mut entrypoint = None;

    for &(path, content) in files {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let mut parent_id = None;
        let mut prefix = String::new();
        for dir in &parts[..parts.len() - 1] {
            prefix.push('/');
            prefix.push_str(dir);
            let id = *dir_ids.entry(prefix.clone()).or_insert_with(|| {
                let id = FileId::new();
                out.push(RedexSnapshotFile {
                    id,
                    parent_id,
                    name: (*dir).to_string(),
                    content: None,
                });
                id
            });
            parent_id = Some(id);
        }
        let id = FileId::new();
        if path == entry {
            entrypoint = Some(id);
        }
        out.push(RedexSnapshotFile {
            id,
            parent_id,
            name: (*parts.last().unwrap()).to_string(),
            content: Some(content.to_vec()),
        });
    }

    RedexSnapshot {
        entrypoint: entrypoint.expect("entrypoint must be present in files"),
        files: out,
    }
}

#[tokio::test]
async fn same_json_file_as_text_json_and_file_both_orders() {
    let data = br#"{"hello":"world","n":7}"#;

    let snap_text_first = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import asText from "./data.json" with { type: "text" };
                    import asJson from "./data.json" with { type: "json" };
                    import asFile from "./data.json" with { type: "file" };
                    log.info(`text:${typeof asText}:${asText}`);
                    log.info(`json:${typeof asJson}:${asJson.hello}:${asJson.n}`);
                    log.info(`file:${asFile instanceof File}:${asFile.name}:${await asFile.text()}`);
                "#,
            ),
            ("data.json", data),
        ],
    );
    let (logs, _) = run_snapshot(snap_text_first, EvalInput::Extraction)
        .await
        .unwrap();
    assert_eq!(
        logs,
        [
            r#"text:string:{"hello":"world","n":7}"#,
            "json:object:world:7",
            r#"file:true:data.json:{"hello":"world","n":7}"#,
        ]
    );

    let snap_json_first = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import asJson from "./data.json" with { type: "json" };
                    import asText from "./data.json" with { type: "text" };
                    import asFile from "./data.json" with { type: "file" };
                    log.info(`json:${asJson.hello}:${asJson.n}`);
                    log.info(`text:${asText}`);
                    log.info(`file:${asFile.size}`);
                "#,
            ),
            ("data.json", data),
        ],
    );
    let (logs, _) = run_snapshot(snap_json_first, EvalInput::Extraction)
        .await
        .unwrap();
    assert_eq!(
        logs,
        ["json:world:7", r#"text:{"hello":"world","n":7}"#, "file:23",]
    );
}

#[tokio::test]
async fn path_normalization_and_object_identity_within_run_only() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import cfg1 from "./data.json" with { type: "json" };
                    import cfg2 from "./sub/../data.json" with { type: "json" };
                    import file1 from "./data.json" with { type: "file" };
                    import file2 from "./sub/../data.json" with { type: "file" };
                    import { subCfg, subFile } from "./sub/helper.js";

                    log.info(`json_same_norm=${cfg1 === cfg2}`);
                    log.info(`json_same_sub=${cfg1 === subCfg}`);
                    log.info(`file_same_norm=${file1 === file2}`);
                    log.info(`file_same_sub=${file1 === subFile}`);
                    log.info(`initial=${cfg1.count}`);
                    cfg1.count += 1;
                    log.info(`mutated=${subCfg.count}`);
                "#,
            ),
            (
                "sub/helper.js",
                br#"
                    import subCfg from "../data.json" with { type: "json" };
                    import subFile from "../data.json" with { type: "file" };
                    export { subCfg, subFile };
                "#,
            ),
            ("data.json", br#"{"count":10}"#),
        ],
    );

    let engine = Engine::new(Limits::strict()).unwrap();
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snap)
        .await
        .unwrap();

    let (logs1, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();
    let (logs2, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();

    let expected = [
        "json_same_norm=true",
        "json_same_sub=true",
        "file_same_norm=true",
        "file_same_sub=true",
        "initial=10",
        "mutated=11",
    ];
    assert_eq!(logs1, expected);
    // Run 2 must get a fresh JSON object without seeing run 1's mutation.
    assert_eq!(logs2, expected);
}

#[tokio::test]
async fn file_import_binary_roundtrip_and_metadata() {
    let binary = &[0u8, 255, 128];
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import bin from "./assets/nested/sample.bin" with { type: "file" };
                    import emptyFile from "./empty.bin" with { type: "file" };
                    import emptyText from "./empty.bin" with { type: "text" };
                    const bytes = Array.from(await bin.bytes());
                    const emptyBytes = Array.from(await emptyFile.bytes());
                    log.info(`isFile=${bin instanceof File},isBlob=${bin instanceof Blob}`);
                    log.info(`name=${bin.name},size=${bin.size},type=${JSON.stringify(bin.type)},lm=${bin.lastModified}`);
                    log.info(`bytes=${bytes.join(",")}`);
                    log.info(`emptyFile=${emptyFile.size}:${emptyBytes.length}`);
                    log.info(`emptyText=${typeof emptyText}:${emptyText.length}`);
                "#,
            ),
            ("assets/nested/sample.bin", binary),
            ("empty.bin", b""),
        ],
    );

    let (logs, _) = run_snapshot(snap, EvalInput::Extraction).await.unwrap();
    assert_eq!(
        logs,
        [
            "isFile=true,isBlob=true",
            r#"name=sample.bin,size=3,type="",lm=0"#,
            "bytes=0,255,128",
            "emptyFile=0:0",
            "emptyText=string:0",
        ]
    );
}

#[tokio::test]
async fn binary_file_fails_as_text_and_json() {
    let binary = &[0u8, 255, 128];

    let snap_text = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"import raw from "./raw.bin" with { type: "text" }; log.info(raw);"#,
            ),
            ("raw.bin", binary),
        ],
    );
    assert!(
        run_snapshot(snap_text, EvalInput::Extraction)
            .await
            .is_err()
    );

    let snap_json = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"import parsed from "./raw.bin" with { type: "json" }; log.info(String(parsed));"#,
            ),
            ("raw.bin", binary),
        ],
    );
    assert!(
        run_snapshot(snap_json, EvalInput::Extraction)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn json_roots_proto_semantics_malformed_and_no_named_exports() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import jNull from "./null.json" with { type: "json" };
                    import jArr from "./arr.json" with { type: "json" };
                    import jNum from "./num.json" with { type: "json" };
                    import jProto from "./proto.json" with { type: "json" };
                    log.info(`null=${jNull === null}`);
                    log.info(`arr=${Array.isArray(jArr)}:${jArr.join("|")}`);
                    log.info(`num=${typeof jNum}:${jNum}`);
                    log.info(`ownProto=${Object.prototype.hasOwnProperty.call(jProto, "__proto__")}`);
                    log.info(`protoVal=${jProto["__proto__"].polluted}`);
                    log.info(`protoChain=${Object.getPrototypeOf(jProto) === Object.prototype}`);
                    log.info(`noPollute=${({}).polluted === undefined}`);
                "#,
            ),
            ("null.json", b"null"),
            ("arr.json", br#"[1,"two",false]"#),
            ("num.json", b"42.5"),
            ("proto.json", br#"{"__proto__":{"polluted":1},"x":2}"#),
        ],
    );
    let (logs, _) = run_snapshot(snap, EvalInput::Extraction).await.unwrap();
    assert_eq!(
        logs,
        [
            "null=true",
            "arr=true:1|two|false",
            "num=number:42.5",
            "ownProto=true",
            "protoVal=1",
            "protoChain=true",
            "noPollute=true",
        ]
    );

    // Malformed JSON fails with asset path context
    let snap_bad = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"import bad from "./broken.json" with { type: "json" }; log.info(String(bad));"#,
            ),
            ("broken.json", b"{not valid json"),
        ],
    );
    let err = run_snapshot(snap_bad, EvalInput::Extraction)
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("/broken.json"),
        "expected malformed JSON error to include asset path, got: {msg}"
    );

    // Named exports are not exposed on JSON modules
    let snap_named = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"import { a } from "./obj.json" with { type: "json" }; log.info(String(a));"#,
            ),
            ("obj.json", br#"{"a":1}"#),
        ],
    );
    assert!(
        run_snapshot(snap_named, EvalInput::Extraction)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn text_preserves_special_chars_crlf_nul_and_explicit_type_wins() {
    let tricky = b"  'single' \"double\" `backtick` ${1+1}\r\nline2\0end  ";
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import txt from "./tricky.txt" with { type: "text" };
                    import jsAsText from "./sideeffect.js" with { type: "text" };
                    import txtAsJson from "./payload.txt" with { type: "json" };
                    import colonText from "./a:b.txt" with { type: "text" };
                    import colonFile from "./a:b.txt" with { type: "file" };

                    const codes = Array.from(txt, (c) => c.charCodeAt(0));
                    log.info(`len=${txt.length}`);
                    log.info(`hasInterp=${txt.includes("${1+1}")}`);
                    log.info(`hasCrlf=${txt.includes("\r\n")}`);
                    log.info(`nulIdx=${codes.indexOf(0)}`);
                    log.info(`jsRaw=${jsAsText.trim()}`);
                    log.info(`txtJson=${txtAsJson.kind}`);
                    log.info(`colon=${colonText}:${colonFile.name}`);
                "#,
            ),
            ("tricky.txt", tricky),
            ("sideeffect.js", b"throw new Error('must not execute');"),
            ("payload.txt", br#"{"kind":"from-txt"}"#),
            ("a:b.txt", b"colon-ok"),
        ],
    );

    let (logs, _) = run_snapshot(snap, EvalInput::Extraction).await.unwrap();
    assert_eq!(
        logs,
        [
            format!("len={}", tricky.len()),
            "hasInterp=true".to_string(),
            "hasCrlf=true".to_string(),
            format!("nulIdx={}", tricky.iter().position(|&b| b == 0).unwrap()),
            "jsRaw=throw new Error('must not execute');".to_string(),
            "txtJson=from-txt".to_string(),
            "colon=colon-ok:a:b.txt".to_string(),
        ]
    );
}

#[tokio::test]
async fn response_preserves_binary_file_and_views() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                import { Response } from "lamprey:http";
                import file from "./raw.bin" with { type: "file" };
                export default { name: "binary-http" };
                export function register(ctl) {
                    ctl.onHttp().id("http").run(async () => {
                        const bytes = new Uint8Array([42, 0, 255, 43]);
                        const view = bytes.subarray(1, 3);
                        for (const body of [view, new DataView(bytes.buffer, 1, 2),
                            view.slice().buffer, new Blob([file])]) {
                            const blob = await new Response(body).blob();
                            if (String(await blob.bytes()) !== "0,255") throw Error("bad body");
                        }
                        return new Response(file);
                    });
                }
            "#,
            ),
            ("raw.bin", &[0, 255]),
        ],
    );
    let (_, response) = run_snapshot(
        snap,
        EvalInput::Http {
            request: http::Request::new(Bytes::new()),
        },
    )
    .await
    .unwrap();
    assert_eq!(response.unwrap().body().as_ref(), &[0, 255]);
}

#[tokio::test]
async fn nested_imports_builtins_and_bytecode_entrypoint_with_submodule_assets() {
    // Entrypoint itself has NO static import attributes (so it goes through bytecode),
    // while ./sub/page.js imports text/json/file assets statically and index.js uses lamprey:http.
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import { Response } from "lamprey:http";
                    import { render } from "./sub/page.js";

                    export default { name: "asset-http" };
                    export function register(ctl) {
                        ctl.onHttp().id("http").run(async () => {
                            return new Response(await render(), { status: 200 });
                        });
                    }
                "#,
            ),
            (
                "sub/page.js",
                br#"
                    import tpl from "./hello.html" with { type: "text" };
                    import cfg from "../config.json" with { type: "json" };
                    import raw from "./hello.html" with { type: "file" };
                    export async function render() {
                        return `${tpl.trim()}|${cfg.title}|${raw.name}:${raw.size}`;
                    }
                "#,
            ),
            ("sub/hello.html", b"<h1>hi</h1>\n"),
            ("config.json", br#"{"title":"Lamprey"}"#),
        ],
    );

    let (_, response) = run_snapshot(
        snap,
        EvalInput::Http {
            request: http::Request::builder()
                .method("GET")
                .uri("/")
                .body(Bytes::new())
                .unwrap(),
        },
    )
    .await
    .unwrap();

    let response = response.expect("http handler should respond");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.body().as_ref(),
        b"<h1>hi</h1>|Lamprey|hello.html:12"
    );
}

#[tokio::test]
async fn rejects_invalid_paths_attributes_builtins_and_internal_names() {
    let cases: &[(&str, &[(&str, &[u8])])] = &[
        // Missing asset path
        (
            "missing",
            &[(
                "index.js",
                br#"import x from "./nope.txt" with { type: "text" }; log.info(x);"#,
            )],
        ),
        // Above-root path
        (
            "above-root",
            &[
                (
                    "index.js",
                    br#"import x from "../escape.txt" with { type: "text" }; log.info(x);"#,
                ),
                ("escape.txt", b"should not resolve"),
            ],
        ),
        // Unsupported type value
        (
            "bad-type",
            &[
                (
                    "index.js",
                    br#"import x from "./a.css" with { type: "css" }; log.info(String(x));"#,
                ),
                ("a.css", b"body {}"),
            ],
        ),
        // Unknown attribute key
        (
            "unknown-key",
            &[
                (
                    "index.js",
                    br#"import x from "./a.txt" with { foo: "bar" }; log.info(String(x));"#,
                ),
                ("a.txt", b"hi"),
            ],
        ),
        // Extra unknown key alongside valid type
        (
            "extra-key",
            &[
                (
                    "index.js",
                    br#"import x from "./a.txt" with { type: "text", extra: "1" }; log.info(x);"#,
                ),
                ("a.txt", b"hi"),
            ],
        ),
        // Attributed builtin (valid type)
        (
            "builtin-with-type",
            &[(
                "index.js",
                br#"import { Response } from "lamprey:http" with { type: "text" }; log.info(String(Response));"#,
            )],
        ),
        // Attributed builtin (unknown key)
        (
            "builtin-with-unknown-key",
            &[(
                "index.js",
                br#"import { Response } from "lamprey:http" with { foo: "bar" }; log.info(String(Response));"#,
            )],
        ),
        // Direct internal asset specifier
        (
            "direct-internal-name",
            &[
                (
                    "index.js",
                    br#"import x from "redex-asset:text:/a.txt"; log.info(x);"#,
                ),
                ("a.txt", b"hi"),
            ],
        ),
        // Absolute path with asset attribute
        (
            "absolute-path",
            &[
                (
                    "index.js",
                    br#"import x from "/a.txt" with { type: "text" }; log.info(x);"#,
                ),
                ("a.txt", b"hi"),
            ],
        ),
    ];

    for (label, files) in cases {
        let snap = snapshot_with_files("index.js", files);
        let err = run_snapshot(snap, EvalInput::Extraction)
            .await
            .expect_err(label)
            .to_string();
        let expected = match *label {
            "bad-type" => "unsupported import type 'css'",
            "unknown-key" | "builtin-with-unknown-key" => "unsupported import attribute 'foo'",
            "extra-key" => "unsupported import attribute 'extra'",
            "builtin-with-type" => "import attributes are not supported on builtin modules",
            _ => "resolving",
        };
        assert!(
            err.contains(expected),
            "case '{label}': expected '{expected}', got: {err}"
        );
    }
}

#[tokio::test]
async fn dynamic_import_with_attributes_and_static_identity() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import staticCfg from "./data.json" with { type: "json" };

                    const dynText = await import("./data.json", { with: { type: "text" } });
                    const dynJson = await import("./data.json", { with: { type: "json" } });
                    const dynFile = await import("./raw.bin", { with: { type: "file" } });

                    let badCaught = false;
                    try {
                        await import("./data.json", { with: { type: "bogus" } });
                    } catch (_) {
                        badCaught = true;
                    }

                    let badJsonSyntax = false;
                    try {
                        await import("./bad.json", { with: { type: "json" } });
                    } catch (e) {
                        badJsonSyntax = e instanceof SyntaxError && String(e.message).includes("/bad.json");
                    }

                    log.info(`dynText=${typeof dynText.default}:${dynText.default}`);
                    log.info(`dynJsonSame=${dynJson.default === staticCfg}`);
                    log.info(`dynFile=${dynFile.default instanceof File}:${Array.from(await dynFile.default.bytes()).join(",")}`);
                    log.info(`badCaught=${badCaught}`);
                    log.info(`badJsonSyntax=${badJsonSyntax}`);
                "#,
            ),
            ("data.json", br#"{"k":"v"}"#),
            ("raw.bin", &[9, 8, 7]),
            ("bad.json", b"{"),
        ],
    );

    let (logs, _) = run_snapshot(snap, EvalInput::Extraction).await.unwrap();
    assert_eq!(
        logs,
        [
            r#"dynText=string:{"k":"v"}"#,
            "dynJsonSame=true",
            "dynFile=true:9,8,7",
            "badCaught=true",
            "badJsonSyntax=true",
        ]
    );
}

#[tokio::test]
async fn frozen_deploy_snapshot_survives_source_mutation_across_runs() {
    let mut snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import text from "./note.txt" with { type: "text" };
                    import cfg from "./cfg.json" with { type: "json" };
                    import file from "./note.txt" with { type: "file" };
                    log.info(`${text}|${cfg.v}|${await file.text()}`);
                "#,
            ),
            ("note.txt", b"original-note"),
            ("cfg.json", br#"{"v":1}"#),
        ],
    );

    let engine = Engine::new(Limits::strict()).unwrap();
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snap.clone())
        .await
        .unwrap();

    // Mutate the original snapshot after compiling.
    for file in &mut snap.files {
        if file.name == "note.txt" {
            file.content = Some(b"mutated-note".to_vec());
        } else if file.name == "cfg.json" {
            file.content = Some(br#"{"v":999}"#.to_vec());
        }
    }

    let (logs1, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();
    let (logs2, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();
    assert_eq!(logs1, ["original-note|1|original-note"]);
    assert_eq!(logs2, ["original-note|1|original-note"]);
}

#[tokio::test]
async fn bytecode_entrypoint_runs_twice_with_dynamic_asset_imports_and_empty_attrs() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"
                    import a from "./helper.js";
                    import b from "./helper.js" with {};

                    const t = await import("./data.json", { with: { type: "text" } });
                    const j = await import("./data.json", { with: { type: "json" } });
                    const j2 = await import("./data.json", { with: { type: "json" } });

                    log.info(`sameJs=${a === b},sameJson=${j.default === j2.default}`);
                    log.info(`val=${t.default}|${j.default.count}`);
                    j.default.count += 1;
                "#,
            ),
            ("helper.js", b"export default { ok: true };"),
            ("data.json", br#"{"count":5}"#),
        ],
    );

    let engine = Engine::new(Limits::strict()).unwrap();
    let exec = engine
        .load_js(RedexId::new(), DeployId::new(), snap)
        .await
        .unwrap();

    let (logs1, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();
    let (logs2, _) = collect_run(&*exec, EvalInput::Extraction).await.unwrap();
    let expected = ["sameJs=true,sameJson=true", r#"val={"count":5}|5"#];
    assert_eq!(logs1, expected);
    assert_eq!(logs2, expected);
}

#[tokio::test]
async fn json_rejects_literal_nul_byte() {
    let snap = snapshot_with_files(
        "index.js",
        &[
            (
                "index.js",
                br#"import x from "./nul.json" with { type: "json" }; log.info(String(x));"#,
            ),
            ("nul.json", b"{\"a\":\"\0\"}"),
        ],
    );

    let err = run_snapshot(snap, EvalInput::Extraction).await.unwrap_err();
    assert!(
        err.to_string().contains("/nul.json"),
        "expected path in error, got: {err}"
    );
}
