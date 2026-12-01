//! Holding a granted run's module loads to what a human last reviewed.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use crate::script_trust::ModuleRecord;

/// What the reviewed record holds, plus what this run added to it.
struct Known {
    known: ModuleRecord,
    admitted: ModuleRecord,
}

/// The module resolutions and file digests a granted run may load, shared by every phase of
/// the run. An entry the record lacks is admitted on first sight and then held to that value.
#[derive(Clone)]
#[non_exhaustive]
pub struct ModuleGuard(Arc<Mutex<Known>>);

impl ModuleGuard {
    /// A guard that holds loads to `known`.
    pub fn new(known: ModuleRecord) -> ModuleGuard {
        ModuleGuard(Arc::new(Mutex::new(Known {
            known,
            admitted: ModuleRecord::new(),
        })))
    }

    /// The entries this run added that `known` did not hold.
    pub fn admitted(&self) -> ModuleRecord {
        self.lock().admitted.clone()
    }

    /// Whether both handles share one guard.
    pub(crate) fn same(&self, other: &ModuleGuard) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// True when `known` has no entry for the pair (it is then admitted) or holds `now`.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the module loaders"))]
    pub(crate) fn check_resolution(&self, from: &str, specifier: &str, now: Option<&str>) -> bool {
        let mut state = self.lock();
        match state.known.resolution(from, specifier) {
            Some(recorded) => recorded == now,
            None => {
                let path = now.map(str::to_owned);
                let (from, specifier) = (from.to_owned(), specifier.to_owned());
                state
                    .known
                    .set_resolution(from.clone(), specifier.clone(), path.clone());
                state.admitted.set_resolution(from, specifier, path);
                true
            }
        }
    }

    /// True when `known` has no entry for `path` (it is then admitted) or holds `digest`.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the module loaders"))]
    pub(crate) fn check_file(&self, path: &str, digest: Option<&str>) -> bool {
        let mut state = self.lock();
        match state.known.file(path) {
            Some(recorded) => recorded == digest,
            None => {
                let digest = digest.map(str::to_owned);
                state.known.set_file(path.to_owned(), digest.clone());
                state.admitted.set_file(path.to_owned(), digest);
                true
            }
        }
    }

    // The lock is held only while one entry is compared or inserted, never across a call out.
    fn lock(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for ModuleGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleGuard").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_entries_must_match_and_new_ones_are_admitted_once() {
        let mut known = ModuleRecord::new();
        known.set_resolution(
            String::new(),
            "a".into(),
            Some("node_modules/a/index.js".into()),
        );
        known.set_file("node_modules/a/index.js".into(), Some("d1".into()));
        known.set_file("node_modules/a/package.json".into(), None);
        let guard = ModuleGuard::new(known);
        assert!(guard.check_resolution("", "a", Some("node_modules/a/index.js")));
        assert!(!guard.check_resolution("", "a", Some("node_modules/a/node_modules/x.js")));
        assert!(!guard.check_resolution("", "a", None));
        assert!(guard.check_file("node_modules/a/index.js", Some("d1")));
        assert!(!guard.check_file("node_modules/a/index.js", Some("d2")));
        assert!(!guard.check_file("node_modules/a/package.json", Some("d3")));
        assert!(guard.check_file("node_modules/a/package.json", None));
        assert!(guard.admitted().is_empty());
        // A new entry is admitted, then held to its first value for the rest of the run.
        assert!(guard.check_resolution("node_modules/a", "./b", Some("node_modules/a/b.js")));
        assert!(!guard.check_resolution("node_modules/a", "./b", Some("node_modules/a/b")));
        assert!(guard.check_file("node_modules/a/b.js", Some("d4")));
        let clone = guard.clone();
        assert!(!clone.check_file("node_modules/a/b.js", Some("d5")));
        assert!(clone.same(&guard));
        let admitted = clone.admitted();
        assert_eq!(
            admitted.resolution("node_modules/a", "./b"),
            Some(Some("node_modules/a/b.js"))
        );
        assert_eq!(admitted.file("node_modules/a/b.js"), Some(Some("d4")));
        assert_eq!(admitted.resolution("", "a"), None);
    }
}
