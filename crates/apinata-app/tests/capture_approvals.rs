//! The approvals model's capture queue: filed requests become prompts; only allow writes a grant.

use apinata_app::approvals::{Approvals, CapturePrompt};
use apinata_core::{ApprovalInbox, CAPTURE_REQUEST_TTL, CaptureRequest, Filing, TrustStore};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

struct Fx {
    state: TempDir,
    coll: TempDir,
}

impl Fx {
    fn new() -> Fx {
        let coll = TempDir::new().unwrap();
        fs::write(
            coll.path().join("opencollection.yml"),
            "opencollection: 1.0.0\n",
        )
        .unwrap();
        Fx {
            state: TempDir::new().unwrap(),
            coll,
        }
    }
    fn inbox(&self) -> ApprovalInbox {
        ApprovalInbox::new(self.state.path().join("approvals"))
    }
    fn trust_file(&self) -> PathBuf {
        self.state.path().join("trusted-hosts.json")
    }
    fn req(&self) -> CaptureRequest {
        CaptureRequest::new(&["api.example.com"], 10, None).unwrap()
    }
    fn file(&self) -> PathBuf {
        let store = TrustStore::empty(self.trust_file());
        match self
            .inbox()
            .request_capture(&store, self.coll.path(), &self.req())
            .unwrap()
        {
            Filing::Written(p) => p,
            other => panic!("expected a file, got {other:?}"),
        }
    }
}

fn model(cx: &mut TestAppContext, fx: &Fx) -> Entity<Approvals> {
    let m = cx.new(|cx| Approvals::new(fx.trust_file(), fx.inbox().dir().to_path_buf(), cx));
    cx.run_until_parked();
    m
}

fn queue(cx: &mut TestAppContext, m: &Entity<Approvals>) -> Vec<CapturePrompt> {
    m.read_with(cx, |a, _| a.capture_queue().to_vec())
}

#[gpui_kit::test]
fn a_filed_request_becomes_one_prompt(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file();
    let m = model(cx, &fx);
    let q = queue(cx, &m);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].hosts, vec!["api.example.com".to_owned()]);
    assert_eq!(q[0].minutes, 10);
    assert_eq!(q[0].collection, fs::canonicalize(fx.coll.path()).unwrap());
    assert!(
        m.read_with(cx, |a, _| a.queue().is_empty()),
        "no host prompt"
    );
}

#[gpui_kit::test]
fn allow_writes_a_grant_the_filer_can_take_once(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let entry = fx.file();
    let m = model(cx, &fx);
    let p = queue(cx, &m).remove(0);
    m.update(cx, |a, cx| a.allow_capture(&p, cx)).unwrap();
    cx.run_until_parked();
    assert!(queue(cx, &m).is_empty());
    assert!(!fx.trust_file().exists(), "no lasting trust");
    assert!(
        fx.inbox()
            .take_capture_grant(&entry, fx.coll.path(), &fx.req())
            .unwrap()
    );
}

#[gpui_kit::test]
fn allow_after_the_request_is_gone_fails_and_grants_nothing(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let entry = fx.file();
    let m = model(cx, &fx);
    let p = queue(cx, &m).remove(0);
    fs::remove_file(&entry).unwrap();
    let allowed = m.update(cx, |a, cx| a.allow_capture(&p, cx));
    cx.run_until_parked();
    assert!(allowed.is_err(), "a withdrawn request is not granted");
    assert!(queue(cx, &m).is_empty());
    assert!(
        !fx.inbox()
            .take_capture_grant(&entry, fx.coll.path(), &fx.req())
            .unwrap()
    );
}

#[gpui_kit::test]
fn dismiss_removes_the_request_and_grants_nothing(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let entry = fx.file();
    let m = model(cx, &fx);
    let p = queue(cx, &m).remove(0);
    m.update(cx, |a, cx| a.dismiss_capture(&p, cx));
    cx.run_until_parked();
    assert!(queue(cx, &m).is_empty());
    assert!(fx.inbox().pending_captures().unwrap().is_empty());
    assert!(
        !fx.inbox()
            .take_capture_grant(&entry, fx.coll.path(), &fx.req())
            .unwrap()
    );
}

#[gpui_kit::test]
fn a_stale_request_is_not_shown(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let entry = fx.file();
    fs::File::options()
        .write(true)
        .open(&entry)
        .unwrap()
        .set_modified(SystemTime::now() - CAPTURE_REQUEST_TTL - Duration::from_secs(60))
        .unwrap();
    let m = model(cx, &fx);
    assert!(queue(cx, &m).is_empty());
}

#[gpui_kit::test]
fn a_request_filed_later_is_picked_up_on_refresh(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let m = model(cx, &fx);
    fx.file();
    m.update(cx, |a, cx| a.refresh(cx));
    cx.run_until_parked();
    assert_eq!(queue(cx, &m).len(), 1);
}
