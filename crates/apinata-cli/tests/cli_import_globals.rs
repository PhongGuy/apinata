//! Postman globals imported as global environments: `import environment --global` and the
//! globals of `import postman-export`.

use crate::common::apinata;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const SECRET: &str = "globals-s3cret";

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../apinata-core/tests/fixtures/postman")
        .join(path)
}

/// A profile, a secrets file and a working directory, each in its own temporary directory.
struct Setup {
    profile: TempDir,
    state: TempDir,
    cwd: TempDir,
}

impl Setup {
    fn new() -> Setup {
        Setup {
            profile: TempDir::new().unwrap(),
            state: TempDir::new().unwrap(),
            cwd: TempDir::new().unwrap(),
        }
    }

    fn globals(&self) -> PathBuf {
        self.profile.path().join("global-environments")
    }

    fn secrets(&self) -> String {
        std::fs::read_to_string(self.state.path().join("s.json")).unwrap_or_default()
    }

    /// The exit code, stdout and stderr of `apinata ARGS`.
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out = apinata()
            .env("APINATA_PROFILE_DIR", self.profile.path())
            .env(
                "APINATA_TEST_SECRETS_FILE",
                self.state.path().join("s.json"),
            )
            .env("XDG_CONFIG_HOME", self.state.path().join("config"))
            .env("XDG_DATA_HOME", self.state.path().join("data"))
            .current_dir(self.cwd.path())
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn a_globals_file_becomes_a_global_environment_with_its_secret_in_the_store() {
    let s = Setup::new();
    let file = fixture("environments/postman-globals.json");
    let (code, stdout, stderr) = s.run(&["import", "environment", path(&file), "--global"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("global environment `Globals`"), "{stdout}");
    let text = std::fs::read_to_string(s.globals().join("Globals.yml")).unwrap();
    assert!(text.contains("secret: true"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
    let canonical = std::fs::canonicalize(s.globals()).unwrap();
    let stored = s.secrets();
    assert!(stored.contains(SECRET), "{stored}");
    assert!(stored.contains(path(&canonical)), "{stored}");
    let (code, _, stderr) = s.run(&["import", "environment", path(&file), "--global"]);
    assert_eq!(code, 0, "{stderr}");
    let again: Vec<_> = std::fs::read_dir(s.globals()).unwrap().collect();
    assert_eq!(again.len(), 2, "a second import is a new environment");
    assert!(stderr.contains("renamed"), "{stderr}");
}

#[test]
fn global_conflicts_with_collection() {
    let s = Setup::new();
    let file = fixture("environments/postman-globals.json");
    let (code, _, stderr) = s.run(&[
        "import",
        "environment",
        path(&file),
        "--global",
        "--collection",
        ".",
    ]);
    assert_ne!(code, 0);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
    assert!(!s.globals().exists());
}

#[test]
fn an_exports_globals_land_in_the_profile_and_not_in_the_collection() {
    let s = Setup::new();
    let export = fixture("own/export-with-globals");
    let into = s.cwd.path().join("into");
    let (code, stdout, stderr) = s.run(&[
        "import",
        "postman-export",
        path(&export),
        "--into",
        path(&into),
        "--format",
        "json",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let reports: Vec<Value> = serde_json::Deserializer::from_str(&stdout)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(reports.len(), 2, "{stdout}");
    assert_eq!(reports[0]["environments"], serde_json::json!(["dev"]));
    assert_eq!(reports[1]["environments"], serde_json::json!(["Globals"]));
    assert!(reports[1]["global_dir"].is_string(), "{}", reports[1]);
    assert!(s.globals().join("Globals.yml").is_file());
    assert!(into.join("Shop/environments/dev.yml").is_file());
    assert!(!into.join("Shop/environments/Globals.yml").exists());
    assert!(s.secrets().contains(SECRET));
}

#[test]
fn the_text_report_names_the_global_environment() {
    let s = Setup::new();
    let export = fixture("own/export-with-globals");
    let into = s.cwd.path().join("into");
    let (code, stdout, stderr) = s.run(&[
        "import",
        "postman-export",
        path(&export),
        "--into",
        path(&into),
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("global environment `Globals`"), "{stdout}");
}

#[test]
fn no_globals_leaves_the_profile_alone() {
    let s = Setup::new();
    let export = fixture("own/export-with-globals");
    let into = s.cwd.path().join("into");
    let (code, stdout, stderr) = s.run(&[
        "import",
        "postman-export",
        path(&export),
        "--into",
        path(&into),
        "--no-globals",
    ]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains("global environment"), "{stdout}");
    assert!(!s.globals().exists());
    assert!(into.join("Shop/environments/dev.yml").is_file());
}
