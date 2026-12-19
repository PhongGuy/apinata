//! Every single-line input marks hidden characters unless it is a search box or a password
//! that can never be shown: a source check that no input is made unwatched without a reason,
//! and the fields of the forms that have no test file of their own for it. A secret field
//! with an eye is watched, and marks only while it is shown.

use crate::support;
use crate::support::Opened as _;

use apinata_app::auth_section::{AuthMode, AuthSection};
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::*;

/// Why a file may still make an input itself and not through `hidden_tokens::input`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Why {
    /// The file watches the input where it makes it and keeps the subscription.
    Watched,
    /// Masked for good, with no eye to show it: nothing may describe what it holds.
    Secret,
    /// A search or filter box: its text is never stored, sent or used to name anything.
    Search,
}

// Each file that calls `InputState::new`, how many times, and why those inputs are not made
// by `hidden_tokens::input`. A file with two kinds has two rows. The certificate fields of
// network_section.rs count as watched: the file watches all four, the masked passphrase
// included.
const MADE_BY_HAND: &[(&str, usize, Why)] = &[
    ("assertions_section.rs", 1, Why::Watched),
    ("cookie_jar.rs", 1, Why::Watched),
    ("env_table.rs", 2, Why::Watched),
    ("kv_table.rs", 1, Why::Watched),
    ("mcp_process_section.rs", 2, Why::Watched),
    ("network_section.rs", 2, Why::Watched),
    ("oauth2_editor.rs", 1, Why::Watched),
    ("request_editor.rs", 1, Why::Watched),
    ("runtime_vars.rs", 3, Why::Watched),
    ("variables_overview.rs", 1, Why::Watched),
    ("preferences.rs", 1, Why::Secret),
    ("team_join.rs", 1, Why::Secret),
    ("body_view.rs", 2, Why::Search),
    ("branch_dialog.rs", 1, Why::Search),
    ("console_view.rs", 1, Why::Search),
    ("cookie_jar.rs", 1, Why::Search),
    ("graphql_docs.rs", 1, Why::Search),
    ("preferences.rs", 1, Why::Search),
    ("response_pane.rs", 3, Why::Search),
    ("search_dialog.rs", 1, Why::Search),
    ("sidebar/mod.rs", 1, Why::Search),
    ("ws_log_view.rs", 1, Why::Search),
];

/// The code of `text` with comment lines and all whitespace removed, so a call split across
/// lines still reads as one run.
fn squashed(text: &str) -> String {
    (text.lines())
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::split_whitespace)
        .collect()
}

fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

/// A new input made with `InputState::new` fails here until it is made by
/// `hidden_tokens::input` (or `input_or_secret`) or its file gets a row saying why not.
#[test]
fn no_source_file_makes_an_unwatched_input_without_a_reason() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut bad = Vec::new();
    let mut seen = Vec::new();
    for file in files {
        let name = (file.strip_prefix(&src).unwrap().to_string_lossy()).replace('\\', "/");
        // The two makers every other file goes through.
        if name == "hidden_tokens.rs" {
            continue;
        }
        let code = squashed(&std::fs::read_to_string(&file).unwrap());
        let made = code.matches("InputState::new(").count();
        let rows: Vec<_> = (MADE_BY_HAND.iter())
            .filter(|(listed, _, _)| *listed == name)
            .collect();
        let allowed: usize = rows.iter().map(|(_, count, _)| count).sum();
        if made != allowed {
            bad.push(format!(
                "{name}: makes {made} inputs with InputState::new, {allowed} have a reason"
            ));
        }
        let watches = code.contains("hidden_tokens::watch(");
        if rows.iter().any(|(_, _, why)| *why == Why::Watched) && !watches {
            bad.push(format!(
                "{name}: listed as watching its inputs, but never watches"
            ));
        }
        seen.extend(rows.iter().map(|(listed, _, _)| *listed));
    }
    for (listed, _, _) in MADE_BY_HAND {
        if !seen.contains(listed) {
            bad.push(format!("{listed}: listed, but no such file"));
        }
    }
    assert!(
        bad.is_empty(),
        "make a single-line input with hidden_tokens::input so its hidden characters are \
         marked, or say why not in MADE_BY_HAND: {bad:#?}"
    );
}

#[gpui_kit::test]
fn an_input_made_watched_stays_watched_until_it_is_dropped(cx: &mut TestAppContext) {
    use apinata_app::hidden_tokens;
    support::init(cx);
    struct Blank;
    impl gpui_kit::Render for Blank {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Blank)
            })
        })
        .opened(cx)
        .unwrap();
    let made = |cx: &mut TestAppContext, secret: bool| {
        cx.update_window(win, |_, w, cx| {
            hidden_tokens::input_or_secret(secret, w, cx, |s| s.default_value("a\u{202e}b\u{1b}"))
        })
        .unwrap()
    };
    let plain = made(cx, false);
    assert_eq!(hidden_tokens(cx, &plain), rlo_token());
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&plain, cx)), 1);
    cx.update_window(win, |_, w, cx| {
        plain.update(cx, |input, cx| input.set_value("\u{1b}\u{1b}", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&plain, cx)), 2);

    // A secret is watched too. Masked, it is never asked for tokens, holds none and has no
    // count, through typing as well.
    let calls = hidden_tokens::set_tokens_calls();
    let secret = made(cx, true);
    let mask = |cx: &mut TestAppContext, on: bool| {
        cx.update_window(win, |_, w, cx| {
            secret.update(cx, |input, cx| input.set_masked(on, w, cx))
        })
        .unwrap();
    };
    let retype = |cx: &mut TestAppContext, text: &'static str| {
        cx.update_window(win, |_, w, cx| {
            secret.update(cx, |input, cx| input.set_value(text, w, cx))
        })
        .unwrap();
    };
    assert_eq!(hidden_tokens(cx, &secret), []);
    retype(cx, "c\u{202e}d\u{1b}\u{1b}");
    assert_eq!(hidden_tokens(cx, &secret), []);
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&secret, cx)), 0);
    assert_eq!(hidden_tokens::set_tokens_calls(), calls, "masked");

    // Shown, it is marked and counted like the plain one.
    mask(cx, false);
    assert_eq!(hidden_tokens(cx, &secret), rlo_token());
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&secret, cx)), 2);
    let shown = hidden_tokens::set_tokens_calls();
    assert_eq!(shown, calls + 1, "one marking for the reveal");

    // Masked again, the count is gone at once and typing asks for nothing.
    let counted = hidden_tokens::unmarked_entries();
    mask(cx, true);
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&secret, cx)), 0);
    cx.run_until_parked();
    assert_eq!(hidden_tokens::unmarked_entries(), counted - 1, "kept");
    retype(cx, "e\u{202e}f\u{1b}");
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&secret, cx)), 0);
    assert_eq!(hidden_tokens::set_tokens_calls(), shown, "masked again");
    mask(cx, false);
    assert_eq!(hidden_tokens(cx, &secret), rlo_token());
    assert_eq!(cx.read(|cx| hidden_tokens::unmarked(&secret, cx)), 1);
    drop(secret);
    cx.update(|_| {});

    let before = hidden_tokens::unmarked_entries();
    drop(plain);
    cx.update(|_| {});
    assert_eq!(hidden_tokens::unmarked_entries(), before - 1);
}

fn auth(cx: &mut TestAppContext, mode: AuthMode) -> AnyWindowHandle {
    let (win, host) = host_section(cx, AuthSection::new);
    let section: Entity<AuthSection> = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| s.set_mode(mode, w, cx))
    })
    .unwrap();
    frame(cx, win);
    win
}

// The fields of one auth mode: those that always mark hidden characters, then its secrets,
// which mark them only while shown.
fn assert_auth_marks(
    cx: &mut TestAppContext,
    mode: AuthMode,
    plain: &[&'static str],
    secret: &[&'static str],
) {
    let win = auth(cx, mode);
    for id in plain {
        reveal_in_section(cx, win, *id);
        assert_marks_hidden(cx, win, *id);
    }
    for id in secret {
        reveal_in_section(cx, win, *id);
        assert_secret_marks_only_while_shown(cx, win, *id);
    }
}

#[gpui_kit::test]
fn the_basic_and_ntlm_fields_mark_hidden_characters(cx: &mut TestAppContext) {
    assert_auth_marks(cx, AuthMode::Basic, &["auth-username"], &["auth-password"]);
    assert_auth_marks(
        cx,
        AuthMode::Ntlm,
        &["auth-username", "auth-domain"],
        &["auth-password"],
    );
}

#[gpui_kit::test]
fn the_token_and_key_fields_mark_hidden_characters(cx: &mut TestAppContext) {
    assert_auth_marks(cx, AuthMode::Bearer, &[], &["auth-token"]);
    assert_auth_marks(cx, AuthMode::ApiKey, &["auth-key"], &["auth-value"]);
}

#[gpui_kit::test]
fn the_signing_fields_mark_hidden_characters(cx: &mut TestAppContext) {
    assert_auth_marks(
        cx,
        AuthMode::AwsV4,
        &[
            "auth-aws-access-key-id",
            "auth-aws-service",
            "auth-aws-region",
        ],
        &["auth-aws-secret-access-key", "auth-aws-session-token"],
    );
    assert_auth_marks(
        cx,
        AuthMode::EdgeGrid,
        &["auth-eg-base-url", "auth-eg-max-body-size"],
        &["auth-eg-client-secret"],
    );
    assert_auth_marks(
        cx,
        AuthMode::Hawk,
        &["auth-hawk-auth-id", "auth-hawk-ext"],
        &["auth-hawk-auth-key"],
    );
    assert_auth_marks(
        cx,
        AuthMode::Asap,
        &["auth-asap-issuer", "auth-asap-key-id"],
        &["auth-asap-private-key"],
    );
}

#[gpui_kit::test]
fn the_jwt_and_oauth1_fields_mark_hidden_characters(cx: &mut TestAppContext) {
    assert_auth_marks(
        cx,
        AuthMode::Jwt,
        &["jwt-headers", "jwt-expires-in"],
        &["jwt-secret"],
    );
    assert_auth_marks(
        cx,
        AuthMode::OAuth1,
        &["oauth1-consumer-key", "oauth1-realm"],
        &["oauth1-consumer-secret", "oauth1-token-secret"],
    );
}

#[gpui_kit::test]
fn the_request_settings_numbers_mark_hidden_characters(cx: &mut TestAppContext) {
    use apinata_app::settings_section::{SettingsSection, TimeoutMode};
    let (win, host) = host_section(cx, SettingsSection::new);
    let section = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| {
            s.load(&apinata_core::RequestSettings::new(), w, cx);
            s.set_timeout_mode(TimeoutMode::Custom, w, cx)
        })
    })
    .unwrap();
    frame(cx, win);
    for id in ["set-timeout", "set-max-redirects"] {
        reveal_in_section(cx, win, id);
        assert_marks_hidden_ringed(cx, win, id);
    }
}

#[gpui_kit::test]
fn the_websocket_settings_numbers_mark_hidden_characters(cx: &mut TestAppContext) {
    use apinata_app::ws_settings_section::WsSettingsSection;
    let (win, _host) = host_section(cx, WsSettingsSection::new);
    for id in ["ws-timeout", "ws-keep-alive"] {
        assert_marks_hidden_ringed(cx, win, id);
    }
}

#[gpui_kit::test]
fn the_folder_tag_field_marks_hidden_characters(cx: &mut TestAppContext) {
    use apinata_app::config_editor::{ConfigEditor, ConfigSection, ConfigTarget};
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("users/folder.yml", &folder("users")),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, editor) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ConfigEditor::new(ws, root, ConfigTarget::Folder(ip("users")), w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    editor.update(cx, |e, cx| e.set_section(ConfigSection::Tags, cx));
    frame(cx, win);
    assert_marks_hidden(cx, win, "tag-text");
}

#[gpui_kit::test]
fn the_trusted_hosts_field_marks_hidden_characters(cx: &mut TestAppContext) {
    use apinata_app::trusted_hosts::TrustedHostsView;
    support::init(cx);
    let (state, coll) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (file, root) = (
        state.path().join("trusted-hosts.json"),
        coll.path().to_path_buf(),
    );
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| TrustedHostsView::new(file, root, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    assert_marks_hidden(cx, win, "hosts-add");
}

fn shell_with_tab(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/a")),
    ]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    (col, s)
}

fn focus_shell(cx: &mut TestAppContext, s: &Started) {
    use gpui_kit::Focusable as _;
    let handle = s.shell.read_with(cx, |v, cx| v.focus_handle(cx));
    cx.update_window(s.win, |_, w, cx| handle.focus(w, cx))
        .unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn the_replacement_field_marks_hidden_characters(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let (_col, s) = shell_with_tab(cx);
    focus_shell(cx, &s);
    cx.simulate_keystrokes(s.win, &key("shift-f"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("search-replace-toggle", cx))
        .unwrap();
    frame(cx, s.win);
    assert_marks_hidden(cx, s.win, "search-replace-input");
}

#[gpui_kit::test]
fn the_save_dialog_name_marks_hidden_characters(cx: &mut TestAppContext) {
    let (_col, s) = shell_with_tab(cx);
    focus_shell(cx, &s);
    cx.simulate_keystrokes(s.win, &key("n"));
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, &key("s"));
    frame(cx, s.win);
    assert_marks_hidden(cx, s.win, "save-draft-name");
}

#[gpui_kit::test]
fn the_custom_method_field_marks_hidden_characters(cx: &mut TestAppContext) {
    let req = request("p", "http://x/p").replace("method: GET", "method: PURGE");
    let col = write_tree(&[("opencollection.yml", ROOT), ("p.yml", &req)]);
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "p.yml");
    frame(cx, s.win);
    let editor = editor_of(cx, &s, tab);
    cx.update_window(s.win, |_, w, cx| {
        editor.update(cx, |e, cx| e.open_custom_method(w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    assert_marks_hidden_ringed(cx, s.win, "custom-method");
}

#[gpui_kit::test]
fn a_prompt_dialog_field_marks_hidden_characters(cx: &mut TestAppContext) {
    use apinata_app::prompt_vars::{PromptForm, PromptMemory, ask};
    struct Blank;
    impl gpui_kit::Render for Blank {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }
    support::init(cx);
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Blank)
            })
        })
        .opened(cx)
        .unwrap();
    let (labels, memory) = (vec!["code".to_owned()], PromptMemory::default());
    let _rx = cx
        .update_window(win, |_, w, cx| {
            let form = cx.new(|cx| PromptForm::new(&labels, &memory, w, cx));
            ask(form, w, cx)
        })
        .unwrap();
    frame(cx, win);
    assert_marks_hidden(cx, win, "prompt-var-0");
}
