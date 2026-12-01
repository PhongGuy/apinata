//! Grants reach only phases whose every segment a human granted.

use apinata_core::{ModuleGuard, ModuleRecord, ScriptOptions};
use std::collections::BTreeSet;

fn fresh() -> ModuleGuard {
    ModuleGuard::new(ModuleRecord::new())
}

#[test]
fn options_compare_guards_by_identity() {
    let guard = fresh();
    let a = ScriptOptions::new().grants_only(BTreeSet::new(), guard.clone());
    let b = ScriptOptions::new().grants_only(BTreeSet::new(), guard);
    let c = ScriptOptions::new().grants_only(BTreeSet::new(), fresh());
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(a, ScriptOptions::new());
    assert_eq!(ScriptOptions::new(), ScriptOptions::new());
}
