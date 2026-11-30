//! What a collection's scripts may reach beyond the sandbox, as the user granted it.

use std::path::PathBuf;

/// What a collection's scripts may do with its files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptFs {
    /// No file access.
    #[default]
    Off,
    /// Read files beneath the collection root.
    Read,
    /// Read beneath the root and write beneath this folder, relative to the root.
    ReadWrite(PathBuf),
}
