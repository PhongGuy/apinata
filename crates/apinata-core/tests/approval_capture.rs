//! Version 3 capture requests and their one-shot grants in the approval inbox.

use apinata_core::{
    ApprovalInbox, CAPTURE_GRANT_TTL, CAPTURE_REQUEST_TTL, CaptureRequest, Filing, TrustError,
    TrustStore,
};
use std::fs;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    coll: TempDir,
    inbox: ApprovalInbox,
    store: TrustStore,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    Fixture {
        inbox: ApprovalInbox::new(tmp.path().join("approvals")),
        store: TrustStore::empty(tmp.path().join("trusted-hosts.json")),
        coll: TempDir::new().unwrap(),
        _tmp: tmp,
    }
}

fn req() -> CaptureRequest {
    CaptureRequest::new(
        &["API.example.com.", "localhost", "api.example.com"],
        10,
        Some("https://api.example.com"),
    )
    .unwrap()
}

fn written(filing: Filing) -> std::path::PathBuf {
    match filing {
        Filing::Written(p) => p,
        other => panic!("expected a file, got {other:?}"),
    }
}

fn age(path: &std::path::Path, by: Duration) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - by)
        .unwrap();
}

#[test]
fn a_request_normalises_sorts_and_dedupes_its_hosts() {
    assert_eq!(
        req().hosts,
        vec!["api.example.com".to_owned(), "localhost".to_owned()]
    );
}

#[test]
fn invalid_requests_are_refused() {
    for bad in [
        CaptureRequest::new(&[], 10, None),
        CaptureRequest::new(&["http://a.test/x"], 10, None),
        CaptureRequest::new(&["a.test"], 0, None),
        CaptureRequest::new(&["a.test"], 61, None),
        CaptureRequest::new(&["a.test"], 10, Some("https://b.test")),
        CaptureRequest::new(&["a.test"], 10, Some("ftp://a.test")),
        CaptureRequest::new(&["a.test"], 10, Some("https://user:secret@a.test")),
        CaptureRequest::new(&["a.test"], 10, Some("https://user@a.test")),
        CaptureRequest::new(
            &["a.test"],
            10,
            Some(&format!("https://a.test/{}", "x".repeat(120))),
        ),
        CaptureRequest::new(
            &(0..17)
                .map(|i| format!("h{i}.test"))
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            10,
            None,
        ),
    ] {
        assert!(
            matches!(bad, Err(TrustError::InvalidCapture { .. })),
            "{bad:?}"
        );
    }
}

#[test]
fn a_request_writes_a_version_3_entry_that_reads_back() {
    let f = fixture();
    let path = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(json["version"], 3);
    assert_eq!(json["kind"], "capture");
    assert_eq!(json["minutes"], 10);
    let pending = f.inbox.pending_captures().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request, req());
    assert_eq!(
        pending[0].collection,
        fs::canonicalize(f.coll.path()).unwrap()
    );
    assert!(
        f.inbox.pending().unwrap().is_empty(),
        "version 1 reader skips it"
    );
    assert!(
        f.inbox.pending_scripts().unwrap().is_empty(),
        "version 2 reader skips it"
    );
}

#[test]
fn an_identical_request_from_this_process_is_pending_and_a_different_one_is_filed() {
    let f = fixture();
    written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    assert_eq!(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
        Filing::Pending
    );
    let other = CaptureRequest::new(&["api.example.com"], 5, None).unwrap();
    written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &other)
            .unwrap(),
    );
}

#[test]
fn an_identical_entry_from_another_process_is_not_reused() {
    let f = fixture();
    let first = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    let foreign = f.inbox.dir().join("1-1.json");
    fs::rename(&first, &foreign).unwrap();
    written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
}

#[test]
fn a_stale_own_entry_is_replaced_and_hidden() {
    let f = fixture();
    let old = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    age(&old, CAPTURE_REQUEST_TTL + Duration::from_secs(60));
    assert!(
        f.inbox.pending_captures().unwrap().is_empty(),
        "stale entries are not shown"
    );
    let new = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    assert!(!old.exists() && new.exists());
}

#[test]
fn a_denied_host_files_nothing() {
    let mut f = fixture();
    f.store.deny(f.coll.path(), "localhost").unwrap();
    assert_eq!(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
        Filing::Denied
    );
    assert!(f.inbox.pending_captures().unwrap().is_empty());
}

#[test]
fn unknown_fields_and_bad_values_are_skipped() {
    let f = fixture();
    fs::create_dir_all(f.inbox.dir()).unwrap();
    let coll = fs::canonicalize(f.coll.path()).unwrap();
    let c = coll.to_string_lossy();
    for (name, body) in [
        (
            "1-1.json",
            format!(
                r#"{{"version":3,"kind":"capture","collection":"{c}","hosts":["a.test"],"minutes":10,"requested_at":"x","extra":1}}"#
            ),
        ),
        (
            "1-2.json",
            format!(
                r#"{{"version":3,"kind":"capture","collection":"{c}","hosts":["a.test"],"minutes":99,"requested_at":"x"}}"#
            ),
        ),
        (
            "1-3.json",
            format!(
                r#"{{"version":3,"kind":"capture","collection":"{c}","hosts":["B.test"],"minutes":10,"requested_at":"x"}}"#
            ),
        ),
        (
            "1-4.json",
            format!(
                r#"{{"version":3,"kind":"scripts","collection":"{c}","hosts":["a.test"],"minutes":10,"requested_at":"x"}}"#
            ),
        ),
    ] {
        fs::write(f.inbox.dir().join(name), body).unwrap();
    }
    assert!(f.inbox.pending_captures().unwrap().is_empty());
}

#[test]
fn remove_and_prune_cover_capture_entries() {
    let f = fixture();
    let a = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    let approval = f.inbox.pending_captures().unwrap().remove(0);
    assert!(f.inbox.remove_capture(&approval).unwrap());
    assert!(!a.exists());
    assert!(!f.inbox.remove_capture(&approval).unwrap(), "already gone");
    let b = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    age(&b, CAPTURE_REQUEST_TTL + Duration::from_secs(60));
    assert_eq!(
        f.inbox.prune(Duration::from_secs(7 * 86_400)).unwrap(),
        1,
        "past the TTL"
    );
}

fn date_ahead(path: &std::path::Path, by: Duration) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() + by)
        .unwrap();
}

#[test]
fn an_entry_dated_past_the_clock_skew_is_hidden_and_pruned() {
    let f = fixture();
    let entry = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    date_ahead(&entry, Duration::from_secs(60));
    assert_eq!(
        f.inbox.pending_captures().unwrap().len(),
        1,
        "a small skew is shown"
    );
    assert_eq!(f.inbox.prune(Duration::from_secs(7 * 86_400)).unwrap(), 0);
    date_ahead(&entry, Duration::from_secs(3600));
    assert!(
        f.inbox.pending_captures().unwrap().is_empty(),
        "dated an hour ahead is not shown"
    );
    assert_eq!(f.inbox.prune(Duration::from_secs(7 * 86_400)).unwrap(), 1);
    assert!(!entry.exists());
}

#[test]
fn a_host_request_dated_past_the_clock_skew_is_pruned() {
    let f = fixture();
    let entry = written(
        f.inbox
            .request(&f.store, f.coll.path(), "ahead.example", "a.yml")
            .unwrap(),
    );
    let week = Duration::from_secs(7 * 86_400);
    date_ahead(&entry, Duration::from_secs(60));
    assert_eq!(f.inbox.prune(week).unwrap(), 0, "a small skew is kept");
    date_ahead(&entry, Duration::from_secs(3600));
    assert_eq!(f.inbox.prune(week).unwrap(), 1);
    assert!(f.inbox.pending().unwrap().is_empty());
}

fn granted(f: &Fixture) -> std::path::PathBuf {
    let entry = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    let approval = f.inbox.pending_captures().unwrap().remove(0);
    f.inbox.grant_capture(&approval).unwrap();
    assert!(!entry.exists(), "granting removes the request");
    entry
}

#[test]
fn a_grant_is_taken_exactly_once() {
    let f = fixture();
    let entry = granted(&f);
    assert!(
        f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );
}

#[test]
fn a_grant_never_matches_other_arguments_collections_or_entries() {
    let f = fixture();
    let entry = granted(&f);
    let other = CaptureRequest::new(&["api.example.com"], 10, None).unwrap();
    let elsewhere = TempDir::new().unwrap();
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &other)
            .unwrap()
    );
    assert!(
        !f.inbox
            .take_capture_grant(&entry, elsewhere.path(), &req())
            .unwrap()
    );
    assert!(
        !f.inbox
            .take_capture_grant(&f.inbox.dir().join("1-1.json"), f.coll.path(), &req())
            .unwrap()
    );
    assert!(
        f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap(),
        "still there for the right call"
    );
}

#[test]
fn a_stale_or_extended_grant_is_refused() {
    let f = fixture();
    let entry = granted(&f);
    let grant = f
        .inbox
        .dir()
        .join("grants")
        .join(entry.file_name().unwrap());
    age(&grant, CAPTURE_GRANT_TTL + Duration::from_secs(1));
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );

    let entry = granted(&f);
    let grant = f
        .inbox
        .dir()
        .join("grants")
        .join(entry.file_name().unwrap());
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&grant).unwrap()).unwrap();
    json["extra"] = serde_json::json!(true);
    fs::write(&grant, json.to_string()).unwrap();
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );
}

#[test]
fn grants_are_never_read_as_requests_and_prune_drops_stale_ones() {
    let f = fixture();
    let entry = granted(&f);
    assert!(f.inbox.pending_captures().unwrap().is_empty());
    assert!(f.inbox.pending().unwrap().is_empty());
    let grant = f
        .inbox
        .dir()
        .join("grants")
        .join(entry.file_name().unwrap());
    age(&grant, CAPTURE_GRANT_TTL + Duration::from_secs(1));
    assert_eq!(f.inbox.prune(Duration::from_secs(7 * 86_400)).unwrap(), 1);
    assert!(!grant.exists());
}

#[test]
fn a_request_already_gone_is_not_granted() {
    let f = fixture();
    let entry = written(
        f.inbox
            .request_capture(&f.store, f.coll.path(), &req())
            .unwrap(),
    );
    let approval = f.inbox.pending_captures().unwrap().remove(0);
    assert!(f.inbox.remove_capture(&approval).unwrap());
    assert!(f.inbox.grant_capture(&approval).is_err());
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn a_linked_grant_is_refused() {
    let f = fixture();
    let entry = granted(&f);
    let grant = f
        .inbox
        .dir()
        .join("grants")
        .join(entry.file_name().unwrap());
    let real = f.inbox.dir().join("elsewhere.json");
    fs::rename(&grant, &real).unwrap();
    std::os::unix::fs::symlink(&real, &grant).unwrap();
    assert!(
        !f.inbox
            .take_capture_grant(&entry, f.coll.path(), &req())
            .unwrap()
    );
}

#[test]
fn prune_drops_a_grant_dated_in_the_future() {
    let f = fixture();
    let entry = granted(&f);
    let grant = f
        .inbox
        .dir()
        .join("grants")
        .join(entry.file_name().unwrap());
    fs::File::options()
        .write(true)
        .open(&grant)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .unwrap();
    assert_eq!(f.inbox.prune(Duration::from_secs(7 * 86_400)).unwrap(), 1);
    assert!(!grant.exists());
}
