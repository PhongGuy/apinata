//! What a human must accept before a granted run.

use std::collections::BTreeSet;
use std::path::Path;

use super::module_changes::{ModuleChange, module_changes};
use super::texts::{ScriptText, ScriptTextKind};
use crate::ItemPath;
use crate::script_trust::ScriptTrust;

/// The script segments and module changes a granted run would load without a human's say.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrantReview {
    /// Ungranted script segments, each with the first item that lists it.
    pub scripts: Vec<(ItemPath, ScriptText)>,
    /// Recorded modules that no longer match the collection.
    pub modules: Vec<ModuleChange>,
}

impl GrantReview {
    /// Whether nothing needs accepting.
    pub fn is_empty(&self) -> bool {
        self.scripts.is_empty() && self.modules.is_empty()
    }
}

/// Each listed script segment (`ScriptTextKind::Script`) whose hash is not in `granted`, once per
/// hash with the first item listing it, and every `module_changes` of the stored record.
pub fn grant_review(
    store: &ScriptTrust,
    root: &Path,
    texts: &[(ItemPath, ScriptText)],
) -> GrantReview {
    // Seed the seen set with the grants, so a granted hash and a repeat of a listed one both drop out.
    let mut seen: BTreeSet<String> = store.granted(root);
    let scripts = texts
        .iter()
        .filter(|(_, t)| matches!(t.kind, ScriptTextKind::Script { .. }))
        .filter(|(_, t)| seen.insert(t.hash.clone()))
        .cloned()
        .collect();
    GrantReview {
        scripts,
        modules: module_changes(root, &store.module_record(root)),
    }
}
