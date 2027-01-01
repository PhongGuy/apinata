//! Text typed in a folder the team has read-only: nothing can be sent there, so the box keeps the
//! text and its tab the mark until it can be saved, or Discard or closing drops it.

use crate::discard_drops_typing::{CERT, PROXY, REQUEST_OAUTH2, leaks, type_keys};
use crate::git_support::Sandbox;
use crate::held_boxes::{
    act, boxes, collection, file, holding, show, tabs, type_folder_tag, type_in, typed,
};
use crate::support;
use crate::typing_shown::{SECRET, secret_box, settings, settings_boxes, type_setting};
use crate::unsaved_state::apply;

use std::sync::Arc;
use std::time::Duration;

use apinata_app::command::{Command, Edit, NetworkSlot, Target};
use apinata_app::config_editor::{ConfigEditor, ConfigSection};
use apinata_app::keymap::SaveActive;
use apinata_app::network_section::{CertField, NetworkField, NetworkSection, ProxyChoice};
use apinata_app::snapshot::Waiting;
use apinata_app::tab_area::CloseTab;
use apinata_app::workspace::WorkspaceEvent;
use apinata_core::MemoryStore;
use apinata_core::team::Role;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, ElementId, Entity, ScrollDelta, TestAppContext, point, px};
use support::team::*;
use support::*;

/// The app over `col`, shared with a team that lets this person only read.
pub(crate) fn read_only(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    col: &tempfile::TempDir,
) -> (Started, Arc<MemoryStore>) {
    http_ready(cx);
    shared_origin(sb, col.path());
    let (s, store) = team_started(cx, sb, col, |_, _| {});
    start_team_as(cx, sb, &s, Role::Read, Duration::from_millis(50));
    (s, store)
}

/// The team lets this person edit from here on.
pub(crate) fn allow_edits(cx: &mut TestAppContext, s: &Started) {
    (s.ws).update(cx, |w, cx| w.set_team_role(&s.root, Role::Write, cx));
    wait_for(cx, "the folder to take edits", |cx| {
        (s.ws).read_with(cx, |w, _| !w.is_team_read_only(&s.root))
    });
}

#[gpui_kit::test]
fn a_box_keeps_its_text_and_saves_it_once_that_is_allowed(cx: &mut TestAppContext) {
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        let before = file(&s, &held);
        type_in(cx, &s, &held);
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        assert!(holding(cx, &s), "{}: taken from its box", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        assert_eq!(file(&s, &held), before, "{}", held.id);
        allow_edits(cx, &s);
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
}

#[gpui_kit::test]
fn closing_asks_and_can_drop_the_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        type_in(cx, &s, &held);
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-save");
        settle(cx);
        assert_eq!(tabs(cx, &s), 1, "{}: nothing was saved", held.id);
        assert!(holding(cx, &s), "{}: the text is lost", held.id);
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-discard");
        settle(cx);
        assert_eq!(tabs(cx, &s), 0, "{}", held.id);
    }
}

#[gpui_kit::test]
fn a_new_message_does_not_take_the_place_of_a_typed_title(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let title = &boxes()[0];
    type_in(cx, &s, title);
    cx.update_window(s.win, |_, w, cx| w.click("ws-message-add", cx))
        .unwrap();
    frame(cx, s.win);
    let shown = drawn_text(cx, s.win, title.id.clone());
    assert_eq!(shown, title.typed);
    assert!(holding(cx, &s));
}

#[gpui_kit::test]
fn a_folders_tag_stays_in_its_box(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    type_folder_tag(cx, &s);
    cx.simulate_keystrokes(s.win, "enter");
    act(cx, &s, SaveActive);
    assert!(holding(cx, &s));
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "slow");
}

// A comma sends a tag as Enter does.
#[gpui_kit::test]
fn tags_typed_with_commas_stay_whole_and_are_all_saved_later(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let tag = &boxes()[4];
    type_in(cx, &s, tag);
    type_at_end(cx, s.win, None, "tag-text", ",");
    type_at_end(cx, s.win, None, "tag-text", "new");
    frame(cx, s.win);
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "slow,new");
    allow_edits(cx, &s);
    act(cx, &s, SaveActive);
    let text = file(&s, tag);
    assert!(
        text.contains("- slow\n") && text.contains("- new\n"),
        "{text}"
    );
}

#[gpui_kit::test]
fn a_click_on_delete_does_not_drop_a_typed_call_title(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let title = &boxes()[3];
    type_in(cx, &s, title);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-call-delete", cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(drawn_text(cx, s.win, title.id.clone()), title.typed);
    assert!(holding(cx, &s));
}

#[gpui_kit::test]
fn a_branch_switch_leaves_the_text_in_its_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        let before = file(&s, &held);
        s.ws.update(cx, |w, cx| w.begin_switch(&s.root, cx));
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        assert!(holding(cx, &s), "{}: taken from its box", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        assert_eq!(file(&s, &held), before, "{}", held.id);
        s.ws.update(cx, |w, cx| w.end_switch(&s.root, cx));
        cx.run_until_parked();
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
}

#[gpui_kit::test]
fn only_text_that_would_change_something_is_told_of(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let tag = &boxes()[4];
    type_in(cx, &s, tag);
    let seen = events(cx, &s.ws);
    let told = || {
        (seen.borrow().iter())
            .filter(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. }))
            .count()
    };
    replace_input(cx, s.win, None, "tag-text", " ,");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert_eq!(told(), 0, "nothing typed would become a tag");
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "");
    replace_input(cx, s.win, None, "tag-text", "slow");
    cx.simulate_keystrokes(s.win, "enter");
    act(cx, &s, SaveActive);
    assert_eq!(told(), 1, "a refused tag is told of once");
}

/// Clicks `id`, an Add below the messages or a control in the first one, and lets the next change
/// of the workspace refresh the editor when `told`.
fn click_on(cx: &mut TestAppContext, s: &Started, id: impl Into<ElementId>, told: bool) {
    let id = id.into();
    let far = match id.to_string().ends_with("-add") {
        true => px(-5000.),
        false => px(5000.),
    };
    let wheel = ScrollDelta::Pixels(point(px(0.), far));
    cx.update_window(s.win, |_, w, cx| w.scroll("section-body", wheel, cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
    if told {
        s.ws.update(cx, |_, cx| cx.notify());
        frame(cx, s.win);
    }
}

/// Has an edit of the messages of `boxes()[at]` refused. The first one of a tab changes the
/// workspace, which puts the shown list back; later ones do not.
fn refuse_once(cx: &mut TestAppContext, s: &Started, at: usize) {
    show(cx, s, &boxes()[at]);
    let add = ["ws-message-add", "sio-message-add", "grpc-message-add"][at];
    click_on(cx, s, add, true);
}

/// The fixture with a second gRPC message, `two`.
fn two_messages() -> tempfile::TempDir {
    let col = collection();
    let path = col.path().join("call.yml");
    let text = std::fs::read_to_string(&path).unwrap();
    let one = "    - title: one\n      message: \"{}\"\n";
    assert!(text.contains(one), "{text}");
    let two = one.replace("one", "two");
    std::fs::write(&path, text.replacen(one, &format!("{one}{two}"), 1)).unwrap();
    col
}

/// Types a title in the second card of `boxes()[at]`, clicks Remove on card `removed`, and
/// expects every card to stay as it was, with the title where it was typed.
fn remove_a_card(cx: &mut TestAppContext, at: usize, removed: usize) {
    let (sb, col) = (Sandbox::new(), two_messages());
    let (s, _) = read_only(cx, &sb, &col);
    let held = &boxes()[at];
    let (title, remove, first) = match at {
        1 => ("sio-message-title", "sio-message-remove", "hello"),
        _ => ("grpc-message-title", "grpc-message-remove", "one"),
    };
    show(cx, &s, held);
    replace_input(cx, s.win, None, (title, 1usize), held.typed);
    click_on(cx, &s, (remove, removed), true);
    assert_eq!(drawn_text(cx, s.win, (title, 0usize)), first);
    assert_eq!(drawn_text(cx, s.win, (title, 1usize)), held.typed);
    assert!(holding(cx, &s));
    allow_edits(cx, &s);
    act(cx, &s, SaveActive);
    let text = file(&s, held);
    assert!(text.contains(held.written), "{text}");
    assert!(text.contains(&format!("title: {first}\n")), "{text}");
}

#[gpui_kit::test]
fn removing_another_socketio_event_keeps_the_typed_title(cx: &mut TestAppContext) {
    remove_a_card(cx, 1, 0);
}

#[gpui_kit::test]
fn removing_the_socketio_event_being_titled_keeps_it(cx: &mut TestAppContext) {
    remove_a_card(cx, 1, 1);
}

#[gpui_kit::test]
fn removing_another_grpc_message_keeps_the_typed_title(cx: &mut TestAppContext) {
    remove_a_card(cx, 2, 0);
}

#[gpui_kit::test]
fn removing_the_grpc_message_being_titled_keeps_it(cx: &mut TestAppContext) {
    remove_a_card(cx, 2, 1);
}

#[gpui_kit::test]
fn a_websocket_message_that_cannot_be_removed_still_holds_its_title(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    refuse_once(cx, &s, 0);
    type_in(cx, &s, &boxes()[0]);
    click_on(cx, &s, "ws-message-remove", false);
    assert!(holding(cx, &s));
    act(cx, &s, CloseTab);
    assert!(confirm_open(cx), "no question asked");
}

// Asserted before the workspace changes again, since that puts the list back anyway.
#[gpui_kit::test]
fn a_refused_click_leaves_the_messages_as_the_file_has_them(cx: &mut TestAppContext) {
    let cases: [(usize, ElementId, &'static str, usize); 6] = [
        (0, "ws-message-remove".into(), "ws-message", 3),
        (0, "ws-message-add".into(), "ws-message", 3),
        (
            1,
            ("sio-message-remove", 0usize).into(),
            "sio-message-title",
            3,
        ),
        (1, "sio-message-add".into(), "sio-message-title", 3),
        (
            2,
            ("grpc-message-remove", 0usize).into(),
            "grpc-message-title",
            2,
        ),
        (2, "grpc-message-add".into(), "grpc-message-title", 2),
    ];
    let mut wrong = Vec::new();
    for (at, click, row, count) in cases {
        let (sb, col) = (Sandbox::new(), two_messages());
        let (s, _) = read_only(cx, &sb, &col);
        refuse_once(cx, &s, at);
        click_on(cx, &s, click.clone(), false);
        let rows = (0..5usize)
            .filter(|&ix| present(cx, s.win, (row, ix)))
            .count();
        if rows != count {
            wrong.push(format!("{click}: {rows}, not {count}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[gpui_kit::test]
fn a_type_that_is_refused_is_not_shown(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    refuse_once(cx, &s, 0);
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let section = editor_of(cx, &s, tab).read_with(cx, |e, _| e.ws_messages().clone());
    cx.update_window(s.win, |_, w, cx| {
        section.update(cx, |m, cx| m.set_type("json", w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "ws-message-beautify"), "shown as JSON");
}

fn waiting(cx: &mut TestAppContext, s: &Started, file: &str) -> Option<Waiting> {
    ws_snap(cx, &s.ws, &s.root).waiting(&Target::Request(ip(file)))
}

fn settings_waiting(cx: &mut TestAppContext, s: &Started) -> Option<Waiting> {
    ws_snap(cx, &s.ws, &s.root).waiting(&Target::Collection)
}

#[gpui_kit::test]
fn the_mark_stays_as_long_as_the_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        type_in(cx, &s, &held);
        cx.simulate_keystrokes(s.win, "enter");
        act(cx, &s, SaveActive);
        assert_eq!(waiting(cx, &s, held.file), Some(Waiting::Typing));
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-discard");
        settle(cx);
        assert_eq!(waiting(cx, &s, held.file), None, "{}", held.id);
    }
}

#[gpui_kit::test]
fn a_secret_stays_in_its_box_and_out_of_every_file(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", REQUEST_OAUTH2)]);
    let (s, store) = read_only(cx, &sb, &col);
    let input = secret_box(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        input.update(cx, |i, cx| i.set_value("", w, cx))
    })
    .unwrap();
    type_keys(cx, &s, &input, SECRET);
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    act(cx, &s, SaveActive);
    let kept = input.read_with(cx, |i, _| *i.value() == *SECRET);
    assert!(kept, "the secret left its box");
    assert_eq!(waiting(cx, &s, "a.yml"), Some(Waiting::Typing));
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
}

#[gpui_kit::test]
fn the_boxes_of_the_settings_keep_their_text_too(cx: &mut TestAppContext) {
    for (n, (extra, _)) in settings_boxes().into_iter().enumerate() {
        let sb = Sandbox::new();
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{extra}"))]);
        let (s, _) = read_only(cx, &sb, &col);
        type_setting(cx, &s, n);
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        assert!(holding(cx, &s), "{n}");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing), "{n}");
    }
}

/// The settings tab open in `s`.
fn open_settings(cx: &mut TestAppContext, s: &Started) -> Entity<ConfigEditor> {
    let area = s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    area.read_with(cx, |a, cx| {
        let tab = s.ws.read(cx).tabs().active().expect("a tab").id;
        a.config_editor(tab).cloned().expect("the settings")
    })
}

// These buttons send what a box holds ahead of their own work, without the box being left.
#[gpui_kit::test]
fn a_button_that_sends_the_text_first_leaves_it_too(cx: &mut TestAppContext) {
    for (n, step) in [(0, "fetch"), (1, "off"), (1, "move"), (2, "move")] {
        let sb = Sandbox::new();
        let extra = settings_boxes()[n].0.clone();
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{extra}"))]);
        let (s, _) = read_only(cx, &sb, &col);
        type_setting(cx, &s, n);
        let ed = open_settings(cx, &s);
        cx.update_window(s.win, |_, w, cx| {
            let network = ed.read(cx).network().expect("a network").clone();
            match (n, step) {
                (0, _) => w.within("config-contract").click("contract-refetch", cx),
                (_, "off") => network.update(cx, |t, cx| t.set_choice(ProxyChoice::Off, w, cx)),
                (1, _) => network.update(cx, |t, cx| t.move_secret(NetworkSlot::ProxyPassword, cx)),
                _ => network.update(cx, |t, cx| t.move_secret(NetworkSlot::Passphrase(0), cx)),
            }
        })
        .unwrap();
        frame(cx, s.win);
        assert!(holding(cx, &s), "{n} {step}");
        let now = settings_waiting(cx, &s);
        assert_eq!(now, Some(Waiting::Typing), "{n} {step}");
    }
}

#[gpui_kit::test]
fn moving_a_plain_secret_leaves_the_one_typed_over_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let plain = REQUEST_OAUTH2.replace("{{old}}", "plain");
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &plain)]);
    let (s, _) = read_only(cx, &sb, &col);
    let input = secret_box(cx, &s);
    type_keys(cx, &s, &input, "x");
    cx.update_window(s.win, |_, w, cx| w.click("oauth2-move-secrets", cx))
        .unwrap();
    frame(cx, s.win);
    let kept = input.read_with(cx, |i, _| *i.value() == *"plainx");
    assert!(kept, "the secret left its box");
    assert_eq!(waiting(cx, &s, "a.yml"), Some(Waiting::Typing));
}

/// A read-only collection with the certificates `a.test` and `b.test`, its network settings open.
fn two_certificates(
    cx: &mut TestAppContext,
    sb: &Sandbox,
) -> (tempfile::TempDir, Started, Entity<NetworkSection>) {
    let row = CERT.replace("  clientCertificates:\n", "");
    let text = format!("{ROOT}config:\n{CERT}{}", row.replace("a.test", "b.test"));
    let col = write_tree(&[("opencollection.yml", &text)]);
    let (s, _) = read_only(cx, sb, &col);
    let ed = settings(cx, &s, ConfigSection::Network);
    let network = ed.read_with(cx, |e, _| e.network().expect("a network").clone());
    (col, s, network)
}

/// Types `text` at the end of a box of certificate `row`.
fn type_cert(
    cx: &mut TestAppContext,
    s: &Started,
    network: &Entity<NetworkSection>,
    (row, field): (usize, CertField),
    text: &str,
) {
    let input = network.read_with(cx, |n, _| n.cert_input(row, field).cloned());
    type_keys(cx, s, &input.expect("a row"), text);
    frame(cx, s.win);
}

/// The domains shown, after the next change of the workspace has refreshed the settings.
fn domains(cx: &mut TestAppContext, s: &Started, network: &Entity<NetworkSection>) -> Vec<String> {
    s.ws.update(cx, |_, cx| cx.notify());
    frame(cx, s.win);
    network.read_with(cx, |n, cx| {
        (0..4)
            .filter_map(|row| n.cert_input(row, CertField::Domain))
            .map(|i| i.read(cx).value().to_string())
            .collect()
    })
}

/// Whether the passphrase of certificate `row` still has the `x` typed after it.
fn passphrase_typed(cx: &mut TestAppContext, network: &Entity<NetworkSection>, row: usize) -> bool {
    network.read_with(cx, |n, cx| {
        let input = n.cert_input(row, CertField::Passphrase);
        input.is_some_and(|i| *i.read(cx).value() == *"{{old}}x")
    })
}

#[gpui_kit::test]
fn a_certificate_that_cannot_be_removed_leaves_a_typed_passphrase(cx: &mut TestAppContext) {
    for removed in [0, 1] {
        let sb = Sandbox::new();
        let (_col, s, network) = two_certificates(cx, &sb);
        let seen = events(cx, &s.ws);
        type_cert(cx, &s, &network, (1, CertField::Passphrase), "x");
        cx.update_window(s.win, |_, w, cx| {
            network.update(cx, |n, cx| n.remove_certificate(removed, w, cx))
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(domains(cx, &s, &network), ["a.test", "b.test"], "{removed}");
        assert!(passphrase_typed(cx, &network, 1), "{removed}: lost");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing), "{removed}");
        let told = (seen.borrow().iter())
            .filter(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. }))
            .count();
        assert_eq!(told, 1, "{removed}");
        allow_edits(cx, &s);
        act(cx, &s, SaveActive);
        assert!(!holding(cx, &s), "{removed}: not saved");
    }
}

// Rows the file still has would come back at the next change, in place of a passphrase typed
// since.
#[gpui_kit::test]
fn a_passphrase_typed_after_a_refused_remove_stays(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s, network) = two_certificates(cx, &sb);
    cx.update_window(s.win, |_, w, cx| {
        network.update(cx, |n, cx| n.remove_certificate(1, w, cx))
    })
    .unwrap();
    type_cert(cx, &s, &network, (0, CertField::Passphrase), "x");
    assert_eq!(domains(cx, &s, &network), ["a.test", "b.test"]);
    assert!(passphrase_typed(cx, &network, 0), "the passphrase is lost");
}

#[gpui_kit::test]
fn another_change_of_a_certificate_leaves_its_typed_passphrase(cx: &mut TestAppContext) {
    for kind in [false, true] {
        let sb = Sandbox::new();
        let (_col, s, network) = two_certificates(cx, &sb);
        type_cert(cx, &s, &network, (0, CertField::Passphrase), "x");
        if kind {
            cx.update_window(s.win, |_, w, cx| w.click("cert-type-0", cx))
                .unwrap();
            frame(cx, s.win);
            click_menu(cx, s.win, "PKCS#12");
            frame(cx, s.win);
        } else {
            type_cert(cx, &s, &network, (0, CertField::Domain), "z");
        }
        assert_eq!(domains(cx, &s, &network), ["a.test", "b.test"], "{kind}");
        assert!(passphrase_typed(cx, &network, 0), "type {kind}: lost");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing), "{kind}");
    }
}

#[gpui_kit::test]
fn an_added_certificate_leaves_a_typed_passphrase_and_is_saved_later(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_col, s, network) = two_certificates(cx, &sb);
    type_cert(cx, &s, &network, (0, CertField::Passphrase), "x");
    cx.update_window(s.win, |_, w, cx| {
        network.update(cx, |n, cx| n.add_certificate(w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    for (field, text) in [
        (CertField::Domain, "c.test"),
        (CertField::Certificate, "c.pem"),
        (CertField::Key, "c.key"),
    ] {
        type_cert(cx, &s, &network, (2, field), text);
    }
    let shown = domains(cx, &s, &network);
    assert_eq!(shown, ["a.test", "b.test", "c.test"]);
    assert!(passphrase_typed(cx, &network, 0), "the passphrase is lost");
    allow_edits(cx, &s);
    act(cx, &s, SaveActive);
    let text = std::fs::read_to_string(s.root.join("opencollection.yml")).unwrap();
    assert!(text.contains("domain: c.test"), "the new one is not saved");
}

// Nothing else is typed, so the new row alone has to hold the save and the close.
#[gpui_kit::test]
fn a_filled_in_certificate_counts_until_it_is_removed_or_saved(cx: &mut TestAppContext) {
    for save in [false, true] {
        let sb = Sandbox::new();
        let (_col, s, network) = two_certificates(cx, &sb);
        cx.update_window(s.win, |_, w, cx| {
            network.update(cx, |n, cx| n.add_certificate(w, cx))
        })
        .unwrap();
        frame(cx, s.win);
        type_cert(cx, &s, &network, (2, CertField::Domain), "c.test");
        type_cert(cx, &s, &network, (2, CertField::Certificate), "c.pem");
        assert_eq!(settings_waiting(cx, &s), None, "not complete yet");
        type_cert(cx, &s, &network, (2, CertField::Key), "k");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing));
        cx.simulate_keystrokes(s.win, "backspace");
        cx.run_until_parked();
        assert_eq!(settings_waiting(cx, &s), None, "incomplete again");
        type_cert(cx, &s, &network, (2, CertField::Key), "k");
        type_cert(cx, &s, &network, (2, CertField::Passphrase), "x");
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        let shown = domains(cx, &s, &network);
        assert_eq!(shown, ["a.test", "b.test", "c.test"]);
        let kept = network.read_with(cx, |n, cx| {
            let input = n.cert_input(2, CertField::Passphrase);
            input.is_some_and(|i| *i.read(cx).value() == *"x")
        });
        assert!(kept, "the passphrase is lost");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing));
        act(cx, &s, CloseTab);
        assert!(confirm_open(cx), "no question asked");
        answer_confirm(cx, "confirm-cancel");
        cx.run_until_parked();
        if save {
            allow_edits(cx, &s);
            act(cx, &s, SaveActive);
            let text = std::fs::read_to_string(s.root.join("opencollection.yml")).unwrap();
            assert!(text.contains("domain: c.test"), "not saved");
        } else {
            cx.update_window(s.win, |_, w, cx| {
                network.update(cx, |n, cx| n.remove_certificate(2, w, cx))
            })
            .unwrap();
            cx.run_until_parked();
        }
        assert!(!holding(cx, &s), "{save}: still counted");
        assert_eq!(settings_waiting(cx, &s), None, "{save}");
    }
}

/// Types `x` in the proxy password and empties the host, in the order given.
fn password_without_host(cx: &mut TestAppContext, s: &Started, host_first: bool) {
    settings(cx, s, ConfigSection::Network);
    if host_first {
        replace_input(cx, s.win, None, "proxy-host", "");
    }
    type_setting(cx, s, 1);
    if !host_first {
        replace_input(cx, s.win, None, "proxy-host", "");
    }
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_proxy_password_counts_without_a_host_too(cx: &mut TestAppContext) {
    for host_first in [false, true] {
        let sb = Sandbox::new();
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{PROXY}"))]);
        let (s, _) = read_only(cx, &sb, &col);
        password_without_host(cx, &s, host_first);
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing));
        let input = open_settings(cx, &s).read_with(cx, |e, cx| {
            let network = e.network().expect("a network").read(cx);
            network.input(NetworkField::Password).clone()
        });
        type_keys(cx, &s, &input, "");
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        s.ws.update(cx, |_, cx| cx.notify());
        frame(cx, s.win);
        let kept = input.read_with(cx, |i, _| *i.value() == *"{{old}}x");
        assert!(kept, "{host_first}: the password is lost");
        assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing));
        act(cx, &s, CloseTab);
        assert!(confirm_open(cx), "{host_first}: no question asked");
    }
}

#[gpui_kit::test]
fn a_save_leaves_no_mark_for_a_password_without_a_host(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{PROXY}"))]);
    let s = started(cx, &col);
    password_without_host(cx, &s, true);
    assert_eq!(settings_waiting(cx, &s), Some(Waiting::Typing));
    act(cx, &s, SaveActive);
    assert!(!holding(cx, &s), "still counted after the save");
    assert_eq!(settings_waiting(cx, &s), None);
    act(cx, &s, CloseTab);
    assert!(!confirm_open(cx), "asks again after the save");
    assert_eq!(tabs(cx, &s), 0);
}

#[gpui_kit::test]
fn another_proxy_choice_is_refused_at_once(cx: &mut TestAppContext) {
    let inherited = PROXY.replace("inherit: false", "inherit: true");
    for (text, picked, shown) in [
        (inherited.as_str(), 2, ProxyChoice::Inherit),
        (PROXY, 1, ProxyChoice::Custom),
    ] {
        let sb = Sandbox::new();
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{text}"))]);
        let (s, _) = read_only(cx, &sb, &col);
        let ed = settings(cx, &s, ConfigSection::Network);
        let network = ed.read_with(cx, |e, _| e.network().expect("a network").clone());
        assert_eq!(network.read_with(cx, |n, _| n.choice()), shown);
        cx.update_window(s.win, |_, w, cx| {
            w.within("proxy-mode").click(picked as usize, cx)
        })
        .unwrap();
        frame(cx, s.win);
        assert_eq!(network.read_with(cx, |n, _| n.choice()), shown);
        let fields = present(cx, s.win, "proxy-password");
        assert_eq!(fields, shown == ProxyChoice::Custom);
    }
}

// A save takes the other settings along and closes the tab, so the password has to be named.
#[gpui_kit::test]
fn saving_on_close_tells_of_a_password_without_a_host(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{PROXY}"))]);
    let s = started(cx, &col);
    password_without_host(cx, &s, true);
    act(cx, &s, CloseTab);
    answer_confirm(cx, "confirm-save");
    settle(cx);
    assert_eq!(tabs(cx, &s), 0);
    let told = cx.update(|cx| {
        let log = apinata_app::notice_log::log(cx);
        let texts = log.read(cx).records().map(|r| r.text.to_string());
        texts.filter(|t| t.contains("Proxy")).collect::<Vec<_>>()
    });
    let warning = "Not saved: Proxy: fill in a host to use a custom proxy";
    // The log could hold the password, so a failure prints only how much it has.
    assert!(told == [warning], "{} notices, not as expected", told.len());
}

#[gpui_kit::test]
fn saving_on_close_tells_only_of_a_host_override_with_something_in_it(cx: &mut TestAppContext) {
    http_ready(cx);
    for (host, warnings) in [("", 0), ("fake.test", 1)] {
        let col = write_tree(&[("opencollection.yml", ROOT)]);
        let s = started(cx, &col);
        settings(cx, &s, ConfigSection::Network);
        let edit = Command::Edit {
            target: Target::Collection,
            edit: Edit::Docs("new".into()),
        };
        apply(cx, &s.ws, &s.root, edit);
        cx.update_window(s.win, |_, w, cx| w.click("host-add", cx))
            .unwrap();
        type_at_end(cx, s.win, None, ("host-name", 0usize), host);
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-save");
        settle(cx);
        assert_eq!(tabs(cx, &s), 0, "{host:?}");
        let told = cx.update(|cx| {
            let log = apinata_app::notice_log::log(cx);
            let texts = log.read(cx).records().map(|r| r.text.to_string());
            texts.filter(|t| t.contains("Host override")).count()
        });
        assert_eq!(told, warnings, "{host:?}");
    }
}

#[gpui_kit::test]
fn a_custom_proxy_never_sent_can_be_left_again_when_nothing_is_typed(cx: &mut TestAppContext) {
    http_ready(cx);
    let (sb, col) = (Sandbox::new(), write_tree(&[("opencollection.yml", ROOT)]));
    shared_origin(&sb, col.path());
    let (s, _) = team_started(cx, &sb, &col, |_, _| {});
    start_team_as(cx, &sb, &s, Role::Write, Duration::from_millis(50));
    let ed = settings(cx, &s, ConfigSection::Network);
    let network = ed.read_with(cx, |e, _| e.network().expect("a network").clone());
    let pick = |cx: &mut TestAppContext, choice: usize| {
        cx.update_window(s.win, |_, w, cx| w.within("proxy-mode").click(choice, cx))
            .unwrap();
        frame(cx, s.win);
        network.read_with(cx, |n, _| n.choice())
    };
    assert_eq!(pick(cx, 2), ProxyChoice::Custom);
    (s.ws).update(cx, |w, cx| w.set_team_role(&s.root, Role::Read, cx));
    wait_for(cx, "the folder to refuse edits", |cx| {
        (s.ws).read_with(cx, |w, _| w.is_team_read_only(&s.root))
    });
    assert_eq!(pick(cx, 1), ProxyChoice::Custom, "the file has no Off");
    let password = network.read_with(cx, |n, _| n.input(NetworkField::Password).clone());
    type_keys(cx, &s, &password, "x");
    assert_eq!(pick(cx, 0), ProxyChoice::Custom, "a password is typed");
    assert!(holding(cx, &s), "the password is lost");
    type_keys(cx, &s, &password, "");
    cx.simulate_keystrokes(s.win, "backspace");
    frame(cx, s.win);
    assert_eq!(pick(cx, 0), ProxyChoice::Inherit, "as the file has it");
    assert_eq!(settings_waiting(cx, &s), None);
}

// The method stays typed meanwhile: the mark then does not change, and nothing else would put the
// tags back.
#[gpui_kit::test]
fn a_tag_that_cannot_be_removed_stays_shown(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let path = col.path().join("a.yml");
    let text = std::fs::read_to_string(&path).unwrap();
    let tags = "  seq: 1\n  tags:\n    - slow\n    - kept\n";
    std::fs::write(&path, text.replacen("  seq: 1\n", tags, 1)).unwrap();
    let (s, _) = read_only(cx, &sb, &col);
    type_in(cx, &s, &boxes()[5]);
    show(cx, &s, &boxes()[4]);
    let chips = |cx: &mut TestAppContext| {
        (0..4usize)
            .filter(|&ix| present(cx, s.win, ("tag-chip", ix)))
            .count()
    };
    let remove = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.click(("tag-remove", 0usize), cx))
            .unwrap();
        frame(cx, s.win);
    };
    let mut shown = vec![chips(cx)];
    for _ in 0..2 {
        remove(cx);
        shown.push(chips(cx));
    }
    type_at_end(cx, s.win, None, "tag-text", "");
    press_key(cx, s.win, "backspace");
    shown.push(chips(cx));
    assert_eq!(shown, [2; 4], "at first, two clicks, Backspace");
    assert!(holding(cx, &s), "the method is lost");
    allow_edits(cx, &s);
    remove(cx);
    assert_eq!(chips(cx), 1);
}
