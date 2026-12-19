//! Hidden and direction-changing characters outside the approval question: marked in drawn
//! text, and shown as a named token in the command bar and the Process inputs.

use crate::support::*;

use apinata_app::hidden_tokens::{self, HiddenTokens as _};
use apinata_app::mcp_launch::{CANCEL, ONCE};
use apinata_app::mcp_log::mcp_row;
use apinata_app::mcp_model::{McpModel, McpPhase};
use apinata_app::mcp_output_view::McpOutputView;
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::tabs::TabId;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, px};
use std::ops::Range;
use tempfile::TempDir;

const RLO: char = '\u{202e}';
const MARK: char = '\u{fffd}';

// A stdio item whose program holds an override and does not exist, so starting it fails.
fn disguised(cx: &mut TestAppContext, tail: &str) -> (TempDir, Started, TabId) {
    stdio(cx, &format!("no\\u202Ede{tail}"))
}

// A stdio item open in a tab; `command` is the inside of a double-quoted YAML scalar.
fn stdio(cx: &mut TestAppContext, command: &str) -> (TempDir, Started, TabId) {
    http_ready(cx);
    let item = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"{command}\"\n"
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("local.yml", &item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (col, s, tab)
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

fn command(cx: &mut TestAppContext, s: &Started) -> String {
    ws_snap(cx, &s.ws, &s.root).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view")
        .command
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// Each token of `input` as its byte range and label.
fn tokens(cx: &mut TestAppContext, input: &Entity<InputState>) -> Vec<(Range<usize>, String)> {
    cx.run_until_parked();
    cx.read(|app| {
        (input.read(app).tokens().iter())
            .map(|span| (span.range(), span.token().label().to_string()))
            .collect()
    })
}

fn unmarked(cx: &mut TestAppContext, input: &Entity<InputState>) -> usize {
    cx.run_until_parked();
    cx.read(|app| hidden_tokens::unmarked(input, app))
}

fn set(cx: &mut TestAppContext, win: AnyWindowHandle, input: &Entity<InputState>, text: &str) {
    let text = text.to_owned();
    cx.update_window(win, |_, w, cx| {
        input.update(cx, |input, cx| input.set_value(text, w, cx))
    })
    .unwrap();
}

fn value(cx: &mut TestAppContext, input: &Entity<InputState>) -> String {
    cx.read(|app| input.read(app).value().to_string())
}

fn marked(text: &str) -> bool {
    text.contains(MARK) && !text.contains(RLO)
}

// Connects the disguised item, allows it once and waits for the start to fail.
fn fail_to_start(
    cx: &mut TestAppContext,
    s: &Started,
    tab: TabId,
) -> (Entity<McpModel>, Entity<McpOutputView>, String) {
    let e = editor(cx, s, tab);
    let (m, out) = cx.read(|app| {
        let e = e.read(app);
        (e.mcp_model().clone(), e.mcp_output().clone())
    });
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx));
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, CANCEL)
    });
    cx.update_window(s.win, |_, w, cx| w.click(ONCE, cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.phase(), McpPhase::Failed(_)))
    });
    let reason = m.read_with(cx, |m, _| match m.phase() {
        McpPhase::Failed(reason) => reason.to_string(),
        other => panic!("{other:?}"),
    });
    (m, out, reason)
}

#[test]
fn the_badge_marks_hidden_characters_in_a_failure() {
    let failed = McpPhase::Failed("Couldn't start no\u{202e}de".into());
    assert_eq!(
        apinata_app::mcp_model::badge(&failed, None),
        "Couldn't start no\u{fffd}de"
    );
}

#[gpui_kit::test]
fn a_command_that_fails_to_start_is_drawn_with_its_override_marked(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let (m, out, reason) = fail_to_start(cx, &s, tab);
    assert!(
        reason.contains(RLO),
        "the stored failure stays raw: {reason:?}"
    );
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(marked(&badge), "{badge:?}");

    // The log row that names the command: its stored data is raw, its preview is marked.
    wait_real(cx, |cx| out.read_with(cx, |o, _| o.showing_log()));
    let (ix, row) = m.read_with(cx, |m, _| {
        let ix = (m.log().events())
            .position(|e| e.data.contains(RLO))
            .expect("a log row names the command");
        (ix, mcp_row(m.log().get(ix).expect("row")))
    });
    assert!(marked(&row.preview), "{:?}", row.preview);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(("mcp-row", ix), cx))
        .unwrap();
    cx.run_until_parked();
    let body = label(cx, s.win, ("mcp-row-body", ix)).expect("the row opened");
    assert!(marked(&body), "{body:?}");
}

#[gpui_kit::test]
fn a_cut_failure_shows_its_whole_text_marked_on_hover(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, &"-server".repeat(12));
    let (_m, _out, reason) = fail_to_start(cx, &s, tab);
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(badge.ends_with('…') && marked(&badge), "{badge:?}");
    cx.update_window(s.win, |_, w, cx| w.hover("mcp-badge", cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    let tip = label(cx, s.win, "mcp-badge-tooltip").expect("the badge has a tooltip");
    assert!(marked(&tip), "{tip:?}");
    assert_eq!(tip.chars().count(), reason.chars().count());
}

#[gpui_kit::test]
fn the_command_bar_marks_the_override_and_keeps_its_bytes(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let e = editor(cx, &s, tab);
    let url = cx.read(|app| e.read(app).url_input().clone());
    let raw = format!("no{RLO}de");
    assert_eq!(tokens(cx, &url), [(2..5, "U+202E".to_owned())]);
    assert_eq!(value(cx, &url), raw);

    // An edit is saved with the real bytes, and the echo of it keeps the token.
    type_at_end(cx, s.win, None, "url", "x");
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(command(cx, &s), format!("{raw}x"));
    assert_eq!(value(cx, &url), format!("{raw}x"));
    assert_eq!(tokens(cx, &url), [(2..5, "U+202E".to_owned())]);
}

#[gpui_kit::test]
fn typing_an_override_adds_a_token_and_undo_keeps_the_text(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let e = editor(cx, &s, tab);
    let url = cx.read(|app| e.read(app).url_input().clone());
    type_at_end(cx, s.win, None, "url", "\u{202d}");
    cx.run_until_parked();
    frame(cx, s.win);
    let typed = format!("no{RLO}de\u{202d}");
    assert_eq!(command(cx, &s), typed);
    assert_eq!(
        tokens(cx, &url),
        [(2..5, "U+202E".to_owned()), (7..10, "U+202D".to_owned())]
    );
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(command(cx, &s), format!("no{RLO}de"));
    assert_eq!(value(cx, &url), format!("no{RLO}de"));
    assert_eq!(tokens(cx, &url), [(2..5, "U+202E".to_owned())]);
}

#[gpui_kit::test]
fn pasting_an_override_adds_a_token(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let e = editor(cx, &s, tab);
    let url = cx.read(|app| e.read(app).url_input().clone());
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("\u{2066}js".to_owned()));
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("end", cx);
        w.press(&secondary("v"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(value(cx, &url), format!("no{RLO}de\u{2066}js"));
    assert_eq!(
        tokens(cx, &url),
        [(2..5, "U+202E".to_owned()), (7..10, "U+2066".to_owned())]
    );
    assert_eq!(command(cx, &s), format!("no{RLO}de\u{2066}js"));
}

#[gpui_kit::test]
fn the_process_inputs_mark_hidden_characters_and_keep_their_bytes(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let e = editor(cx, &s, tab);
    e.update(cx, |e, cx| e.show(Section::Process, cx));
    frame(cx, s.win);
    let section = cx.read(|app| e.read(app).mcp_process().clone());
    cx.update_window(s.win, |_, w, cx| {
        section.update(cx, |p, cx| {
            p.set_args(vec![format!("--out{RLO}"), "plain".into()], w, cx);
            p.set_cwd("sub\u{200b}dir", w, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    let (first, second, cwd) = cx.read(|app| {
        let p = section.read(app);
        (
            p.arg_input(0).expect("first row").clone(),
            p.arg_input(1).expect("second row").clone(),
            p.cwd_input().clone(),
        )
    });
    assert_eq!(tokens(cx, &first), [(5..8, "U+202E".to_owned())]);
    assert_eq!(tokens(cx, &second), []);
    assert_eq!(tokens(cx, &cwd), [(3..6, "U+200B".to_owned())]);

    // Typing one into a row marks it there too, and the saved argument is the real bytes.
    type_at_end(cx, s.win, None, ("mcp-arg", 1usize), "\u{2067}");
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(tokens(cx, &second), [(5..8, "U+2067".to_owned())]);
    let view = ws_snap(cx, &s.ws, &s.root).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view");
    assert_eq!(
        view.args,
        [format!("--out{RLO}"), "plain\u{2067}".to_owned()]
    );
    assert_eq!(view.cwd.as_deref(), Some("sub\u{200b}dir"));
}

#[gpui_kit::test]
fn the_process_inputs_count_the_hidden_characters_they_could_not_mark(cx: &mut TestAppContext) {
    let (_col, s, tab) = stdio(cx, "node");
    let e = editor(cx, &s, tab);
    e.update(cx, |e, cx| e.show(Section::Process, cx));
    frame(cx, s.win);
    let section = cx.read(|app| e.read(app).mcp_process().clone());
    cx.update_window(s.win, |_, w, cx| {
        section.update(cx, |p, cx| {
            p.set_args(vec!["--out\u{1b}".into(), "plain".into()], w, cx);
            p.set_cwd("sub\u{1b}dir", w, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    let (first, second) = (("mcp-arg", 0usize), ("mcp-arg", 1usize));
    assert_eq!(
        unmarked_badge(cx, s.win, first).as_deref(),
        Some(ONE_UNMARKED)
    );
    assert_eq!(unmarked_badge(cx, s.win, second), None);
    assert_eq!(
        unmarked_badge(cx, s.win, "mcp-cwd").as_deref(),
        Some(ONE_UNMARKED)
    );

    // Typing one into a clean row counts it without resizing the row, and deleting it
    // takes the badge away again.
    let plain = bounds_of(cx, s.win, second);
    type_at_end(cx, s.win, None, second, "\u{1b}");
    assert_eq!(
        unmarked_badge(cx, s.win, second).as_deref(),
        Some(ONE_UNMARKED)
    );
    assert_eq!(bounds_of(cx, s.win, second), plain);
    let badge = bounds_of(cx, s.win, unmarked_badge_id(second));
    assert!(
        plain.contains(&badge.origin) && plain.contains(&badge.bottom_right()),
        "{badge:?} in {plain:?}"
    );
    cx.update_window(s.win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    assert_eq!(unmarked_badge(cx, s.win, second), None);
    assert_eq!(bounds_of(cx, s.win, second), plain);

    let view = ws_snap(cx, &s.ws, &s.root).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view");
    assert_eq!(view.args, ["--out\u{1b}".to_owned(), "plain".to_owned()]);
}

// One watched input by itself, for what the kit's tokens do to text, undo, copy and layout.
struct Host {
    state: Entity<InputState>,
    _watch: gpui_kit::Subscription,
}

impl gpui_kit::Render for Host {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _};
        gpui_kit::div()
            .w(px(600.))
            .child(Input::new(&self.state).hidden_tokens().id("field"))
    }
}

fn host(cx: &mut TestAppContext, seed: &'static str) -> (AnyWindowHandle, Entity<InputState>) {
    crate::support::init(cx);
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, move |w, cx| {
                let state = cx.new(|cx| InputState::new(w, cx).default_value(seed));
                let watch = hidden_tokens::watch(&state, cx);
                cx.new(|_| Host {
                    state,
                    _watch: watch,
                })
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    let state = host.read_with(cx, |h, _| h.state.clone());
    (win, state)
}

#[gpui_kit::test]
fn a_watched_input_is_marked_from_its_first_text_and_after_each_set(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "a\u{202e}b");
    assert_eq!(tokens(cx, &state), [(1..4, "U+202E".to_owned())]);
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |s, cx| s.set_value("\u{feff}xy\u{2069}", w, cx))
    })
    .unwrap();
    assert_eq!(
        tokens(cx, &state),
        [(0..3, "U+FEFF".to_owned()), (5..8, "U+2069".to_owned())]
    );
    assert_eq!(value(cx, &state), "\u{feff}xy\u{2069}");
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |s, cx| s.set_value("clean", w, cx))
    })
    .unwrap();
    assert_eq!(tokens(cx, &state), []);
}

#[gpui_kit::test]
fn a_joiner_inside_an_emoji_or_a_conjunct_gets_no_token(cx: &mut TestAppContext) {
    let seed = "\u{1f468}\u{200d}\u{1f469} \u{915}\u{94d}\u{200d}\u{937}";
    let (_win, state) = host(cx, seed);
    assert_eq!(tokens(cx, &state), []);
    assert_eq!(value(cx, &state), seed);
}

#[gpui_kit::test]
fn a_joiner_after_a_plain_letter_is_named_beside_that_letter(cx: &mut TestAppContext) {
    let (_win, state) = host(cx, "a\u{200d}b");
    assert_eq!(tokens(cx, &state), [(0..4, "a U+200D".to_owned())]);
    assert_eq!(value(cx, &state), "a\u{200d}b");
}

#[gpui_kit::test]
fn a_hidden_character_between_a_letter_and_its_mark_gets_one_token(cx: &mut TestAppContext) {
    let (_win, state) = host(cx, "\u{5d0}\u{34f}\u{5b8}");
    assert_eq!(
        tokens(cx, &state),
        [(0..6, "\u{5d0}\u{5b8} U+034F".to_owned())]
    );
}

#[gpui_kit::test]
fn a_token_names_at_most_two_characters_and_counts_the_rest(cx: &mut TestAppContext) {
    let seed: &'static str = format!("a{}", "\u{200d}".repeat(8)).leak();
    let (_win, state) = host(cx, seed);
    assert_eq!(
        tokens(cx, &state),
        [(0..25, "a U+200D U+200D +6".to_owned())]
    );
    assert_eq!(value(cx, &state), seed);
    let seed: &'static str = format!("a{}", "\u{e0062}".repeat(10)).leak();
    let (_win, state) = host(cx, seed);
    assert_eq!(
        tokens(cx, &state),
        [(0..41, "a U+E0062 U+E0062 +8".to_owned())]
    );
    // Two fit, so nothing is counted.
    let (_win, state) = host(cx, "a\u{200d}\u{200d}");
    assert_eq!(tokens(cx, &state), [(0..7, "a U+200D U+200D".to_owned())]);
}

// The tooltip shown after resting the pointer on the token that starts at byte `start`.
fn token_tip(cx: &mut TestAppContext, win: AnyWindowHandle, start: usize) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.hover(("hidden-token", start), cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    label(cx, win, "hidden-token-tooltip")
}

#[gpui_kit::test]
fn hovering_a_shortened_token_lists_every_hidden_character(cx: &mut TestAppContext) {
    let seed: &'static str = format!("x\u{1f3f4}{}", "\u{e0067}\u{e0062}".repeat(4)).leak();
    let (win, state) = host(cx, seed);
    assert_eq!(
        tokens(cx, &state),
        [(1..37, "\u{1f3f4} U+E0067 U+E0062 +6".to_owned())]
    );
    let names = ["U+E0067 U+E0062"; 4].join(" ");
    assert_eq!(
        token_tip(cx, win, 1),
        Some(format!("8 hidden characters: {names}"))
    );
    assert_eq!(value(cx, &state), seed);
}

#[gpui_kit::test]
fn a_token_whose_label_names_everything_has_no_tooltip(cx: &mut TestAppContext) {
    let (win, _state) = host(cx, "a\u{202e}b");
    assert_eq!(token_tip(cx, win, 1), None);
}

#[test]
fn a_tooltip_names_a_bounded_number_of_characters_and_counts_the_rest() {
    let cluster = format!("a{}", "\u{200d}".repeat(hidden_tokens::MAX_TIP_NAMES + 5));
    let tip = hidden_tokens::token_tip(&cluster).expect("more than the label names");
    let names = vec!["U+200D"; hidden_tokens::MAX_TIP_NAMES].join(" ");
    assert_eq!(
        tip,
        format!(
            "{} hidden characters: {names} +5 more",
            hidden_tokens::MAX_TIP_NAMES + 5
        )
    );
    assert_eq!(
        hidden_tokens::token_tip("a\u{200d}\u{200d}").as_deref(),
        Some("2 hidden characters: U+200D U+200D")
    );
    assert_eq!(hidden_tokens::token_tip("a\u{200d}"), None);
}

#[gpui_kit::test]
fn every_cluster_holding_a_hidden_character_gets_a_token(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "clean");
    for seed in [
        "c\u{200d}url\u{202e}",
        "c\u{200c}url",
        "\u{200d}\u{301}x",
        "1\u{fe0f}\u{200d}",
        "a\u{34f}b \u{34f}",
        "\u{e0041} a\u{e0062}\u{e0063} \u{e0001}",
        "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}",
        "\u{1f3f4}\u{e0075}\u{e0073}\u{e0074}\u{e0078}\u{e007f}",
        "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}\u{e0061}",
    ] {
        cx.update_window(win, |_, w, cx| {
            state.update(cx, |s, cx| s.set_value(seed, w, cx))
        })
        .unwrap();
        let mut want: Vec<Range<usize>> = apinata_core::standalone_hidden(seed)
            .map(|hidden| hidden.cluster)
            .collect();
        want.dedup();
        assert!(!want.is_empty(), "{seed:?}");
        let got: Vec<_> = (tokens(cx, &state).into_iter())
            .map(|(range, _)| range)
            .collect();
        assert_eq!(got, want, "{seed:?}");
        assert_eq!(value(cx, &state), seed);
    }
}

#[gpui_kit::test]
fn joiners_inside_clusters_do_not_keep_a_later_override_unmarked(cx: &mut TestAppContext) {
    let seed: &'static str = format!("{}{RLO}", "a\u{200d}".repeat(200)).leak();
    let (_win, state) = host(cx, seed);
    let tokens = tokens(cx, &state);
    assert_eq!(tokens.len(), hidden_tokens::MAX_TOKENS);
    assert_eq!(tokens.last(), Some(&(800..803, "U+202E".to_owned())));
    assert_eq!(tokens[0], (0..4, "a U+200D".to_owned()));
}

#[gpui_kit::test]
fn overrides_past_the_cap_are_marked_before_other_hidden_characters(cx: &mut TestAppContext) {
    let riders = "a\u{200d}".repeat(hidden_tokens::MAX_TOKENS);
    let overrides = RLO.to_string().repeat(hidden_tokens::MAX_TOKENS + 3);
    let seed: &'static str = format!("{riders}{overrides}").leak();
    let (_win, state) = host(cx, seed);
    let tokens = tokens(cx, &state);
    assert_eq!(tokens.len(), hidden_tokens::MAX_TOKENS);
    assert!(
        tokens.iter().all(|(_, label)| label == "U+202E"),
        "{tokens:?}"
    );
}

#[gpui_kit::test]
fn backspace_after_a_cluster_token_removes_the_cluster_and_undo_restores_it(
    cx: &mut TestAppContext,
) {
    let (win, state) = host(cx, "xa\u{200d}");
    assert_eq!(tokens(cx, &state), [(1..5, "a U+200D".to_owned())]);
    cx.update_window(win, |_, w, cx| {
        w.click("field", cx);
        w.press("end", cx);
        w.press("backspace", cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(value(cx, &state), "x");
    assert_eq!(tokens(cx, &state), []);
    cx.update_window(win, |_, w, cx| w.press(&secondary("z"), cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(value(cx, &state), "xa\u{200d}");
    assert_eq!(tokens(cx, &state), [(1..5, "a U+200D".to_owned())]);
}

#[gpui_kit::test]
fn an_input_carries_no_more_tokens_than_the_cap(cx: &mut TestAppContext) {
    let seed: &'static str = "\u{200b}".repeat(hidden_tokens::MAX_TOKENS + 5).leak();
    let (_win, state) = host(cx, seed);
    assert_eq!(tokens(cx, &state).len(), hidden_tokens::MAX_TOKENS);
}

#[gpui_kit::test]
fn a_short_value_at_the_cap_keeps_every_token(cx: &mut TestAppContext) {
    let seed: &'static str = format!("{}{}", "x".repeat(1000), "a\u{200d}".repeat(80)).leak();
    let (_win, state) = host(cx, seed);
    assert_eq!(tokens(cx, &state).len(), hidden_tokens::MAX_TOKENS);
}

#[test]
fn the_token_cap_shrinks_as_the_value_grows_and_never_reaches_none() {
    assert_eq!(hidden_tokens::token_cap(0), hidden_tokens::MAX_TOKENS);
    assert_eq!(hidden_tokens::token_cap(1320), hidden_tokens::MAX_TOKENS);
    let caps = [10_000, 100_000, 10_000_000].map(hidden_tokens::token_cap);
    assert!(
        caps[0] < hidden_tokens::MAX_TOKENS && caps[0] > caps[1],
        "{caps:?}"
    );
    assert!(caps[1] >= caps[2] && caps[2] == 1, "{caps:?}");
}

// 100 KB of plain text, then 80 joiners after letters and one override at the very end.
fn long_value_with_a_late_override() -> &'static str {
    format!("{}{}{RLO}", "x".repeat(100_000), "a\u{200d}".repeat(80)).leak()
}

#[gpui_kit::test]
fn a_long_value_carries_fewer_tokens_and_still_marks_a_late_override(cx: &mut TestAppContext) {
    let seed = long_value_with_a_late_override();
    let cap = hidden_tokens::token_cap(seed.len());
    assert!(cap < 8, "{cap}");
    let (_win, state) = host(cx, seed);
    let tokens = tokens(cx, &state);
    assert_eq!(tokens.len(), cap);
    assert_eq!(
        tokens.last(),
        Some(&(100_320..100_323, "U+202E".to_owned()))
    );
    assert_eq!(value(cx, &state), seed);
}

#[gpui_kit::test]
fn a_mid_length_value_gives_its_tokens_to_overrides_first(cx: &mut TestAppContext) {
    let seed: &'static str = format!(
        "{}{}{RLO}{RLO}{RLO}",
        "x".repeat(10_000),
        "a\u{200d}".repeat(20)
    )
    .leak();
    let cap = hidden_tokens::token_cap(seed.len());
    assert_eq!(cap, 9);
    let (_win, state) = host(cx, seed);
    let tokens = tokens(cx, &state);
    let labels: Vec<&str> = tokens.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(labels[..6], ["a U+200D"; 6]);
    assert_eq!(labels[6..], ["U+202E"; 3]);
    assert_eq!(tokens[0].0, 10_000..10_004);
    assert_eq!(tokens[8].0, 10_086..10_089);
}

#[gpui_kit::test]
fn marking_a_long_value_at_its_cap_stays_quick(cx: &mut TestAppContext) {
    let (_win, state) = host(cx, long_value_with_a_late_override());
    // The fastest of a few runs, so a busy machine cannot fail it; unscaled, one run is
    // several times the bound.
    let fastest = (0..5)
        .map(|_| {
            let start = std::time::Instant::now();
            cx.update(|cx| hidden_tokens::mark(&state, cx));
            start.elapsed()
        })
        .min()
        .unwrap();
    assert!(
        fastest < std::time::Duration::from_millis(200),
        "{fastest:?}"
    );
}

#[gpui_kit::test]
fn the_inputs_own_undo_and_redo_keep_the_text_and_its_tokens(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "ab");
    for text in ["\u{202e}", "cd"] {
        cx.update_window(win, |_, w, cx| {
            w.click("field", cx);
            w.press("end", cx);
            w.input(text, cx);
        })
        .unwrap();
        cx.run_until_parked();
        frame(cx, win);
    }
    let full = format!("ab{RLO}cd");
    assert_eq!(value(cx, &state), full);
    assert_eq!(tokens(cx, &state), [(2..5, "U+202E".to_owned())]);
    let mut undone = Vec::new();
    for _ in 0..4 {
        cx.update_window(win, |_, w, cx| w.press(&secondary("z"), cx))
            .unwrap();
        cx.run_until_parked();
        frame(cx, win);
        let now = value(cx, &state);
        assert!(
            full.starts_with(&now),
            "undo left text never typed: {now:?}"
        );
        let want: Vec<_> = now
            .find(RLO)
            .map(|at| (at..at + 3, "U+202E".to_owned()))
            .into_iter()
            .collect();
        assert_eq!(tokens(cx, &state), want, "tokens follow the text {now:?}");
        undone.push(now);
    }
    assert_eq!(undone.last().map(String::as_str), Some("ab"), "{undone:?}");
    // The kit's own redo key, which this bare window has without the app's keymap.
    let redo = if cfg!(target_os = "macos") {
        "cmd-shift-z"
    } else {
        "ctrl-y"
    };
    for _ in 0..4 {
        cx.update_window(win, |_, w, cx| w.press(redo, cx)).unwrap();
        cx.run_until_parked();
        frame(cx, win);
    }
    assert_eq!(value(cx, &state), full);
    assert_eq!(tokens(cx, &state), [(2..5, "U+202E".to_owned())]);
}

#[gpui_kit::test]
fn copying_a_marked_input_copies_its_real_bytes(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "no\u{202e}de");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("old".to_owned()));
    cx.update_window(win, |_, w, cx| {
        w.click("field", cx);
        w.press(&secondary("a"), cx);
        w.press(&secondary("c"), cx);
    })
    .unwrap();
    let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("no\u{202e}de"));
    assert_eq!(value(cx, &state), "no\u{202e}de");
}

#[gpui_kit::test]
fn the_token_takes_its_own_room_between_the_text_around_it(cx: &mut TestAppContext) {
    let (_win, state) = host(cx, "ab\u{202e}cd");
    let x = |cx: &mut TestAppContext, range: Range<usize>| {
        cx.read(|app| state.read(app).range_to_bounds(&range))
            .expect("laid out")
    };
    let (b, c, d) = (x(cx, 1..2), x(cx, 5..6), x(cx, 6..7));
    assert!(
        c.left() >= b.right() + px(20.),
        "the label sits between b and c: {b:?} {c:?}"
    );
    assert!(
        c.left() < d.left(),
        "the text after the override is not reversed"
    );
}

const BADGE: &str = "url-hidden-unmarked";

#[gpui_kit::test]
fn the_command_bar_counts_the_overrides_past_the_cap(cx: &mut TestAppContext) {
    let (_col, s, tab) = stdio(cx, &"x\\u202E".repeat(70));
    let e = editor(cx, &s, tab);
    let url = cx.read(|app| e.read(app).url_input().clone());
    let raw = format!("x{RLO}").repeat(70);
    assert_eq!(tokens(cx, &url).len(), hidden_tokens::MAX_TOKENS);
    assert_eq!(
        label(cx, s.win, BADGE).as_deref(),
        Some("+6 hidden: 6 hidden characters not marked")
    );
    cx.update_window(s.win, |_, w, cx| w.hover(BADGE, cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    assert_eq!(
        label(cx, s.win, "hidden-unmarked-tooltip").as_deref(),
        Some("6 more hidden characters are not marked here")
    );
    // The badge is drawn beside the value and is no part of it.
    assert_eq!(value(cx, &url), raw);
    assert_eq!(command(cx, &s), raw);
}

#[gpui_kit::test]
fn the_command_bar_has_no_badge_while_every_hidden_character_is_marked(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let e = editor(cx, &s, tab);
    let url = cx.read(|app| e.read(app).url_input().clone());
    assert_eq!(tokens(cx, &url).len(), 1);
    assert_eq!(label(cx, s.win, BADGE), None);
    // A control character takes no token, so typing one is counted, and deleting it is too.
    type_at_end(cx, s.win, None, "url", "\u{1b}");
    assert_eq!(
        label(cx, s.win, BADGE).as_deref(),
        Some("+1 hidden: 1 hidden character not marked")
    );
    assert_eq!(command(cx, &s), format!("no{RLO}de\u{1b}"));
    cx.update_window(s.win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    assert_eq!(label(cx, s.win, BADGE), None);
    assert_eq!(command(cx, &s), format!("no{RLO}de"));
}

#[gpui_kit::test]
fn the_count_covers_what_the_cap_and_the_kit_left_out(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "clean");
    assert_eq!(unmarked(cx, &state), 0);
    // Marked in full.
    set(cx, win, &state, "a\u{202e}b\u{200b}");
    assert_eq!(unmarked(cx, &state), 0);
    // Controls and the line separators take no token.
    set(cx, win, &state, "a\u{1b}b\u{2028}c\u{202e}");
    assert_eq!(tokens(cx, &state).len(), 1);
    assert_eq!(unmarked(cx, &state), 2);
    // Characters, not clusters, past the cap.
    let seed = format!(
        "{}a\u{200d}\u{200d}",
        "\u{200b}".repeat(hidden_tokens::MAX_TOKENS)
    );
    set(cx, win, &state, &seed);
    assert_eq!(unmarked(cx, &state), 2);
    set(cx, win, &state, "clean");
    assert_eq!(unmarked(cx, &state), 0);
}

#[gpui_kit::test]
fn a_masked_input_reports_no_unmarked_characters(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "a\u{1b}b");
    assert_eq!(unmarked(cx, &state), 1);
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |input, cx| input.set_masked(true, w, cx))
    })
    .unwrap();
    assert_eq!(unmarked(cx, &state), 0);
    set(cx, win, &state, "a\u{1b}b\u{1b}\u{202e}");
    assert_eq!(unmarked(cx, &state), 0);
}

#[gpui_kit::test]
fn an_input_that_is_released_or_no_longer_watched_keeps_no_count(cx: &mut TestAppContext) {
    let (win, _state) = host(cx, "clean");
    let entries = hidden_tokens::unmarked_entries();
    let watched = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            let state = cx.new(|cx| InputState::new(w, cx).default_value("a\u{1b}b"));
            let watch = hidden_tokens::watch(&state, cx);
            (state, watch)
        })
        .unwrap()
    };
    let (state, watch) = watched(cx);
    assert_eq!(unmarked(cx, &state), 1);
    assert_eq!(hidden_tokens::unmarked_entries(), entries + 1);
    drop(state);
    cx.update(|_| {});
    assert_eq!(hidden_tokens::unmarked_entries(), entries);
    drop(watch);

    let (state, watch) = watched(cx);
    assert_eq!(unmarked(cx, &state), 1);
    drop(watch);
    assert_eq!(unmarked(cx, &state), 0);
    assert_eq!(hidden_tokens::unmarked_entries(), entries);

    // A second watch of the same input keeps the count when the first one ends.
    let (state, first) = watched(cx);
    let second = cx.update(|cx| hidden_tokens::watch(&state, cx));
    drop(first);
    assert_eq!(unmarked(cx, &state), 1);
    drop(second);
    assert_eq!(unmarked(cx, &state), 0);
}

#[gpui_kit::test]
fn a_long_value_is_marked_after_the_change_and_not_during_it(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "short");
    let long = format!("{}{RLO}b{RLO}", "x".repeat(1_000_000));
    let calls = hidden_tokens::set_tokens_calls();
    set(cx, win, &state, &long);
    // The change only hands the text to a plan made off the UI thread.
    assert_eq!(cx.read(|app| state.read(app).tokens().len()), 0);
    assert_eq!(hidden_tokens::set_tokens_calls(), calls);
    assert_eq!(
        tokens(cx, &state),
        [(1_000_000..1_000_003, "U+202E".to_owned())]
    );
    assert_eq!(hidden_tokens::set_tokens_calls(), calls + 1);
    assert_eq!(unmarked(cx, &state), 1);
    assert_eq!(value(cx, &state), long);
    // A caret move afterwards plans nothing more.
    cx.update_window(win, |_, w, cx| {
        w.click("field", cx);
        w.press("home", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(hidden_tokens::set_tokens_calls(), calls + 1);
}

#[gpui_kit::test]
fn a_change_during_a_pending_plan_ends_with_the_final_texts_tokens(cx: &mut TestAppContext) {
    let (win, state) = host(cx, "short");
    let first = format!("{RLO}{RLO}{}", "x".repeat(200_000));
    let last = format!("{}{RLO}", "x".repeat(200_000));
    let calls = hidden_tokens::set_tokens_calls();
    set(cx, win, &state, &first);
    set(cx, win, &state, &last);
    assert_eq!(
        tokens(cx, &state),
        [(200_000..200_003, "U+202E".to_owned())]
    );
    // The first text's plan was dropped: neither its tokens nor its count were applied.
    assert_eq!(hidden_tokens::set_tokens_calls(), calls + 1);
    assert_eq!(unmarked(cx, &state), 0);
    assert_eq!(value(cx, &state), last);
}
