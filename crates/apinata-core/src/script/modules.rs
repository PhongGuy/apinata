//! The script modules layer: the POSIX `path` module and `require` of collection files.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rquickjs::{Ctx, Exception, Function, Object};
use serde_json::json;

use super::engine::Installer;
use super::host::HostState;
use crate::file_access::{FileAccess, FileReadError, FileScope};

const MODULES_JS: &str = include_str!("modules.js");

/// The largest module file `require` reads.
pub(super) const MAX_MODULE_BYTES: u64 = 10 * 1024 * 1024;

/// Installs `require("path")`, the lazy `path` global and local `require`, with the collection
/// root as the working directory. Runs last, so it answers its names before every other layer.
pub(crate) fn installer(state: Arc<HostState>) -> Installer {
    Box::new(move |ctx| {
        let root = state.ctx.root().to_path_buf();
        let modules = Object::new(ctx.clone())?;
        modules.set("root", root.to_string_lossy().into_owned())?;
        let load_root = root.clone();
        let load = move |ctx: Ctx<'_>, name: String| load(&ctx, &load_root, &name);
        modules.set("load", Function::new(ctx.clone(), load)?)?;
        modules.set("resolve", Function::new(ctx.clone(), resolve)?)?;
        ctx.globals().set("__modules", modules)?;
        ctx.eval::<(), _>(MODULES_JS)
    })
}

/// Reads module `name` (relative to `root`, or absolute) as JSON `{source, dir}`. The file is
/// opened beneath the root in one lookup, so neither `..` nor a link can lead out of it.
fn load(ctx: &Ctx<'_>, root: &Path, name: &str) -> rquickjs::Result<String> {
    let mut file = PathBuf::from(name);
    if Path::new(name).extension().is_none() {
        file.as_mut_os_string().push(".js");
    }
    let missing = || Exception::throw_message(ctx, &format!("Cannot find module {name}"));
    let unreadable =
        || Exception::throw_message(ctx, &format!("Error loading local module {name}"));
    let scope = FileScope::new(root, FileAccess::Collection);
    // Read one byte past the cap, so a file over it is told apart from one exactly at it.
    let read = match scope.relative(&file) {
        Some(given) => scope.read_limited(given, MAX_MODULE_BYTES + 1),
        None => Err(FileReadError::Outside),
    };
    // A name that finds nothing reads as missing wherever it points, as before the read.
    let found = root.join(&file).exists();
    let bytes = match read {
        Ok(bytes) if bytes.len() as u64 <= MAX_MODULE_BYTES => bytes,
        _ if !found => return Err(missing()),
        Err(FileReadError::Outside) => {
            return Err(Exception::throw_message(
                ctx,
                "Access to files outside of the collectionPath is not allowed.",
            ));
        }
        _ => return Err(unreadable()),
    };
    let dir = root.join(name);
    let dir = normalise(dir.parent().unwrap_or(root));
    Ok(json!({
        "source": String::from_utf8_lossy(&bytes),
        "dir": dir.to_string_lossy(),
    })
    .to_string())
}

/// `dir.join(name)` with `.` dropped and `..` popping its parent, without touching the disk.
fn resolve(name: String, dir: String) -> String {
    normalise(&Path::new(&dir).join(name))
        .to_string_lossy()
        .into_owned()
}

pub(super) fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}
