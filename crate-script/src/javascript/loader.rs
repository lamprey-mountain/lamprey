use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use rquickjs::Module;

pub struct ModuleResolver {
    files: Arc<HashMap<String, Vec<u8>>>,
}

pub struct ModuleLoader {
    files: Arc<HashMap<String, Vec<u8>>>,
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

impl ModuleResolver {
    pub fn new(files: Arc<HashMap<String, Vec<u8>>>) -> Self {
        Self { files }
    }
}

impl ModuleLoader {
    pub fn new(files: Arc<HashMap<String, Vec<u8>>>) -> Self {
        Self { files }
    }
}

impl rquickjs::loader::Resolver for ModuleResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &rquickjs::prelude::Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<rquickjs::loader::ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name.starts_with("lamprey:") {
            return Ok(name.to_string());
        }

        // `redex:*` imports and bare specifiers are not supported
        if !(name.starts_with("./") || name.starts_with("../")) {
            return Err(rquickjs::Error::new_resolving(base, name));
        }

        let resolved = resolve_relative_path(base, name)
            .ok_or_else(|| rquickjs::Error::new_resolving(base, name))?;

        // Require exact filename match in the frozen snapshot
        if self.files.contains_key(&resolved) {
            Ok(resolved)
        } else {
            Err(rquickjs::Error::new_resolving(base, name))
        }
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
                LampreyModule::Http => Module::declare_def::<super::glue::http::js_inner, _>(
                    ctx.clone(),
                    "lamprey:http",
                ),
                _ => super::glue::events::BUNDLE.clone().load(ctx, name, attrs),
            };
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
    let mut segments: Vec<&str> = base_trimmed
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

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
