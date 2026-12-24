//! The lock both trust files are written under: bounded, shared by every program, and free
//! again once its holder is gone.

use apinata_core::{ScriptDecision, ScriptTrust, TrustError, TrustStore};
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

#[test]
fn a_held_lock_makes_a_host_decision_busy_and_changes_nothing() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("trusted-hosts.json");
    TrustStore::update(&file, |s| s.deny(coll.path(), "a.example")).unwrap();
    let before = fs::read(&file).unwrap();

    let lock = hold(&file);
    let (path, root) = (file.clone(), coll.path().to_path_buf());
    let started = Instant::now();
    let got = within_limit(move || TrustStore::update(path, |s| s.trust(&root, "a.example")));
    assert!(started.elapsed() >= Duration::from_secs(2), "gave up early");
    assert_busy(&got, &file);
    assert_eq!(fs::read(&file).unwrap(), before);
    lock.unlock().unwrap();
}

// The sleep holds every writer between its load and its save, so without the lock all of them
// read the same empty file and only the last save survives.
#[test]
fn concurrent_host_updates_keep_every_change() {
    use std::sync::{Arc, Barrier};
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("trusted-hosts.json");
    let writers = 8;
    let barrier = Arc::new(Barrier::new(writers));
    let handles: Vec<_> = (0..writers)
        .map(|n| {
            let (file, root, barrier) = (file.clone(), coll.path().to_path_buf(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                TrustStore::update(&file, |s| {
                    std::thread::sleep(Duration::from_millis(20));
                    s.deny(&root, &format!("h{n}.example"))
                })
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
    let back = TrustStore::load(&file).unwrap();
    assert_eq!(back.denied(coll.path()).len(), writers);
}

#[test]
fn a_failed_or_empty_change_writes_nothing() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("trusted-hosts.json");
    let failed = TrustStore::update(&file, |s| {
        s.trust(coll.path(), "a.example")?;
        s.trust(coll.path(), "exa mple")
    });
    assert!(
        matches!(failed, Err(TrustError::InvalidHost { .. })),
        "{failed:?}"
    );
    let listed = TrustStore::update(&file, |s| Ok(s.remove(coll.path(), "a.example")));
    assert_eq!(listed, Ok(false));
    assert!(!file.exists());

    fs::write(&file, "{ broken").unwrap();
    let mut ran = false;
    let failed = TrustStore::update(&file, |_| {
        ran = true;
        Ok(())
    });
    assert!(
        matches!(failed, Err(TrustError::Malformed { .. })),
        "{failed:?}"
    );
    assert!(!ran, "a file that failed to load is never changed");
    assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
}

// Saving would lay the file out afresh, so a host already listed must cost no write.
#[test]
fn trusting_a_listed_host_leaves_a_hand_formatted_file_alone() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("trusted-hosts.json");
    let root = fs::canonicalize(coll.path()).unwrap();
    let root = serde_json::to_string(root.to_str().unwrap()).unwrap();
    let by_hand = format!(
        "{{ \"version\": 1,\n\n \"collections\": {{ {root}: {{\n\
         \"denied\": [], \"trusted\": [ \"a.example\" ] }} }} }}"
    );
    fs::write(&file, &by_hand).unwrap();
    let listed = TrustStore::load(&file).unwrap();
    assert!(listed.is_trusted(coll.path(), "a.example"));

    TrustStore::update(&file, |s| s.trust(coll.path(), "a.example")).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), by_hand);
}

const HOLDER_DIR: &str = "APINATA_TEST_TRUST_LOCK_DIR";

// The other program of the test below: with the variable set it takes both locks, says so and
// keeps them until it is killed. Run on its own, it does nothing.
#[test]
fn child_holds_both_locks() {
    let Some(dir) = std::env::var_os(HOLDER_DIR) else {
        return;
    };
    let dir = Path::new(&dir);
    let _hosts = hold(&dir.join("trusted-hosts.json"));
    let _scripts = hold(&dir.join("script-trust.json"));
    fs::write(dir.join("held"), "").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

/// Kills the holder when the test ends, passed or failed.
struct Holder(std::process::Child);

impl Holder {
    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.kill();
    }
}

#[test]
fn a_killed_program_frees_both_locks() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let hosts = state.path().join("trusted-hosts.json");
    let scripts = state.path().join("script-trust.json");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["trust_lock::child_holds_both_locks", "--exact"])
        .env(HOLDER_DIR, state.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut holder = Holder(child);
    let limit = Instant::now() + HANGS;
    while !state.path().join("held").exists() {
        assert!(Instant::now() < limit, "the child never took the locks");
        std::thread::sleep(Duration::from_millis(20));
    }

    let deny = || TrustStore::update(&hosts, |s| s.deny(coll.path(), "a.example"));
    let block = || {
        ScriptTrust::update(&scripts, |t| {
            t.set_decision(coll.path(), Some(ScriptDecision::Blocked))
        })
    };
    assert_busy(&deny(), &hosts);
    assert_busy(&block(), &scripts);
    holder.kill();
    // Windows may free a dead program's locks a while after it ends.
    let limit = Instant::now() + HANGS;
    let settled = |write: &dyn Fn() -> Result<(), TrustError>| {
        loop {
            match write() {
                Err(TrustError::Busy { .. }) if Instant::now() < limit => {}
                got => return got,
            }
        }
    };
    settled(&deny).unwrap();
    settled(&block).unwrap();
    assert!(
        TrustStore::load(&hosts)
            .unwrap()
            .is_denied(coll.path(), "a.example")
    );
    assert_eq!(
        ScriptTrust::load(&scripts).unwrap().decision(coll.path()),
        Some(ScriptDecision::Blocked)
    );
}
