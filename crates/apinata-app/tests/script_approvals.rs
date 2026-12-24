//! Script approvals filed by the MCP server: shown with the current text, approved by hash,
//! dismissed without a record, and dropped when the text changed.

use crate::support;

use apinata_app::approvals::{Approvals, ScriptPrompt};
use apinata_core::{ApprovalInbox, ScriptDecision, ScriptTrust, script_hash};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use support::*;
use tempfile::TempDir;

const CODE: &str = "const t = 'dotenv-secret-123'";

struct Fx {
    state: TempDir,
    col: TempDir,
}

impl Fx {
    fn new() -> Fx {
        let a = format!(
            "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{CODE}\"\n",
            request("a", "http://127.0.0.1:9/ok")
        );
        Fx {
            state: TempDir::new().unwrap(),
            col: write_tree(&[
                ("opencollection.yml", ROOT),
                (".env", "TOKEN=dotenv-secret-123\n"),
                ("a.yml", &a),
            ]),
        }
    }
    fn trust_file(&self) -> PathBuf {
        self.state.path().join("script-trust.json")
    }
    fn inbox(&self) -> ApprovalInbox {
        ApprovalInbox::new(self.state.path().join("approvals"))
    }
    fn trust(&self) -> ScriptTrust {
        ScriptTrust::load(self.trust_file()).unwrap()
    }
    fn file(&self, hashes: &[String]) {
        let trust = ScriptTrust::empty(self.trust_file());
        self.inbox()
            .request_scripts(&trust, self.col.path(), "a.yml", hashes)
            .unwrap();
    }
    fn model(&self, cx: &mut TestAppContext) -> Entity<Approvals> {
        let hosts = self.state.path().join("trusted-hosts.json");
        let inbox = self.state.path().join("approvals");
        let script_trust = self.trust_file();
        let model = cx.new(|cx| {
            let mut a = Approvals::new(hosts, inbox, cx);
            a.set_script_trust(script_trust, cx);
            a
        });
        cx.run_until_parked();
        model
    }
}

#[gpui_kit::test]
fn a_filed_request_shows_only_current_unapproved_texts_masked(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash(CODE), script_hash("gone")]);
    let model = fx.model(cx);
    let queue = model.read_with(cx, |a, _| a.script_queue().to_vec());
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].request, "a.yml");
    let texts: Vec<&str> = queue[0]
        .texts
        .iter()
        .map(|(_, t)| t.text.as_str())
        .collect();
    assert_eq!(texts, [CODE]);
    assert_eq!(queue[0].texts[0].1.shown, "const t = '<secret>'");
}

#[gpui_kit::test]
fn approving_allows_the_collection_and_clears_the_entry(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash(CODE)]);
    let model = fx.model(cx);
    let prompt = model.read_with(cx, |a, _| a.script_queue()[0].clone());
    model
        .update(cx, |a, cx| a.approve_scripts(&prompt, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        fx.trust().decision(fx.col.path()),
        Some(ScriptDecision::Allowed)
    );
    assert!(fx.trust().is_approved(fx.col.path(), &script_hash(CODE)));
    assert!(fx.inbox().pending_scripts().unwrap().is_empty());
    assert!(model.read_with(cx, |a, _| a.script_queue().is_empty()));
}

#[gpui_kit::test]
fn dismissing_records_nothing_and_clears_the_entry(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash(CODE)]);
    let model = fx.model(cx);
    let prompt = model.read_with(cx, |a, _| a.script_queue()[0].clone());
    model.update(cx, |a, cx| a.dismiss_scripts(&prompt, cx));
    cx.run_until_parked();
    assert!(!fx.trust_file().exists());
    assert!(fx.inbox().pending_scripts().unwrap().is_empty());
}

#[gpui_kit::test]
fn a_dismissal_that_cannot_delete_the_entry_sets_it_aside(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash(CODE)]);
    let model = fx.model(cx);
    let prompt = model.read_with(cx, |a, _| a.script_queue()[0].clone());
    let inbox = fx.state.path().join("approvals");
    let guard = crate::support::ModeGuard::set(&inbox, 0o555);
    model.update(cx, |a, cx| a.dismiss_scripts(&prompt, cx));
    cx.run_until_parked();
    let still_filed = fx.inbox().pending_scripts().unwrap().len();
    guard.restore();
    assert_eq!(still_filed, 1);
    assert!(model.read_with(cx, |a, _| a.script_queue().is_empty()));
}

#[gpui_kit::test]
fn approved_texts_of_an_undecided_collection_are_still_shown(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let mut trust = ScriptTrust::empty(fx.trust_file());
    trust.approve(fx.col.path(), [script_hash(CODE)]);
    trust.save().unwrap();
    fx.file(&[script_hash(CODE)]);
    let model = fx.model(cx);
    let queue = model.read_with(cx, |a, _| a.script_queue().to_vec());
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].texts[0].1.text, CODE);
}

#[gpui_kit::test]
fn an_entry_whose_texts_all_changed_is_deleted_without_a_prompt(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash("old text")]);
    let model = fx.model(cx);
    assert!(model.read_with(cx, |a, _| a.script_queue().is_empty()));
    assert!(fx.inbox().pending_scripts().unwrap().is_empty());
}

#[gpui_kit::test]
fn the_dialog_shows_the_text_and_only_approve_approves(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let s = started_with(cx, &fx.col, |paths| {
        let trust = ScriptTrust::empty(&paths.script_trust);
        ApprovalInbox::new(&paths.approvals)
            .request_scripts(&trust, fx.col.path(), "a.yml", &[script_hash(CODE)])
            .unwrap();
    });
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-approval-text"));
    assert!(present(cx, s.win, "script-approval-dismiss-hint"));
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    let trust = ScriptTrust::load(s.files.path().join("script-trust.json")).unwrap();
    assert_eq!(trust.decision(&s.root), None);
    let inbox = ApprovalInbox::new(s.files.path().join("approvals"));
    inbox
        .request_scripts(&trust, &s.root, "a.yml", &[script_hash(CODE)])
        .unwrap();
    cx.update(|cx| {
        let approvals = cx.global::<apinata_app::app::AppState>().approvals.clone();
        approvals.update(cx, |a, cx| a.refresh(cx));
    });
    cx.run_until_parked();
    frame(cx, s.win);
    // The text holds a secret value, so Approve shows only once the reveal shows it whole.
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("script-approval-approve", cx))
        .unwrap();
    frame(cx, s.win);
    let trust = ScriptTrust::load(s.files.path().join("script-trust.json")).unwrap();
    assert!(trust.is_approved(&s.root, &script_hash(CODE)));
}

#[gpui_kit::test]
fn enter_dismisses_the_dialog_and_deletes_the_entry(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let s = started_with(cx, &fx.col, |paths| {
        let trust = ScriptTrust::empty(&paths.script_trust);
        ApprovalInbox::new(&paths.approvals)
            .request_scripts(&trust, fx.col.path(), "a.yml", &[script_hash(CODE)])
            .unwrap();
    });
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(
        s.shell
            .read_with(cx, |sh, _| sh.script_approval_shown().is_some())
    );
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-approval-text"));
    assert!(
        s.shell
            .read_with(cx, |sh, _| sh.script_approval_shown().is_none())
    );
    let inbox = ApprovalInbox::new(s.files.path().join("approvals"));
    assert!(inbox.pending_scripts().unwrap().is_empty());
}

#[test]
fn script_text_keeps_its_lines_and_marks_hidden_characters() {
    use apinata_app::script_prompt::untrusted_lines;
    assert_eq!(
        untrusted_lines("a\r\n\tb\u{202e}c\u{fe0f}"),
        ["a", "    b\u{fffd}c\u{fffd}"]
    );
}

#[test]
fn a_string_literal_of_variation_selectors_or_tags_shows_a_mark_for_each() {
    use apinata_app::script_prompt::untrusted_lines;
    // Bytes smuggled as selectors after a visible character, and as tag characters.
    let payload: String = ['\u{fe00}', '\u{fe0f}', '\u{e0100}', '\u{e01ef}']
        .iter()
        .collect();
    let tags: String = ['\u{e0001}', '\u{e0041}', '\u{e007f}'].iter().collect();
    let text = format!("const a = 'x{payload}';\nconst b = '{tags}';");
    assert_eq!(
        untrusted_lines(&text),
        [
            "const a = 'x\u{fffd}\u{fffd}\u{fffd}\u{fffd}';",
            "const b = '\u{fffd}\u{fffd}\u{fffd}';"
        ]
    );
}

#[gpui_kit::test]
fn a_secret_environment_value_from_the_store_is_masked(cx: &mut TestAppContext) {
    // The entry names no environment, so every environment's secrets must be masked.
    const ENV_CODE: &str = "const t = 'env-secret-456'";
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{ENV_CODE}\"\n",
        request("a", "http://127.0.0.1:9/ok")
    );
    let dev = "name: dev\nvariables:\n  - secret: true\n    name: token\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("a.yml", &a),
    ]);
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    let key = apinata_core::Collection::open(col.path())
        .unwrap()
        .secret_key("dev", "token");
    apinata_core::SecretStore::set(store.as_ref(), &key, "env-secret-456").unwrap();
    let s = started_with_store(cx, &col, store);
    let trust = ScriptTrust::empty(s.files.path().join("script-trust.json"));
    ApprovalInbox::new(s.files.path().join("approvals"))
        .request_scripts(&trust, &s.root, "a.yml", &[script_hash(ENV_CODE)])
        .unwrap();
    let approvals = cx.update(|cx| cx.global::<apinata_app::app::AppState>().approvals.clone());
    approvals.update(cx, |a, cx| a.refresh(cx));
    cx.run_until_parked();
    let queue = approvals.read_with(cx, |a, _| a.script_queue().to_vec());
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].texts[0].1.shown, "const t = '<secret>'");
}

#[gpui_kit::test]
fn approve_is_the_rightmost_button_after_the_hint(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let s = started_with(cx, &fx.col, |paths| {
        let trust = ScriptTrust::empty(&paths.script_trust);
        ApprovalInbox::new(&paths.approvals)
            .request_scripts(&trust, fx.col.path(), "a.yml", &[script_hash(CODE)])
            .unwrap();
    });
    cx.run_until_parked();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        let footer = w.find("dialog-footer").bounds();
        let hint = w.find("script-approval-dismiss-hint").bounds();
        let deny = w.find("script-approval-deny").bounds();
        let approve = w.find("script-approval-approve").bounds();
        assert!(hint.right() <= deny.left() && deny.right() < approve.left());
        assert_eq!(approve.right(), footer.right());
    })
    .unwrap();
}

// A collection deep in folders, in a narrow window: the path line keeps the collection's own
// folder in view and carries the whole path in its label and tooltip.
#[gpui_kit::test]
fn a_long_collection_path_keeps_its_folder_name_and_shows_whole_on_hover(cx: &mut TestAppContext) {
    let rel: Vec<String> = (0..5)
        .map(|i| format!("a-rather-long-folder-name-{i}"))
        .chain(["the-collection-folder".to_owned()])
        .collect();
    let rel = rel.join("/");
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{CODE}\"\n",
        request("a", "http://127.0.0.1:9/ok")
    );
    let deep = write_tree(&[
        (&format!("{rel}/opencollection.yml"), ROOT),
        (&format!("{rel}/a.yml"), &a),
    ]);
    let root = std::fs::canonicalize(deep.path().join(&rel)).unwrap();
    let s = started_with_session(cx, &[&root]);
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(640.), gpui_kit::px(600.)));
    let trust = ScriptTrust::empty(s.files.path().join("script-trust.json"));
    ApprovalInbox::new(s.files.path().join("approvals"))
        .request_scripts(&trust, &root, "a.yml", &[script_hash(CODE)])
        .unwrap();
    cx.update(|cx| {
        let approvals = cx.global::<apinata_app::app::AppState>().approvals.clone();
        approvals.update(cx, |a, cx| a.refresh(cx));
    });
    cx.run_until_parked();
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(present(cx, s.win, "script-approval-text"));
    let (shown, label, fits) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let e = w.find("script-approval-collection-path");
            let shown = e.value().map(str::to_owned).unwrap_or_default();
            let size = apinata_app::style::resolve(apinata_app::style::TEXT_SMALL, w);
            let fits = apinata_app::path_display::measurer(w, size)(&shown)
                <= f32::from(e.bounds().size.width);
            (shown, e.label().map(str::to_owned), fits)
        })
        .unwrap();
    assert!(shown.ends_with("/the-collection-folder"), "{shown}");
    assert!(shown.contains('…'), "{shown}");
    assert!(fits, "{shown}");
    let full = root.display().to_string();
    assert_eq!(label.as_deref(), Some(full.as_str()));
    cx.update_window(s.win, |_, w, cx| {
        w.hover("script-approval-collection-path", cx)
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    frame(cx, s.win);
    let tip = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("script-approval-collection-path-tooltip")
                .and_then(|t| t.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(tip, Some(full));
}

// Starts the app with an agent's request to run `code` filed for `col`, so the prompt is open.
fn prompted(cx: &mut TestAppContext, col: &TempDir, code: &str) -> Started {
    let s = started_with(cx, col, |paths| {
        let trust = ScriptTrust::empty(&paths.script_trust);
        ApprovalInbox::new(&paths.approvals)
            .request_scripts(&trust, col.path(), "a.yml", &[script_hash(code)])
            .unwrap();
    });
    cx.run_until_parked();
    frame(cx, s.win);
    s
}

fn code_label(cx: &mut TestAppContext, s: &Started) -> String {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(("script-grant-code", 0usize))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
    .unwrap_or_default()
}

fn approved(s: &Started, code: &str) -> bool {
    ScriptTrust::load(s.files.path().join("script-trust.json"))
        .unwrap()
        .is_approved(&s.root, &script_hash(code))
}

#[gpui_kit::test]
fn a_masked_script_is_approvable_only_after_the_reveal_shows_it_whole(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let s = prompted(cx, &fx.col, CODE);
    assert!(present(cx, s.win, "script-approval-text"));
    assert!(!present(cx, s.win, "script-approval-approve"));
    assert!(present(cx, s.win, "script-approval-deny"));
    let shown = code_label(cx, &s);
    assert!(shown.contains("<secret>"), "{shown}");
    assert!(!shown.contains("dotenv-secret-123"), "{shown}");
    cx.update_window(s.win, |_, w, cx| w.click("script-grant-reveal", cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(code_label(cx, &s), CODE);
    cx.update_window(s.win, |_, w, cx| w.click("script-approval-approve", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(approved(&s, CODE));
}

#[gpui_kit::test]
fn enter_before_the_reveal_does_not_approve_a_masked_script(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let s = prompted(cx, &fx.col, CODE);
    assert!(present(cx, s.win, "script-grant-reveal"));
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!present(cx, s.win, "script-approval-text"));
    assert!(!approved(&s, CODE));
}

#[gpui_kit::test]
fn an_unmasked_script_is_approvable_at_once(cx: &mut TestAppContext) {
    const PLAIN: &str = "bru.setVar('a', 1)";
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{PLAIN}\"\n",
        request("a", "http://127.0.0.1:9/ok")
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)]);
    let s = prompted(cx, &col, PLAIN);
    assert!(!present(cx, s.win, "script-grant-reveal"));
    assert_eq!(code_label(cx, &s), PLAIN);
    cx.update_window(s.win, |_, w, cx| w.click("script-approval-approve", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(approved(&s, PLAIN));
}

#[gpui_kit::test]
fn a_busy_trust_file_keeps_the_script_request_queued(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.file(&[script_hash(CODE)]);
    let model = fx.model(cx);
    let prompt = model.read_with(cx, |a, _| a.script_queue()[0].clone());
    let lock = hold_lock(&fx.trust_file());
    let failed = model.update(cx, |a, cx| a.approve_scripts(&prompt, cx));
    assert_eq!(failed, Err(busy_text(&fx.trust_file())));
    assert_eq!(model.read_with(cx, |a, _| a.script_queue().len()), 1);
    // A fresh read of the inbox must not drop it either.
    model.update(cx, |a, cx| a.refresh(cx));
    cx.run_until_parked();
    assert_eq!(model.read_with(cx, |a, _| a.script_queue().len()), 1);

    lock.release();
    model
        .update(cx, |a, cx| a.approve_scripts(&prompt, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(fx.trust().is_approved(fx.col.path(), &script_hash(CODE)));
    assert!(model.read_with(cx, |a, _| a.script_queue().is_empty()));
}

#[gpui_kit::test]
fn a_busy_trust_file_reopens_the_script_dialog_and_asks_again(cx: &mut TestAppContext) {
    // The script holds a secret, so each opening of the dialog needs the reveal before Approve.
    fn approve(cx: &mut TestAppContext, s: &Started) {
        for id in ["script-grant-reveal", "script-approval-approve"] {
            cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
            cx.run_until_parked();
            frame(cx, s.win);
        }
    }
    fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    }
    fn shown(cx: &mut TestAppContext, s: &Started) -> Option<ScriptPrompt> {
        s.shell
            .read_with(cx, |sh, _| sh.script_approval_shown().cloned())
    }
    let fx = Fx::new();
    let s = prompted(cx, &fx.col, CODE);
    let asked = shown(cx, &s).expect("a prompt");
    let file = s.files.path().join("script-trust.json");
    let lock = hold_lock(&file);
    approve(cx, &s);
    let notices: Vec<String> = cx.update(|cx| {
        let log = apinata_app::notice_log::log(cx);
        log.read(cx).records().map(|r| r.text.to_string()).collect()
    });
    let text = format!("Could not save the script approvals: {}", busy_text(&file));
    assert!(notices.contains(&text), "{notices:?}");
    assert!(!approved(&s, CODE), "nothing was written");
    assert!(dialog_open(cx, &s), "the dialog opens again");
    assert_eq!(shown(cx, &s), Some(asked), "for the same request");

    lock.release();
    approve(cx, &s);
    assert!(approved(&s, CODE));
    // A second dialog would make the clicks above ambiguous, or still be open here.
    assert!(!dialog_open(cx, &s), "exactly one dialog was open");
    assert_eq!(shown(cx, &s), None);
}
