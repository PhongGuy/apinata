//! The script modules layer: the POSIX `path` module and `require` of collection files.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rquickjs::{Ctx, Exception, Function, Object};
use serde_json::json;

use super::engine::Installer;
use super::host::HostState;
use super::module_guard::ModuleGuard;
use super::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptPhase};
use crate::file_access::{FileAccess, FileReadError, FileScope};
use crate::script_trust::digest;

const MODULES_JS: &str = include_str!("modules.js");

/// The largest module file `require` reads.
pub(super) const MAX_MODULE_BYTES: u64 = 10 * 1024 * 1024;

/// Installs `require("path")`, the lazy `path` global and local `require`, with the collection
/// root as the working directory. Runs last, so it answers its names before every other layer.
/// With a `guard`, each module's resolution and bytes are held to what it records.
pub(crate) fn installer(
    state: Arc<HostState>,
    phase: ScriptPhase,
    guard: Option<ModuleGuard>,
) -> Installer {
    Box::new(move |ctx| {
        let root = state.ctx.root().to_path_buf();
        let modules = Object::new(ctx.clone())?;
        modules.set("root", root.to_string_lossy().into_owned())?;
        let load_root = root.clone();
        let loading = Arc::clone(&state);
        let guard = guard.clone();
        let load = move |ctx: Ctx<'_>, name: String| {
            let loaded = load(&ctx, &load_root, &name)?;
            match (&guard, loaded) {
                (Some(guard), loaded) => held(&ctx, &load_root, &name, loaded, guard, || {
                    loading.refuse_capability(CapabilityRefusal::new(
                        ScriptCapability::Files,
                        phase,
                        RefusalReason::Unreviewed,
                    ))
                }),
                (None, Some(loaded)) => Ok(loaded.json),
                (None, None) => Err(missing(&ctx, &name)),
            }
        };
        modules.set("load", Function::new(ctx.clone(), load)?)?;
        modules.set("resolve", Function::new(ctx.clone(), resolve)?)?;
        ctx.globals().set("__modules", modules)?;
        ctx.eval::<(), _>(MODULES_JS)
    })
}

/// Holds a module load (`None` when nothing was found) to the guard's record: it is keyed under
/// the root by the file the load reads, and a change in its resolution or bytes is refused
/// through `refuse`. Otherwise the module's answer, or the miss, passes through unchanged.
fn held(
    ctx: &Ctx<'_>,
    root: &Path,
    name: &str,
    answer: Option<Loaded>,
    guard: &ModuleGuard,
    refuse: impl Fn(),
) -> rquickjs::Result<String> {
    let scope = FileScope::new(root, FileAccess::Collection);
    let Some(path) = scope.relative(&module_file(name)).map(slashed) else {
        return answer.map(|a| a.json).ok_or_else(|| missing(ctx, name));
    };
    // The specifier is the file the load read, less the `.js` it added, so spellings that read
    // different files never share a key. One whose key would not lead back to it is refused.
    let stem = match Path::new(name).extension() {
        Some(_) => Some(path.as_str()),
        None => path.strip_suffix(".js"),
    };
    let specifier = format!("./{}", stem.unwrap_or(name));
    // A miss is recorded too, so a module added after review is refused on first sight.
    let same = stem.is_some()
        && local_file(&specifier) == path
        && match &answer {
            Some(found) => {
                guard.check_resolution("", &specifier, Some(&path))
                    && guard.check_file(&path, Some(&digest(&found.bytes)))
            }
            None => guard.check_resolution("", &specifier, None),
        };
    if same {
        return answer.map(|a| a.json).ok_or_else(|| missing(ctx, name));
    }
    refuse();
    let message = format!("{specifier} changed since you allowed packages and files");
    Err(Exception::throw_message(ctx, &message))
}

/// `path` normalised and joined with `/`, the form the module record keys by.
fn slashed(path: &Path) -> String {
    let parts: Vec<_> = normalise(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    parts.join("/")
}

/// A loaded module: the JSON answer for the script and the bytes it was built from.
struct Loaded {
    json: String,
    bytes: Vec<u8>,
}

/// The file a local `require` of `name` reads: `name` itself, with `.js` added when it has no
/// extension.
fn module_file(name: &str) -> PathBuf {
    let mut file = PathBuf::from(name);
    if Path::new(name).extension().is_none() {
        file.as_mut_os_string().push(".js");
    }
    file
}

/// The root-relative file a local `require` keyed by `specifier` reads, the one candidate a
/// recorded miss is checked against.
pub(super) fn local_file(specifier: &str) -> String {
    slashed(&module_file(specifier))
}

/// The error a `require` of a local module that finds nothing throws.
fn missing(ctx: &Ctx<'_>, name: &str) -> rquickjs::Error {
    Exception::throw_message(ctx, &format!("Cannot find module {name}"))
}

/// Reads module `name` (relative to `root`, or absolute) as JSON `{source, dir}`, or `None` when
/// nothing is there. The file is opened beneath the root in one lookup, so neither `..` nor a
/// link can lead out of it.
fn load(ctx: &Ctx<'_>, root: &Path, name: &str) -> rquickjs::Result<Option<Loaded>> {
    let file = module_file(name);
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
        _ if !found => return Ok(None),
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
    let json = json!({
        "source": String::from_utf8_lossy(&bytes),
        "dir": dir.to_string_lossy(),
    })
    .to_string();
    Ok(Some(Loaded { json, bytes }))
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
