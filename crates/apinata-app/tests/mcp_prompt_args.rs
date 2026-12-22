//! The Prompts section's argument inputs: typing fills the model's draft, a draft set in the
//! model shows in its input, and the inputs follow the selected prompt.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpListing, McpModel};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use tempfile::TempDir;

fn setup(cx: &mut TestAppContext) -> (mcp_fixture::McpServer, TempDir, Started, TabId) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (server, col, s, tab)
}

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

fn model(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<McpModel> {
    let e = editor(cx, s, tab);
    cx.read(|app| e.read(app).mcp_model().clone())
}

fn on_prompts(
    cx: &mut TestAppContext,
) -> (
    mcp_fixture::McpServer,
    TempDir,
    Started,
    TabId,
    Entity<McpModel>,
) {
    let (server, col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.prompts(), McpListing::Listed(_)))
    });
    let e = editor(cx, &s, tab);
    e.update(cx, |e, cx| e.show(Section::Prompts, cx));
    frame(cx, s.win);
    (server, col, s, tab, m)
}

fn arg_text(cx: &mut TestAppContext, s: &Started, tab: TabId, ix: usize) -> Option<String> {
    frame(cx, s.win);
    let e = editor(cx, s, tab);
    cx.read(|app| e.read(app).mcp_prompts().read(app).arg_text(ix, app))
}

#[gpui_kit::test]
fn each_argument_has_a_headed_editor(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, _m) = on_prompts(cx);
    assert!(shown(cx, s.win, ("mcp-prompt-arg", 0usize)));
    assert!(shown(cx, s.win, ("mcp-prompt-arg", 1usize)));
    assert!(!shown(cx, s.win, ("mcp-prompt-arg", 2usize)));
    assert!(!shown(cx, s.win, "mcp-prompt-no-args"));
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some(""));
}

#[gpui_kit::test]
fn typing_fills_the_draft_and_a_model_draft_fills_the_editor(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, m) = on_prompts(cx);
    type_at_end(cx, s.win, None, ("mcp-prompt-arg", 0usize), "rust");
    cx.run_until_parked();
    assert_eq!(
        m.read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        "rust"
    );
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "style", "brief".into(), cx)
    });
    assert_eq!(arg_text(cx, &s, tab, 1).as_deref(), Some("brief"));
    // The typed text did not echo back into a second copy.
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some("rust"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-get", cx))
        .unwrap();
    cx.run_until_parked();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    let Some(McpCallOutcome::Done { blocks, .. }) = m.read_with(cx, |m, _| m.last_call().cloned())
    else {
        panic!("a prompt result");
    };
    assert_eq!(blocks.last().map(|b| b.body.as_str()), Some("style brief"));
}

#[gpui_kit::test]
fn a_reconnect_keeps_the_typed_drafts_in_the_editors(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, m) = on_prompts(cx);
    type_at_end(cx, s.win, None, ("mcp-prompt-arg", 0usize), "kept");
    cx.run_until_parked();
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_live()));
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.prompts(), McpListing::Listed(_)))
    });
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some("kept"));
}

// The role and accessible name of argument field `ix`.
fn field(
    cx: &mut TestAppContext,
    s: &Started,
    ix: usize,
) -> (Option<gpui_kit::Role>, Option<String>) {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        let e = w.find(("mcp-prompt-arg", ix));
        (e.role(), e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn each_argument_is_a_single_line_input_named_for_it(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab, _m) = on_prompts(cx);
    assert_eq!(
        field(cx, &s, 0),
        (
            Some(gpui_kit::Role::TextInput),
            Some("topic (required)".into())
        )
    );
    assert_eq!(
        field(cx, &s, 1),
        (Some(gpui_kit::Role::TextInput), Some("style".into()))
    );
}

#[gpui_kit::test]
fn enter_in_an_argument_adds_no_newline(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, m) = on_prompts(cx);
    type_at_end(cx, s.win, None, ("mcp-prompt-arg", 0usize), "rust");
    press_key(cx, s.win, "enter");
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some("rust"));
    assert_eq!(
        m.read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        "rust"
    );
}

#[gpui_kit::test]
fn undo_takes_back_typing_in_an_argument(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, m) = on_prompts(cx);
    type_at_end(cx, s.win, None, ("mcp-prompt-arg", 0usize), "rust");
    press_key(cx, s.win, &key("z"));
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some(""));
    assert_eq!(
        m.read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        ""
    );
}

// The single-line field drops line breaks from what it shows and from typed or pasted text, as
// every one-line field does; a draft that already holds one keeps it until the field is edited.
#[gpui_kit::test]
fn a_draft_with_a_line_break_keeps_it_until_edited(cx: &mut TestAppContext) {
    let (_server, _col, s, tab, m) = on_prompts(cx);
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "two\nlines".into(), cx)
    });
    assert_eq!(arg_text(cx, &s, tab, 0).as_deref(), Some("twolines"));
    // Another draft changing redraws the section without touching the first draft.
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "style", "brief".into(), cx)
    });
    frame(cx, s.win);
    assert_eq!(
        m.read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        "two\nlines"
    );
    type_at_end(cx, s.win, None, ("mcp-prompt-arg", 0usize), "!\nx");
    cx.run_until_parked();
    assert_eq!(
        m.read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        "twolines!x"
    );
}

#[gpui_kit::test]
fn an_argument_marks_hidden_characters(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab, _m) = on_prompts(cx);
    assert_marks_hidden(cx, s.win, ("mcp-prompt-arg", 0usize));
}

// The result warning row `ix`'s text, when one shows.
fn warning(cx: &mut TestAppContext, s: &Started, ix: usize) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.try_find(("mcp-result-warning", ix))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// Gets the selected prompt with `topic` as its draft and waits for the answer.
fn get_with_topic(cx: &mut TestAppContext, s: &Started, m: &Entity<McpModel>, topic: &str) {
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", topic.into(), cx)
    });
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-get", cx))
        .unwrap();
    cx.run_until_parked();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    let outcome = m.read_with(cx, |m, _| m.last_call().cloned());
    assert!(
        matches!(outcome, Some(McpCallOutcome::Done { .. })),
        "{outcome:?}"
    );
}

#[gpui_kit::test]
fn a_direction_override_in_an_argument_shows_under_the_result(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab, m) = on_prompts(cx);
    get_with_topic(cx, &s, &m, "x\u{202e}y");
    assert_eq!(
        warning(cx, &s, 0).as_deref(),
        Some("Hidden character U+202E in the prompt arguments")
    );
    assert_eq!(warning(cx, &s, 1), None);
}

#[gpui_kit::test]
fn a_zero_width_space_in_an_argument_shows_no_warning(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab, m) = on_prompts(cx);
    get_with_topic(cx, &s, &m, "x\u{200b}y");
    assert_eq!(warning(cx, &s, 0), None);
}

#[gpui_kit::test]
fn a_later_clean_get_clears_the_warning(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab, m) = on_prompts(cx);
    get_with_topic(cx, &s, &m, "x\u{202e}y");
    assert!(warning(cx, &s, 0).is_some());
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "plain".into(), cx)
    });
    let before = m.read_with(cx, |m, _| m.last_call().cloned());
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-get", cx))
        .unwrap();
    cx.run_until_parked();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            !m.is_calling() && m.last_call().cloned() != before
        })
    });
    assert_eq!(warning(cx, &s, 0), None);
    assert!(m.read_with(cx, |m, _| m.last_prompt_warnings().is_empty()));
}
