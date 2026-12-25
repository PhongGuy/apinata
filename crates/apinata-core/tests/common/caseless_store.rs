//! A secret store that takes names differing only in case for one entry, as the keychain does on
//! Windows. The app's suite includes this file too, so both share one definition.
#![allow(dead_code)] // each including suite uses a different subset

use apinata_core::{MemoryStore, SecretError, SecretKey, SecretStore};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// One entry per name, which keeps the spelling it was first written with.
#[derive(Default)]
pub struct CaselessStore {
    inner: MemoryStore,
    /// Calls of `list`.
    pub lists: AtomicUsize,
    /// Calls of `entry_of`.
    pub asks: AtomicUsize,
    /// `entry_of` fails.
    pub refuse_names: AtomicBool,
    /// `set` fails.
    pub refuse_writes: AtomicBool,
}

impl CaselessStore {
    pub fn new() -> CaselessStore {
        CaselessStore::default()
    }

    /// The key the entry `key` names is held under now, or `key` itself when there is none.
    fn held(&self, key: &SecretKey) -> Result<SecretKey, SecretError> {
        let keys = self.inner.list(&key.collection)?;
        let found = keys.into_iter().find(|k| same(k, key));
        Ok(found.unwrap_or_else(|| key.clone()))
    }
}

fn same(a: &SecretKey, b: &SecretKey) -> bool {
    let fold = |k: &SecretKey| (k.environment.to_lowercase(), k.variable.to_lowercase());
    a.collection == b.collection && fold(a) == fold(b)
}

fn refuse_if(switch: &AtomicBool) -> Result<(), SecretError> {
    if switch.load(Ordering::SeqCst) {
        return Err(SecretError::Unavailable {
            message: "locked".into(),
        });
    }
    Ok(())
}

impl SecretStore for CaselessStore {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        self.inner.get(&self.held(key)?)
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        refuse_if(&self.refuse_writes)?;
        self.inner.set(&self.held(key)?, value)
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

    fn entry_of(&self, key: &SecretKey) -> Result<SecretKey, SecretError> {
        self.asks.fetch_add(1, Ordering::SeqCst);
        refuse_if(&self.refuse_names)?;
        self.held(key)
    }
}
