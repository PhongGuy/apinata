//! The packages layer of `require`: CommonJS packages from the collection's own `node_modules`.

use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use rquickjs::Function;
use serde_json::json;

use super::engine::Installer;
use super::host::HostState;
use super::module_guard::ModuleGuard;
use super::modules::MAX_MODULE_BYTES;
use super::package_resolve::{
    MAX_PACKAGE_JSON_BYTES, ModuleKind, NodeModules, ResolveError, is_path_name,
    open_regular_nofollow,
};
use super::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptPhase};
use crate::script_trust::digest;

const PACKAGES_JS: &str = include_str!("packages.js");

pub(crate) const MAX_PACKAGE_FILES: usize = 2000;
pub(crate) const MAX_PACKAGE_SOURCE: u64 = 64 * MIB;
/// One mebibyte, the unit the cap messages name.
const MIB: u64 = 1024 * 1024;

/// What one phase has loaded from packages so far.
#[derive(Debug, Default)]
struct Budget {
    files: usize,
    bytes: u64,
}

impl Budget {
    /// Admits one more file of `bytes`, or names the cap it would pass; a refused file is not counted.
    fn charge(&mut self, bytes: u64) -> Result<(), String> {
        if self.files >= MAX_PACKAGE_FILES {
            return Err(format!(
                "scripts may load at most {MAX_PACKAGE_FILES} package files per phase"
            ));
        }
        let total = self.bytes.saturating_add(bytes);
        if total > MAX_PACKAGE_SOURCE {
            return Err(format!(
                "scripts may load at most {} MiB of package source per phase",
                MAX_PACKAGE_SOURCE / MIB
            ));
        }
        self.files += 1;
        self.bytes = total;
        Ok(())
    }
}

/// Installs the packages layer of `require` for one phase. Without the grant every name it
/// receives is refused, naming the grant, or the missing review when `unreviewed`. With a
/// `guard`, resolutions and manifests are held to what it records.
pub(crate) fn installer(
    state: Arc<HostState>,
    phase: ScriptPhase,
    allowed: bool,
    unreviewed: bool,
    guard: Option<ModuleGuard>,
) -> Installer {
    Box::new(move |ctx| {
        let root = state.ctx.root().to_path_buf();
        let modules = allowed
            .then(|| NodeModules::open(&root))
            .flatten()
            .map(|m| Arc::new(m.guarded(guard.clone())));
        let reading = modules.clone();
        let reading_guard = guard.clone();
        // Refusals are recorded before the error is answered, so a script that catches it cannot
        // hide it from the result.
        let refusing = Arc::clone(&state);
        let refuse = move |reason| {
            refusing.refuse_capability(CapabilityRefusal::new(
                ScriptCapability::Packages,
                phase,
                reason,
            ))
        };
        let refuse_on_read = refuse.clone();
        let budget = Arc::new(Mutex::new(Budget::default()));
        let resolve = move |name: String, from: String| {
            if allowed {
                resolve(modules.as_deref(), &name, &from, &refuse, guard.as_ref())
            } else {
                not_granted(&root, &name, unreviewed, &refuse)
            }
        };
        let read = move |path: String| {
            read(
                reading.as_deref(),
                Path::new(&path),
                &budget,
                &refuse_on_read,
                reading_guard.as_ref(),
            )
        };
        let globals = ctx.globals();
        globals.set("__pkgResolve", Function::new(ctx.clone(), resolve)?)?;
        globals.set("__pkgRead", Function::new(ctx.clone(), read)?)?;
        ctx.eval::<(), _>(PACKAGES_JS)
    })
}

/// Answers `__pkgResolve` without the grant. A path is no package, so it is plainly not found;
/// a bare name names the grant, recorded only when the collection has a `node_modules` so a
/// mistyped name in a collection without packages raises no grant notice. `unreviewed` names a
/// grant withheld until the script is reviewed rather than one never given.
fn not_granted(
    root: &Path,
    name: &str,
    unreviewed: bool,
    refuse: &dyn Fn(RefusalReason),
) -> String {
    let (reason, detail) = if unreviewed {
        (
            RefusalReason::Unreviewed,
            ": this script is not reviewed for packages and files",
        )
    } else {
        (
            RefusalReason::NotGranted,
            ": packages are not enabled for this collection",
        )
    };
    let detail = if is_path_name(name) {
        ""
    } else {
        if std::fs::symlink_metadata(root.join("node_modules")).is_ok() {
            refuse(reason);
        }
        detail
    };
    let message = format!("Cannot find module {name}{detail}");
    json!({ "e": message, "code": "MODULE_NOT_FOUND" }).to_string()
}

/// Answers `__pkgResolve`: `name` as the script wrote it, required from the resolved folder
/// `from` (`""` for scripts and collection modules). `refuse` records a refusal. With a
/// `guard`, a found or missing resolution must match its record.
fn resolve(
    modules: Option<&NodeModules>,
    name: &str,
    from: &str,
    refuse: &dyn Fn(RefusalReason),
    guard: Option<&ModuleGuard>,
) -> String {
    let not_found = |detail: &str| json!({ "e": format!("Cannot find module {name}{detail}"), "code": "MODULE_NOT_FOUND" });
    let Some(modules) = modules else {
        return not_found("").to_string();
    };
    let from = (!from.is_empty()).then(|| Path::new(from));
    let found = modules.resolve(name, from);
    // Only a found file or a plain miss is held to the record; other errors answer as before.
    let now = match &found {
        Ok(found) => Some(Some(modules.rel(&found.path))),
        Err(ResolveError::NotFound) => Some(None),
        Err(_) => None,
    };
    let from_rel = from.map(|f| modules.rel(f)).unwrap_or_default();
    let moved = guard
        .zip(now)
        .is_some_and(|(guard, now)| !guard.check_resolution(&from_rel, name, now.as_deref()));
    let changed = || {
        refuse(RefusalReason::Unreviewed);
        json!({ "e": format!("{name} changed since you allowed packages and files") })
    };
    if moved {
        return changed().to_string();
    }
    let answer = match found {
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
        Err(ResolveError::Changed(_)) => changed(),
        Err(ResolveError::TooLarge(rel)) => {
            refuse(RefusalReason::Limit);
            json!({ "e": format!("{rel} is over the {} MiB package.json limit", MAX_PACKAGE_JSON_BYTES / MIB) })
        }
    };
    answer.to_string()
}

/// Answers `__pkgRead` with the source of a path `__pkgResolve` gave, charged to the phase's
/// `budget`. The path is landed again and opened without following links, so a file swapped
/// since resolution is refused. `refuse` records a refusal. With a `guard`, the bytes read
/// must match their record.
fn read(
    modules: Option<&NodeModules>,
    path: &Path,
    budget: &Mutex<Budget>,
    refuse: &dyn Fn(RefusalReason),
    guard: Option<&ModuleGuard>,
) -> String {
    let missing = |shown: String| {
        json!({ "e": format!("Cannot find module {shown}"), "code": "MODULE_NOT_FOUND" })
            .to_string()
    };
    let Some(modules) = modules else {
        return missing(path.display().to_string());
    };
    let refused = || missing(modules.rel(path));
    let changed = || {
        refuse(RefusalReason::Unreviewed);
        let message = format!(
            "{} changed since you allowed packages and files",
            modules.rel(path)
        );
        json!({ "e": message }).to_string()
    };
    match modules.confirm(path) {
        Ok(true) => {}
        Ok(false) => return refused(),
        Err(_) => return changed(),
    }
    let Ok(file) = open_regular_nofollow(path) else {
        return refused();
    };
    let over = |message: String| {
        refuse(RefusalReason::Limit);
        json!({ "e": message }).to_string()
    };
    let too_large = || {
        over(format!(
            "{} is over the {} MiB module limit",
            modules.rel(path),
            MAX_MODULE_BYTES / MIB
        ))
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
    // The exact bytes about to run are held to the record, so an edit since review is refused.
    if guard.is_some_and(|g| !g.check_file(&modules.rel(path), Some(&digest(&bytes)))) {
        return changed();
    }
    let charged = budget
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .charge(bytes.len() as u64);
    if let Err(cap) = charged {
        return over(cap);
    }
    json!({ "v": String::from_utf8_lossy(&bytes) }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_admits_up_to_its_caps() {
        let mut b = Budget::default();
        for _ in 0..MAX_PACKAGE_FILES {
            b.charge(1).unwrap();
        }
        assert_eq!(
            b.charge(1).unwrap_err(),
            "scripts may load at most 2000 package files per phase"
        );
        let mut b = Budget::default();
        b.charge(MAX_PACKAGE_SOURCE).unwrap();
        assert_eq!(
            b.charge(1).unwrap_err(),
            "scripts may load at most 64 MiB of package source per phase"
        );
        b.charge(0).unwrap();
    }

    #[test]
    fn a_refused_read_names_the_path_from_the_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("node_modules/gone")).expect("mkdir");
        let modules = NodeModules::open(dir.path()).expect("node_modules");
        let path = modules.root().join("node_modules/gone/index.js");
        let budget = Mutex::new(Budget::default());
        let answer = read(
            Some(&modules),
            &path,
            &budget,
            &|_| panic!("not a refusal"),
            None,
        );
        let message = "Cannot find module node_modules/gone/index.js";
        let expected = json!({ "e": message, "code": "MODULE_NOT_FOUND" });
        assert_eq!(answer, expected.to_string());
    }

    #[test]
    fn a_manifest_changed_since_review_refuses_the_read_as_unreviewed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("node_modules/a")).expect("mkdir");
        std::fs::write(dir.path().join("node_modules/a/package.json"), "{}").expect("write");
        std::fs::write(dir.path().join("node_modules/a/index.js"), "").expect("write");
        // The package's manifest no longer matches its record, so confirming the file meets it.
        let mut known = crate::script_trust::ModuleRecord::new();
        known.set_file("node_modules/a/package.json".into(), Some("stale".into()));
        let modules = NodeModules::open(dir.path())
            .expect("node_modules")
            .guarded(Some(ModuleGuard::new(known)));
        let path = modules.root().join("node_modules/a/index.js");
        let budget = Mutex::new(Budget::default());
        let refused = std::cell::Cell::new(0);
        let answer = read(
            Some(&modules),
            &path,
            &budget,
            &|reason| {
                assert_eq!(reason, RefusalReason::Unreviewed);
                refused.set(refused.get() + 1);
            },
            None,
        );
        let message = "node_modules/a/index.js changed since you allowed packages and files";
        assert_eq!(answer, json!({ "e": message }).to_string());
        assert_eq!(refused.get(), 1);
    }

    /// Answers `not_granted` for `name` in a collection that has a `node_modules`, with the
    /// number of grant refusals it recorded.
    fn without_grant(name: &str) -> (String, usize) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("node_modules")).expect("mkdir");
        let refused = std::cell::Cell::new(0);
        let answer = not_granted(dir.path(), name, false, &|reason| {
            assert_eq!(reason, RefusalReason::NotGranted);
            refused.set(refused.get() + 1);
        });
        let message: serde_json::Value = serde_json::from_str(&answer).expect("json");
        (
            message["e"].as_str().expect("message").to_owned(),
            refused.get(),
        )
    }

    #[test]
    fn without_the_grant_a_dotted_bare_name_names_the_grant() {
        let notice = "Cannot find module .foo: packages are not enabled for this collection";
        assert_eq!(without_grant(".foo"), (notice.to_owned(), 1));
        assert_eq!(
            without_grant("./x"),
            ("Cannot find module ./x".to_owned(), 0)
        );
        assert_eq!(without_grant(".."), ("Cannot find module ..".to_owned(), 0));
    }

    #[test]
    fn without_the_grant_a_leading_slash_is_a_path_on_every_platform() {
        assert_eq!(without_grant("/x"), ("Cannot find module /x".to_owned(), 0));
    }
}
