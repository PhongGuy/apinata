//! The Emacs and Sublime key maps in the code editors: the Preferences choice, which binding
//! wins a chord inside an editor, and the edits the chords make.

use crate::support;

use apinata_app::body_section::BodySection;
use apinata_app::editor_keys::{EMACS_CONTEXT, SUBLIME_CONTEXT};
use apinata_app::settings::{EditorKeymap, Settings};
use apinata_core::BodySpec;
use gpui_kit::{AppContext as _, Entity, Focusable as _, KeyContext, Keystroke, TestAppContext};
use std::path::PathBuf;
use support::*;

#[test]
fn emacs_and_sublime_round_trip_by_name() {
    for (keymap, name) in [
        (EditorKeymap::Emacs, "emacs"),
        (EditorKeymap::Sublime, "sublime"),
    ] {
        let s = Settings {
            editor_keymap: keymap,
            ..Settings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(
            json.contains(&format!(r#""editor_keymap":"{name}""#)),
            "{json}"
        );
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.editor_keymap, keymap);
    }
}

// The action a chord resolves to inside a code editor, under the app's whole keymap, with the
// editor wrapped in `keymap_context` (none for the Default key map).
fn winner(cx: &mut TestAppContext, chord: &str, keymap_context: Option<&str>) -> Option<String> {
    cx.update(apinata_app::keymap::init);
    cx.update(|cx| {
        let mut stack: Vec<KeyContext> = ["Shell", "RequestEditor", "CodeEditor"]
            .iter()
            .map(|c| KeyContext::parse(c).unwrap())
            .collect();
        if let Some(c) = keymap_context {
            stack.push(KeyContext::parse(c).unwrap());
        }
        stack.push(KeyContext::parse("Input").unwrap());
        let keystroke = Keystroke::parse_with_os(chord, apinata_app::shortcuts::HOST_OS).unwrap();
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let (found, _) = keymap.bindings_for_input(&[keystroke], &stack);
        found.first().map(|b| b.action().name().to_string())
    })
}

#[gpui_kit::test]
fn emacs_chords_win_over_the_app_and_the_editor(cx: &mut TestAppContext) {
    let e = Some(EMACS_CONTEXT);
    for (chord, action) in [
        ("ctrl-a", "input::MoveHome"),
        ("ctrl-e", "input::MoveEnd"),
        ("ctrl-f", "input::MoveRight"),
        ("ctrl-b", "input::MoveLeft"),
        ("ctrl-n", "input::MoveDown"),
        ("ctrl-p", "input::MoveUp"),
        ("alt-f", "input::MoveToNextWord"),
        ("alt-b", "input::MoveToPreviousWord"),
        ("ctrl-d", "input::Delete"),
        ("alt-d", "input::DeleteToNextWordEnd"),
        ("alt-backspace", "input::DeleteToPreviousWordStart"),
        ("ctrl-k", "editor_keys::KillLine"),
        ("ctrl-y", "input::Paste"),
        ("ctrl-w", "input::Cut"),
        ("alt-w", "input::Copy"),
        ("ctrl-/", "input::Undo"),
        ("ctrl-v", "input::MovePageDown"),
        ("alt-v", "input::MovePageUp"),
        ("ctrl-g", "input::Escape"),
    ] {
        assert_eq!(winner(cx, chord, e).as_deref(), Some(action), "{chord}");
    }
    assert_eq!(
        winner(cx, &secondary("s"), e).as_deref(),
        Some("apinata::SaveRequest"),
        "save stays"
    );
}

#[gpui_kit::test]
fn sublime_chords_win_on_this_platform(cx: &mut TestAppContext) {
    let s = Some(SUBLIME_CONTEXT);
    let mac = cfg!(target_os = "macos");
    let (up, down) = if mac {
        ("ctrl-cmd-up", "ctrl-cmd-down")
    } else {
        ("ctrl-shift-up", "ctrl-shift-down")
    };
    for (chord, action) in [
        (secondary("shift-d"), "editor_keys::DuplicateLines"),
        ("ctrl-shift-k".into(), "editor_keys::DeleteLines"),
        (up.into(), "editor_keys::MoveLinesUp"),
        (down.into(), "editor_keys::MoveLinesDown"),
        (secondary("j"), "editor_keys::JoinLines"),
        (secondary("l"), "editor_keys::SelectLines"),
        (secondary("d"), "editor_keys::SelectNextOccurrence"),
    ] {
        assert_eq!(winner(cx, &chord, s).as_deref(), Some(action), "{chord}");
    }
}

#[gpui_kit::test]
fn the_default_key_map_keeps_the_app_and_editor_chords(cx: &mut TestAppContext) {
    assert_ne!(
        winner(cx, "ctrl-k", None).as_deref(),
        Some("editor_keys::KillLine")
    );
    assert_ne!(
        winner(cx, &secondary("d"), None).as_deref(),
        Some("editor_keys::SelectNextOccurrence")
    );
    assert_eq!(
        winner(cx, &secondary("l"), None).as_deref(),
        Some("apinata::FocusUrl")
    );
}

struct Body {
    win: gpui_kit::AnyWindowHandle,
    body: Entity<BodySection>,
}

// A body section holding `text` under `keymap`, its editor focused with the caret at `caret`.
fn body(cx: &mut TestAppContext, text: &str, keymap: EditorKeymap, caret: usize) -> Body {
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    cx.update(apinata_app::keymap::init);
    let body = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        body.update(cx, |s, cx| s.load(&BodySpec::Text(text.into()), w, cx));
        let keys = body.read(cx).keys().clone();
        keys.update(cx, |k, cx| k.set_keymap(keymap, cx));
        w.activate_window();
        let code = body.read(cx).code().clone();
        code.read(cx).focus_handle(cx).focus(w, cx);
        code.update(cx, |c, cx| c.set_selected_range(caret..caret, cx));
    })
    .unwrap();
    frame(cx, win);
    Body { win, body }
}

fn keys(cx: &mut TestAppContext, b: &Body, keys: &str) {
    cx.simulate_keystrokes(b.win, keys);
    frame(cx, b.win);
}

fn text(cx: &mut TestAppContext, b: &Body) -> String {
    b.body
        .read_with(cx, |s, cx| s.code().read(cx).value().to_string())
}

fn cursor(cx: &mut TestAppContext, b: &Body) -> usize {
    b.body.read_with(cx, |s, cx| s.code().read(cx).cursor())
}

#[gpui_kit::test]
fn emacs_moves_with_control_keys(cx: &mut TestAppContext) {
    let b = body(cx, "abc\ndef", EditorKeymap::Emacs, 1);
    keys(cx, &b, "ctrl-e");
    assert_eq!(cursor(cx, &b), 3);
    keys(cx, &b, "ctrl-a ctrl-n ctrl-f");
    assert_eq!(cursor(cx, &b), 5);
    keys(cx, &b, "ctrl-b ctrl-p");
    assert_eq!(cursor(cx, &b), 0);
    assert_eq!(text(cx, &b), "abc\ndef");
}

#[gpui_kit::test]
fn two_kills_in_a_row_land_on_the_clipboard_together(cx: &mut TestAppContext) {
    let b = body(cx, "abc\ndef", EditorKeymap::Emacs, 1);
    keys(cx, &b, "ctrl-k ctrl-k");
    assert_eq!(text(cx, &b), "adef");
    let clip = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(clip.as_deref(), Some("bc\n"));
    keys(cx, &b, "ctrl-e ctrl-y");
    assert_eq!(text(cx, &b), "adefbc\n");
}

#[gpui_kit::test]
fn sublime_select_next_then_typing_edits_every_match(cx: &mut TestAppContext) {
    let b = body(cx, "ab x ab x ab", EditorKeymap::Sublime, 0);
    let next = secondary("d");
    keys(cx, &b, &format!("{next} {next}"));
    keys(cx, &b, "z");
    assert_eq!(text(cx, &b), "z x z x ab");
}

#[gpui_kit::test]
fn sublime_duplicate_is_one_undo_step(cx: &mut TestAppContext) {
    let b = body(cx, "ab\ncd", EditorKeymap::Sublime, 1);
    keys(cx, &b, &secondary("shift-d"));
    assert_eq!(text(cx, &b), "ab\nab\ncd");
    assert_eq!(cursor(cx, &b), 4);
    keys(cx, &b, &secondary("z"));
    assert_eq!(text(cx, &b), "ab\ncd");
}

#[gpui_kit::test]
fn sublime_moves_and_joins_lines(cx: &mut TestAppContext) {
    let b = body(cx, "ab\ncd", EditorKeymap::Sublime, 4);
    let up = if cfg!(target_os = "macos") {
        "ctrl-cmd-up"
    } else {
        "ctrl-shift-up"
    };
    keys(cx, &b, up);
    assert_eq!(text(cx, &b), "cd\nab");
    keys(cx, &b, &secondary("j"));
    assert_eq!(text(cx, &b), "cd ab");
}

#[gpui_kit::test]
fn switching_the_key_map_changes_what_a_chord_does(cx: &mut TestAppContext) {
    let b = body(cx, "abc", EditorKeymap::Emacs, 3);
    keys(cx, &b, "ctrl-a");
    assert_eq!(cursor(cx, &b), 0);
    cx.update(|cx| {
        let keys = b.body.read(cx).keys().clone();
        keys.update(cx, |k, cx| k.set_keymap(EditorKeymap::Default, cx));
    });
    frame(cx, b.win);
    keys(cx, &b, "ctrl-a");
    let selected = b
        .body
        .read_with(cx, |s, cx| s.code().read(cx).selected_range());
    assert_eq!(selected, 0..3, "ctrl-a selects all again");
}
