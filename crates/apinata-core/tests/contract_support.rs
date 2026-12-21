//! Shared fixtures for the contract tests.

use apinata_core::Collection;
use std::fs;
use tempfile::TempDir;

/// A minimal root collection file.
pub const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

/// A collection in a fresh directory whose root file is `text`.
pub fn open(text: &str) -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join("opencollection.yml"), text).expect("root");
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}
