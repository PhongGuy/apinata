//! The packages layer of `require`: CommonJS packages from the collection's own `node_modules`.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use rquickjs::Function;
use serde_json::json;

use super::ScriptPhase;
use super::engine::Installer;
use super::host::HostState;
use super::modules::MAX_MODULE_BYTES;
use super::package_resolve::{ModuleKind, NodeModules, ResolveError, open_regular_nofollow};

const PACKAGES_JS: &str = include_str!("packages.js");

/// Installs the packages layer of `require` for one phase. Without the grant it installs nothing.
pub(crate) fn installer(state: Arc<HostState>, _phase: ScriptPhase, allowed: bool) -> Installer {
    Box::new(move |ctx| {
        if !allowed {
            return Ok(());
        }
        let modules = NodeModules::open(state.ctx.root()).map(Arc::new);
        let reading = modules.clone();
        let resolve = move |name: String, from: String| resolve(modules.as_deref(), &name, &from);
        let read = move |path: String| read(reading.as_deref(), Path::new(&path));
        let globals = ctx.globals();
        globals.set("__pkgResolve", Function::new(ctx.clone(), resolve)?)?;
        globals.set("__pkgRead", Function::new(ctx.clone(), read)?)?;
        ctx.eval::<(), _>(PACKAGES_JS)
    })
}

/// Answers `__pkgResolve`: `name` as the script wrote it, required from the resolved folder
/// `from` (`""` for scripts and collection modules).
fn resolve(modules: Option<&NodeModules>, name: &str, from: &str) -> String {
    let not_found = |detail: &str| json!({ "e": format!("Cannot find module {name}{detail}"), "code": "MODULE_NOT_FOUND" });
    let Some(modules) = modules else {
        return not_found("").to_string();
    };
    let from = (!from.is_empty()).then(|| Path::new(from));
    let answer = match modules.resolve(name, from) {
        Ok(found) => json!({ "v": {
            "path": found.path.to_string_lossy(),
            "dir": found.path.parent().unwrap_or(&found.path).to_string_lossy(),
            "json": found.kind == ModuleKind::Json,
        }}),
        Err(ResolveError::NotFound) => not_found(""),
        Err(ResolveError::InvalidName) => not_found(": invalid package name"),
        Err(ResolveError::WorkspaceLink) => {
            not_found(": linked workspace packages are not supported")
        }
        Err(ResolveError::EsModule) => {
            json!({ "e": format!("{name} is an ES module; scripts load CommonJS packages") })
        }
        Err(ResolveError::NativeAddon) => json!({ "e": format!("native addon refused: {name}") }),
        Err(ResolveError::TooLarge(rel)) => {
            json!({ "e": format!("{rel} is over the 1 MiB package.json limit") })
        }
    };
    answer.to_string()
}

/// Answers `__pkgRead` with the source of a path `__pkgResolve` gave. The path is landed again
/// and opened without following links, so a file swapped since resolution is refused.
fn read(modules: Option<&NodeModules>, path: &Path) -> String {
    let refused = || json!({ "e": format!("Cannot find module {}", path.display()) }).to_string();
    let Some(modules) = modules.filter(|m| m.confirm(path)) else {
        return refused();
    };
    let Ok(file) = open_regular_nofollow(path) else {
        return refused();
    };
    let too_large = || {
        let rel = path.strip_prefix(modules.root()).unwrap_or(path);
        let rel = rel.to_string_lossy().replace('\\', "/");
        json!({ "e": format!("{rel} is over the 10 MiB module limit") }).to_string()
    };
    if file.metadata().is_ok_and(|m| m.len() > MAX_MODULE_BYTES) {
        return too_large();
    }
    // Reading one byte past the cap tells a file over it apart from one exactly at it.
    let mut bytes = Vec::new();
    if file
        .take(MAX_MODULE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return refused();
    }
    if bytes.len() as u64 > MAX_MODULE_BYTES {
        return too_large();
    }
    json!({ "v": String::from_utf8_lossy(&bytes) }).to_string()
}
