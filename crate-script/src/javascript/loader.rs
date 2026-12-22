use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use rquickjs::{Class, Ctx, Exception, JsLifetime, Module, Value};

use super::glue::blob::File;

const ASSET_PREFIX: &str = "redex-asset:";

/// Frozen snapshot file table stored in QuickJS context userdata for native asset modules.
#[derive(Clone, JsLifetime)]
pub(crate) struct SnapshotFiles(pub(crate) Arc<HashMap<String, Bytes>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportKind {
    Js,
    File,
    Text,
    Json,
}

pub struct ModuleResolver {
    files: Arc<HashMap<String, Bytes>>,
    entrypoint_tracking: Option<(String, Arc<AtomicBool>)>,
}

pub struct ModuleLoader {
    files: Arc<HashMap<String, Bytes>>,
}

/// a reference to a builtin module
#[derive(Debug)]
pub enum LampreyModule {
    /// access to the lamprey api
    Api,

    /// configuration data (environment variables)
    Env,

    /// http types
    Http,

    /// network access
    Net,

    /// managing and communicating with other runs
    Run,

    /// persistent storage
    Storage,
}

struct AssetModule;

impl ModuleResolver {
    pub fn new(files: Arc<HashMap<String, Bytes>>) -> Self {
        Self {
            files,
            entrypoint_tracking: None,
        }
    }

    pub fn new_tracking(
        files: Arc<HashMap<String, Bytes>>,
        entrypoint_path: String,
        saw_entrypoint_attributes: Arc<AtomicBool>,
    ) -> Self {
        Self {
            files,
            entrypoint_tracking: Some((entrypoint_path, saw_entrypoint_attributes)),
        }
    }
}

impl ModuleLoader {
    pub fn new(files: Arc<HashMap<String, Bytes>>) -> Self {
        Self { files }
    }
}

impl rquickjs::loader::Resolver for ModuleResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &rquickjs::prelude::Ctx<'js>,
        base: &str,
        name: &str,
        attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let kind = parse_import_kind(base, name, attributes)?;

        if name.starts_with("lamprey:") {
            if kind != ImportKind::Js {
                return Err(rquickjs::Error::new_resolving_message(
                    base,
                    name,
                    "import attributes are not supported on builtin modules",
                ));
            }
            return Ok(name.to_string());
        }

        // `redex:*`, internal `redex-asset:*`, absolute paths, and bare specifiers are not supported
        if !(name.starts_with("./") || name.starts_with("../")) {
            return Err(rquickjs::Error::new_resolving(base, name));
        }

        let resolved = resolve_relative_path(base, name)
            .ok_or_else(|| rquickjs::Error::new_resolving(base, name))?;

        // Require exact filename match in the frozen snapshot
        if !self.files.contains_key(&resolved) {
            return Err(rquickjs::Error::new_resolving(base, name));
        }

        if kind != ImportKind::Js {
            if let Some((entrypoint, saw_attrs)) = &self.entrypoint_tracking {
                if base == entrypoint {
                    saw_attrs.store(true, Ordering::Relaxed);
                }
            }
        }

        Ok(encode_asset_name(kind, &resolved))
    }
}

impl rquickjs::loader::Loader for ModuleLoader {
    fn load<'js>(
        &mut self,
        ctx: &rquickjs::prelude::Ctx<'js>,
        name: &str,
        attrs: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, rquickjs::module::Declared>> {
        if let Some(builtin_name) = name.strip_prefix("lamprey:") {
            let builtin = LampreyModule::from_str(builtin_name)
                .map_err(|_| rquickjs::Error::new_loading(name))?;

            return match builtin {
                LampreyModule::Http => Module::declare(
                    ctx.clone(),
                    name,
                    "export const { Headers, Request, Response, FormData } = globalThis;",
                ),
                _ => super::glue::events::BUNDLE.clone().load(ctx, name, attrs),
            };
        }

        if let Some((_kind, path)) = decode_asset_name(name) {
            if !self.files.contains_key(path) {
                return Err(rquickjs::Error::new_loading(name));
            }
            return Module::declare_def::<AssetModule, _>(ctx.clone(), name);
        }

        if name.starts_with('/') {
            let bytes = self
                .files
                .get(name)
                .ok_or_else(|| rquickjs::Error::new_loading(name))?;

            let source = std::str::from_utf8(bytes).map_err(|_| {
                rquickjs::Error::new_loading_message(name, "module is not valid UTF-8")
            })?;

            return Module::declare(ctx.clone(), name, source);
        }

        Err(rquickjs::Error::new_loading(name))
    }
}

impl rquickjs::module::ModuleDef for AssetModule {
    fn declare<'js>(decl: &rquickjs::module::Declarations<'js>) -> rquickjs::Result<()> {
        decl.declare("default")?;
        Ok(())
    }

    fn evaluate<'js>(
        ctx: &Ctx<'js>,
        exports: &rquickjs::module::Exports<'js>,
    ) -> rquickjs::Result<()> {
        let module_name: String = exports.module().name()?;
        let (kind, path) = decode_asset_name(&module_name).ok_or_else(|| {
            rquickjs::Error::new_loading_message(&module_name, "invalid asset module name")
        })?;

        let files = {
            let guard = ctx.userdata::<SnapshotFiles>().ok_or_else(|| {
                rquickjs::Error::new_loading_message(&module_name, "snapshot files not available")
            })?;
            Arc::clone(&guard.0)
        };

        let bytes = files.get(path).ok_or_else(|| {
            rquickjs::Error::new_loading_message(path, "asset not found in snapshot")
        })?;

        match kind {
            ImportKind::Text => {
                let text = std::str::from_utf8(bytes).map_err(|_| {
                    rquickjs::Error::new_loading_message(path, "text asset is not valid UTF-8")
                })?;
                exports.export("default", text)?;
            }
            ImportKind::Json => {
                let text = std::str::from_utf8(bytes).map_err(|_| {
                    rquickjs::Error::new_loading_message(path, "JSON asset is not valid UTF-8")
                })?;
                let value = parse_json_asset(ctx, path, text)?;
                exports.export("default", value)?;
            }
            ImportKind::File => {
                let basename = path.rsplit('/').next().unwrap_or(path);
                let file = File::from_bytes(bytes.clone(), basename, "", 0);
                let instance = Class::instance(ctx.clone(), file)?;
                exports.export("default", instance)?;
            }
            ImportKind::Js => {
                return Err(rquickjs::Error::new_loading_message(
                    &module_name,
                    "unexpected JS import kind in asset module",
                ));
            }
        }

        Ok(())
    }
}

fn parse_import_kind<'js>(
    base: &str,
    name: &str,
    attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
) -> rquickjs::Result<ImportKind> {
    let Some(attrs) = attributes else {
        return Ok(ImportKind::Js);
    };

    let mut has_type = false;
    for key in attrs.keys() {
        let key = key?;
        if key == "type" {
            has_type = true;
        } else {
            return Err(rquickjs::Error::new_resolving_message(
                base,
                name,
                format!("unsupported import attribute '{key}'"),
            ));
        }
    }

    if !has_type {
        return Ok(ImportKind::Js);
    }

    match attrs.get_type()?.as_deref() {
        Some("file") => Ok(ImportKind::File),
        Some("text") => Ok(ImportKind::Text),
        Some("json") => Ok(ImportKind::Json),
        Some(ty) => Err(rquickjs::Error::new_resolving_message(
            base,
            name,
            format!("unsupported import type '{ty}'"),
        )),
        None => Err(rquickjs::Error::new_resolving_message(
            base,
            name,
            "missing value for import attribute 'type'",
        )),
    }
}

fn parse_json_asset<'js>(ctx: &Ctx<'js>, path: &str, text: &str) -> rquickjs::Result<Value<'js>> {
    match ctx.json_parse(text) {
        Ok(val) => Ok(val),
        Err(rquickjs::Error::Exception) => {
            let detail = ctx
                .catch()
                .into_object()
                .and_then(Exception::from_object)
                .and_then(|ex| ex.message())
                .unwrap_or_else(|| "invalid JSON".to_string());
            Err(Exception::throw_syntax(
                ctx,
                &format!("failed to parse JSON asset '{path}': {detail}"),
            ))
        }
        Err(err) => Err(Exception::throw_syntax(
            ctx,
            &format!("failed to parse JSON asset '{path}': {err}"),
        )),
    }
}

pub(crate) fn encode_asset_name(kind: ImportKind, canonical_path: &str) -> String {
    match kind {
        ImportKind::Js => canonical_path.to_string(),
        ImportKind::File => format!("{ASSET_PREFIX}file:{canonical_path}"),
        ImportKind::Text => format!("{ASSET_PREFIX}text:{canonical_path}"),
        ImportKind::Json => format!("{ASSET_PREFIX}json:{canonical_path}"),
    }
}

pub(crate) fn decode_asset_name(name: &str) -> Option<(ImportKind, &str)> {
    let rest = name.strip_prefix(ASSET_PREFIX)?;
    let (kind_str, path) = rest.split_once(':')?;
    if !path.starts_with('/') {
        return None;
    }
    let kind = match kind_str {
        "file" => ImportKind::File,
        "text" => ImportKind::Text,
        "json" => ImportKind::Json,
        _ => return None,
    };
    Some((kind, path))
}

impl FromStr for LampreyModule {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "api" => Ok(Self::Api),
            "env" => Ok(Self::Env),
            "http" => Ok(Self::Http),
            "net" => Ok(Self::Net),
            "run" => Ok(Self::Run),
            "storage" => Ok(Self::Storage),
            _ => Err(()),
        }
    }
}

/// resolve a `./` or `../` specifier relative to a canonical leading-slash `base` path.
/// returns `None` if the path attempts to escape above root.
pub(crate) fn resolve_relative_path(base: &str, specifier: &str) -> Option<String> {
    let base_trimmed = base.trim_start_matches('/');
    let mut segments: Vec<&str> = base_trimmed.split('/').filter(|s| !s.is_empty()).collect();

    // Drop the filename segment of `base` to obtain its parent directory
    segments.pop();

    for part in specifier.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                segments.pop()?;
            }
            seg => segments.push(seg),
        }
    }

    if segments.is_empty() {
        return None;
    }

    Some(format!("/{}", segments.join("/")))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use bytes::Bytes;
    use rquickjs::{Context, Module, Runtime, WriteOptions};

    use super::{
        ImportKind, ModuleLoader, ModuleResolver, SnapshotFiles, decode_asset_name,
        encode_asset_name,
    };

    #[test]
    fn encode_decode_preserves_colons_in_filenames() {
        for kind in [ImportKind::File, ImportKind::Text, ImportKind::Json] {
            let encoded = encode_asset_name(kind, "/dir/a:b:c.json");
            assert_eq!(decode_asset_name(&encoded), Some((kind, "/dir/a:b:c.json")));
        }
        assert_eq!(encode_asset_name(ImportKind::Js, "/a:b.js"), "/a:b.js");
        assert_eq!(decode_asset_name("/a:b.js"), None);
        assert_eq!(decode_asset_name("redex-asset:unknown:/x"), None);
        assert_eq!(decode_asset_name("redex-asset:text:relative"), None);
    }

    /// Step 0 probe: verify what QuickJS 0.14.0 passes to Resolver::resolve when
    /// deserializing an entrypoint module with `with { type: ... }` across runtimes.
    /// QuickJS `JS_WriteModule`/`JS_ReadModule` does not serialize `JSReqModuleEntry.attributes`,
    /// so deserialization re-enters `Resolver::resolve` with raw specifiers and `attributes: None`.
    #[test]
    fn quickjs_bytecode_drops_entrypoint_import_attributes() {
        struct RecordingResolver {
            inner: ModuleResolver,
            calls: Arc<Mutex<Vec<(String, String, Option<String>)>>>,
        }

        impl rquickjs::loader::Resolver for RecordingResolver {
            fn resolve<'js>(
                &mut self,
                ctx: &rquickjs::prelude::Ctx<'js>,
                base: &str,
                name: &str,
                attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
            ) -> rquickjs::Result<String> {
                let ty = match &attributes {
                    Some(attrs) => attrs.get_type()?,
                    None => None,
                };
                self.calls
                    .lock()
                    .unwrap()
                    .push((base.to_string(), name.to_string(), ty));
                self.inner.resolve(ctx, base, name, attributes)
            }
        }

        let mut map = HashMap::new();
        let entry_src = br#"
            import raw from "./data.json" with { type: "text" };
            import parsed from "./data.json" with { type: "json" };
            export const out = `${typeof raw}:${typeof parsed}:${parsed.ok}`;
        "#;
        map.insert("/index.js".to_string(), Bytes::from_static(entry_src));
        map.insert(
            "/data.json".to_string(),
            Bytes::from_static(br#"{"ok":true}"#),
        );
        let files = Arc::new(map);

        // Runtime 1: compile & serialize entrypoint bytecode
        let compile_calls = Arc::new(Mutex::new(Vec::new()));
        let bytecode = {
            let rt = Runtime::new().unwrap();
            rt.set_loader(
                RecordingResolver {
                    inner: ModuleResolver::new(Arc::clone(&files)),
                    calls: Arc::clone(&compile_calls),
                },
                ModuleLoader::new(Arc::clone(&files)),
            );
            let ctx = Context::full(&rt).unwrap();
            ctx.with(|ctx| {
                ctx.store_userdata(SnapshotFiles(Arc::clone(&files)))
                    .unwrap();
                let m = Module::declare(ctx.clone(), "/index.js", entry_src.as_slice()).unwrap();
                m.write(WriteOptions::default()).unwrap()
            })
        };

        assert_eq!(
            *compile_calls.lock().unwrap(),
            vec![
                (
                    "/index.js".to_string(),
                    "./data.json".to_string(),
                    Some("text".to_string())
                ),
                (
                    "/index.js".to_string(),
                    "./data.json".to_string(),
                    Some("json".to_string())
                ),
            ]
        );

        // Runtime 2: deserialize bytecode in a fresh runtime
        let reload_calls = Arc::new(Mutex::new(Vec::new()));
        let reload_result: rquickjs::Result<()> = {
            let rt = Runtime::new().unwrap();
            rt.set_loader(
                RecordingResolver {
                    inner: ModuleResolver::new(Arc::clone(&files)),
                    calls: Arc::clone(&reload_calls),
                },
                ModuleLoader::new(Arc::clone(&files)),
            );
            let ctx = Context::full(&rt).unwrap();
            ctx.with(|ctx| {
                ctx.store_userdata(SnapshotFiles(Arc::clone(&files)))
                    .unwrap();
                let _m = unsafe { Module::load(ctx.clone(), &bytecode)? };
                Ok(())
            })
        };

        // QuickJS drops `with { type: ... }` during JS_WriteModule/JS_ReadModule, so
        // the first reload call receives `attributes: None` and tries to parse JSON as JS.
        assert!(reload_result.is_err());
        assert_eq!(
            *reload_calls.lock().unwrap(),
            vec![("/index.js".to_string(), "./data.json".to_string(), None)]
        );
    }
}
