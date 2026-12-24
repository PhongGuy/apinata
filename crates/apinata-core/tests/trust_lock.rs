//! The lock both trust files are written under: bounded, shared by every program, and free
//! again once its holder is gone.

use apinata_core::{ScriptDecision, ScriptTrust, TrustError};
use std::fs::{self, File};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Longer than any bounded wait here, so running out means a call hangs.
const HANGS: Duration = Duration::from_secs(20);

/// Holds the lock of the data file at `data`, as another program in the middle of a write does.
fn hold(data: &Path) -> File {
    let mut name = data.file_name().unwrap().to_os_string();
    name.push(".lock");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.with_file_name(name))
        .unwrap();
    lock.try_lock().unwrap();
    lock
}

/// Runs `call` on its own thread, so one that never returns fails the test instead of hanging it.
fn within_limit<R: Send + 'static>(call: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(call());
    });
    result.recv_timeout(HANGS).expect("the call never returned")
}

fn assert_busy<R: std::fmt::Debug>(got: &Result<R, TrustError>, file: &Path) {
    let Err(e) = got else {
        panic!("written past a held lock: {got:?}");
    };
    assert!(
        matches!(e, TrustError::Busy { path } if path == file),
        "{e:?}"
    );
    let text = format!(
        "{}: another program is changing this file; try again",
        file.display()
    );
    assert_eq!(e.to_string(), text);
}

#[test]
fn a_held_lock_makes_a_script_decision_busy_and_changes_nothing() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    ScriptTrust::update(&file, |t| {
        t.set_decision(coll.path(), Some(ScriptDecision::Blocked))
    })
    .unwrap();
    let before = fs::read(&file).unwrap();

    let lock = hold(&file);
    let (path, root) = (file.clone(), coll.path().to_path_buf());
    let started = Instant::now();
    let got = within_limit(move || {
        ScriptTrust::update(path, |t| {
            t.set_decision(&root, Some(ScriptDecision::Allowed))
        })
    });
    assert!(started.elapsed() >= Duration::from_secs(2), "gave up early");
    assert_busy(&got, &file);
    assert_eq!(fs::read(&file).unwrap(), before);
    lock.unlock().unwrap();
}
