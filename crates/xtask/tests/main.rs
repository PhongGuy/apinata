//! The xtask integration suite.
//!
//! Each file beside this one is a module of this single binary, so the
//! suite links once. A new test file must be declared below, or it never runs.

// Test helpers panic by design; a failed unwrap or expect there is a failed test.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod clippy_config;
mod dev_desktop;
mod foreign_patterns;
mod icons;
mod in_place_calls;
#[cfg(feature = "notes")]
mod notes_json;
mod package_linux_script;
mod packager_config;
mod packager_metadata;
mod permanent_delete;
mod release_notes;
mod rules_crate;
mod script_suites;
mod update_manifest;
mod vendored_regress;
mod windows_check;
mod workflows;
