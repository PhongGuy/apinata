//! A secret store that takes names differing only in case for one entry, as Windows documents
//! its own. The app's suite includes this file too, so both share one definition.
#![allow(dead_code)] // each including suite uses a different subset

use apinata_core::{MemoryStore, SecretError, SecretKey, SecretStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Which spelling an entry has after a write under another one. Windows documents neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spelling {
    KeepsOld,
    TakesNew,
}

pub const BOTH: [Spelling; 2] = [Spelling::KeepsOld, Spelling::TakesNew];

pub struct CaselessStore {
    inner: MemoryStore,
    spelling: Spelling,
    /// Calls of `list`.
    pub lists: AtomicUsize,
    /// Calls of `same_entry`.
    pub compares: AtomicUsize,
}

impl CaselessStore {
    pub fn new(spelling: Spelling) -> CaselessStore {
        CaselessStore {
            inner: MemoryStore::new(),
            spelling,
            lists: AtomicUsize::new(0),
            compares: AtomicUsize::new(0),
        }
    }

    /// The key the entry `key` names is held under now, or `key` itself when there is none.
    fn held(&self, key: &SecretKey) -> Result<SecretKey, SecretError> {
        let keys = self.inner.list(&key.collection)?;
        let found = keys.into_iter().find(|k| same(k, key));
        Ok(found.unwrap_or_else(|| key.clone()))
    }
}

fn same(a: &SecretKey, b: &SecretKey) -> bool {
    a.collection == b.collection
        && a.environment.to_lowercase() == b.environment.to_lowercase()
        && a.variable.to_lowercase() == b.variable.to_lowercase()
}

impl SecretStore for CaselessStore {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        self.inner.get(&self.held(key)?)
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        let held = self.held(key)?;
        match self.spelling {
            Spelling::KeepsOld => self.inner.set(&held, value),
            Spelling::TakesNew => {
                self.inner.delete(&held)?;
                self.inner.set(key, value)
            }
        }
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(&self.held(key)?)
    }

    fn list(&self, collection: &Path) -> Result<Vec<SecretKey>, SecretError> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.inner.list(collection)
    }

    fn list_roots(&self) -> Result<Vec<PathBuf>, SecretError> {
        self.inner.list_roots()
    }

    fn same_entry(&self, a: &SecretKey, b: &SecretKey) -> bool {
        self.compares.fetch_add(1, Ordering::SeqCst);
        same(a, b)
    }
}
