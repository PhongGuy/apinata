//! What differs between a module record and the collection on disk now.

use std::fs;
use std::path::Path;

use super::modules::MAX_MODULE_BYTES;
use super::package_resolve::{MAX_PACKAGE_JSON_BYTES, NodeModules, is_path_name};
use crate::file_access::{FileAccess, FileScope};
use crate::script_trust::{ModuleRecord, digest};

/// One recorded entry that no longer matches the collection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleChange {
    /// What changed.
    pub kind: ModuleChangeKind,
}

/// The kind of a [`ModuleChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModuleChangeKind {
    /// A recorded pair now resolves to `now` (`None`: no longer resolves).
    Resolution {
        /// The folder the specifier was required from, relative to the root (`""` for scripts).
        from: String,
        /// The specifier as written.
        specifier: String,
        /// The recorded resolved path.
        was: Option<String>,
        /// The resolved path now.
        now: Option<String>,
    },
    /// A recorded file's digest is now `now` (`None`: missing, unreadable or over its cap).
    File {
        /// The file, relative to the root.
        path: String,
        /// Its digest now.
        now: Option<String>,
    },
}

/// Re-resolves each recorded pair and re-hashes each recorded file under `root` with the
/// loaders' own readers and caps. Resolution changes come first, then file changes, each in
/// record order.
pub fn module_changes(root: &Path, recorded: &ModuleRecord) -> Vec<ModuleChange> {
    // The record is keyed under the canonical root, which a shell may reach through a link.
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let modules = NodeModules::open(&root);
    let mut changes = Vec::new();
    for (from, specifier, was) in recorded.resolutions() {
        let now = resolution(&root, modules.as_ref(), from, specifier, was);
        if now.as_deref() != was {
            changes.push(ModuleChangeKind::Resolution {
                from: from.to_owned(),
                specifier: specifier.to_owned(),
                was: was.map(str::to_owned),
                now,
            });
        }
    }
    for (path, was) in recorded.files() {
        let now = file_digest(&root, modules.as_ref(), path);
        if now.as_deref() != was {
            changes.push(ModuleChangeKind::File {
                path: path.to_owned(),
                now,
            });
        }
    }
    changes
        .into_iter()
        .map(|kind| ModuleChange { kind })
        .collect()
}

/// `recorded` with every change's `now` value applied, which is what accepting writes.
pub fn accepted_record(recorded: &ModuleRecord, changes: &[ModuleChange]) -> ModuleRecord {
    let mut accepted = recorded.clone();
    for change in changes {
        match &change.kind {
            ModuleChangeKind::Resolution {
                from,
                specifier,
                now,
                ..
            } => accepted.set_resolution(from.clone(), specifier.clone(), now.clone()),
            ModuleChangeKind::File { path, now } => accepted.set_file(path.clone(), now.clone()),
        }
    }
    accepted
}

/// Where `specifier` resolves from `from` now. A local `require` has one candidate file, the
/// recorded one or else the name plus `.js` as the loader adds it, and resolves while that file
/// is there; any other pair goes through the package resolver.
fn resolution(
    root: &Path,
    modules: Option<&NodeModules>,
    from: &str,
    specifier: &str,
    was: Option<&str>,
) -> Option<String> {
    if from.is_empty() && is_path_name(specifier) {
        let candidate = was.map(str::to_owned).unwrap_or_else(|| {
            let rel = specifier.strip_prefix("./").unwrap_or(specifier);
            if Path::new(rel).extension().is_none() {
                format!("{rel}.js")
            } else {
                rel.to_owned()
            }
        });
        return root.join(&candidate).is_file().then_some(candidate);
    }
    let modules = modules?;
    let from = (!from.is_empty()).then(|| root.join(from));
    let found = modules.resolve(specifier, from.as_deref()).ok()?;
    Some(modules.rel(&found.path))
}

/// The digest of `path` as its loader would read it: a package file landed beneath
/// `node_modules`, any other file through the collection scope.
fn file_digest(root: &Path, modules: Option<&NodeModules>, path: &str) -> Option<String> {
    let bytes = if path.starts_with("node_modules/") {
        let cap = if Path::new(path)
            .file_name()
            .is_some_and(|n| n == "package.json")
        {
            MAX_PACKAGE_JSON_BYTES
        } else {
            MAX_MODULE_BYTES
        };
        modules?.read_landed(path, cap)?
    } else {
        let scope = FileScope::new(root, FileAccess::Collection);
        let bytes = scope
            .read_limited(Path::new(path), MAX_MODULE_BYTES + 1)
            .ok()?;
        (bytes.len() as u64 <= MAX_MODULE_BYTES).then_some(bytes)?
    };
    Some(digest(&bytes))
}
