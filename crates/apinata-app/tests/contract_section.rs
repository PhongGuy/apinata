//! The collection's Contract setting: the switch, the description source and Fetch again.

use crate::contract_cache::{GOOD, ON, PETS, SPEC, on_with, tree};
use crate::contract_consent as consent;
use crate::contract_send::{note, resend, sent};
use crate::support;
use crate::support::Opened as _;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::config_editor::{ConfigEditor, ConfigSection, ConfigTarget};
use apinata_app::contract_cache::{ContractLoad, ContractPlan};
use apinata_app::contract_section::ContractSection;
use apinata_app::model::CollectionModel;
use apinata_core::ScriptTrust;
use apinata_core::contract::ContractSetting;
use apinata_core::import::SpecLocation;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::*;
use wiremock::ResponseTemplate;

type Host = Entity<SectionHost<ContractSection>>;

// A link on its way to being typed, and the link it becomes. Neither name is looked up: the
// tests that fetch them send every request to a loopback stand-in.
const HALF: &str = "http://specs.example.inv";
const HALF_HOST: &str = "specs.example.inv";
pub const WHOLE: &str = "http://specs.example.invalid/openapi.json";

// Only stored, shown and compared in the tests that use them: no load of them is carried out.
const FILE_LINK: &str = "https://specs.example.invalid/openapi.json";
const TYPED_LINK: &str = "https://typed.example.invalid/openapi.json";

fn section(cx: &mut TestAppContext, setting: ContractSetting) -> (AnyWindowHandle, Host) {
    let (win, host) = host_section(cx, ContractSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&setting, w, cx))
    })
    .unwrap();
    frame(cx, win);
    (win, host)
}

fn last(cx: &mut TestAppContext, host: &Host) -> Option<ContractSetting> {
    host.read_with(cx, |h, _| {
        h.edits.iter().rev().find_map(|e| match e {
            Edit::Contract(v) => Some(v.clone()),
            _ => None,
        })
    })
}

/// Every setting the section emitted, oldest first.
fn emitted(cx: &mut TestAppContext, host: &Host) -> Vec<ContractSetting> {
    host.read_with(cx, |h, _| {
        let contract = |e: &Edit| match e {
            Edit::Contract(v) => Some(v.clone()),
            _ => None,
        };
        h.edits.iter().filter_map(contract).collect()
    })
}

fn editor(
    cx: &mut TestAppContext,
    ws: &Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    target: ConfigTarget,
) -> (AnyWindowHandle, Entity<ConfigEditor>) {
    let (ws, root) = (ws.clone(), root.to_path_buf());
    cx.update(|cx| {
        gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
            cx.new(|cx| ConfigEditor::new(ws, root, target, w, cx))
        })
    })
    .opened(cx)
    .unwrap()
}

/// The collection's settings open on the Contract section, with the section itself.
pub fn contract_editor(
    cx: &mut TestAppContext,
    ws: &Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> (AnyWindowHandle, Entity<ContractSection>) {
    let (win, ed) = editor(cx, ws, root, ConfigTarget::Collection);
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.run_until_parked();
    frame(cx, win);
    let section = ed
        .read_with(cx, |e, _| e.contract().cloned())
        .expect("the section");
    // The editor lives as long as its window, which the app keeps open.
    (win, section)
}

pub fn press_fetch_again(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-refetch", cx)
    })
    .unwrap();
}

/// Enter in the focused field, which commits what it holds.
pub fn press_enter(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, win);
}

pub fn status(cx: &mut TestAppContext, section: &Entity<ContractSection>) -> Option<String> {
    section.read_with(cx, |s, _| s.status().map(str::to_owned))
}

fn plan(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> ContractPlan {
    let (reply, answer) = async_channel::bounded(1);
    send(cx, model, Command::Contract { reply });
    cx.run_until_parked();
    answer.try_recv().expect("the actor replied")
}

/// The load the collection hands out for its source as it stands, ended as failed so the
/// next call is handed a fresh one.
fn fresh_load(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> ContractLoad {
    send(cx, model, Command::ContractRetry);
    let load = match plan(cx, model) {
        ContractPlan::Load(load) => load,
        other => panic!("{other:?}"),
    };
    let report = Command::ContractLoaded {
        ticket: load.ticket,
        outcome: Err("not loaded in this test".into()),
    };
    send(cx, model, report);
    cx.run_until_parked();
    load
}

fn set_contract(cx: &mut TestAppContext, model: &Entity<CollectionModel>, source: Option<&str>) {
    let edit = Edit::Contract(ContractSetting::new(true, source.map(str::to_owned)));
    let target = Target::Collection;
    send(cx, model, Command::Edit { target, edit });
    cx.run_until_parked();
}

/// Another program rewrites the collection file with `link` as its description, and the
/// collection reloads it.
fn arrives(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    dir: &tempfile::TempDir,
    link: &str,
) {
    let path = dir.path().join("opencollection.yml");
    std::fs::write(&path, format!("{ROOT}{}", on_with(link))).unwrap();
    send(cx, model, Command::Reload(vec![path]));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn loading_shows_the_setting_and_emits_nothing(cx: &mut TestAppContext) {
    let shown = ContractSetting::new(true, Some("specs/api.json".into()));
    let (win, host) = section(cx, shown.clone());
    for id in ["contract-enabled", "contract-source", "contract-refetch"] {
        assert!(present(cx, win, id), "{id}");
    }
    assert!(!present(cx, win, "contract-status"));
    let s = host.read_with(cx, |h, _| h.view.clone());
    assert_eq!(s.read_with(cx, |s, cx| s.setting(cx)), shown);
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
}

#[gpui_kit::test]
fn the_switch_and_the_source_each_emit_the_whole_setting(cx: &mut TestAppContext) {
    let (win, host) = section(cx, ContractSetting::default());
    cx.update_window(win, |_, w, cx| w.click("contract-enabled", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(last(cx, &host), Some(ContractSetting::new(true, None)));
    replace_input(cx, win, None, "contract-source", "specs/api.json");
    press_enter(cx, win);
    assert_eq!(
        last(cx, &host),
        Some(ContractSetting::new(true, Some("specs/api.json".into())))
    );
    replace_input(cx, win, None, "contract-source", "  ");
    press_enter(cx, win);
    assert_eq!(last(cx, &host), Some(ContractSetting::new(true, None)));
}

#[gpui_kit::test]
fn a_status_is_shown_under_the_button_and_a_load_never_echoes(cx: &mut TestAppContext) {
    let (win, host) = section(cx, ContractSetting::default());
    let s = host.read_with(cx, |h, _| h.view.clone());
    s.update(cx, |s, cx| {
        s.set_status(Some("Description loaded".into()), cx)
    });
    frame(cx, win);
    assert!(present(cx, win, "contract-status"));
    assert_eq!(
        s.read_with(cx, |s, _| s.status().map(str::to_owned))
            .as_deref(),
        Some("Description loaded")
    );
    // A link that arrives in a snapshot is shown, and showing it sends no edit of its own.
    let arrived = ContractSetting::new(true, Some(FILE_LINK.into()));
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&arrived, w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(s.read_with(cx, |s, cx| s.setting(cx)), arrived);
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
}

#[gpui_kit::test]
fn only_the_collection_has_the_section_and_it_shows_the_file(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    std::fs::create_dir(dir.path().join("users")).unwrap();
    std::fs::write(dir.path().join("users/folder.yml"), folder("Users")).unwrap();
    let (_state, ws, root) = open_dir(cx, &dir);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (_fw, in_folder) = editor(cx, &ws, &root, ConfigTarget::Folder(ip("users")));
    assert!(!in_folder.read_with(cx, |e, _| e.sections().contains(&ConfigSection::Contract)));
    let (win, ed) = editor(cx, &ws, &root, ConfigTarget::Collection);
    assert!(ed.read_with(cx, |e, _| e.sections().contains(&ConfigSection::Contract)));
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.run_until_parked();
    frame(cx, win);
    assert!(present(cx, win, "config-contract"));
    let s = ed
        .read_with(cx, |e, _| e.contract().cloned())
        .expect("the section");
    assert_eq!(
        s.read_with(cx, |s, cx| s.setting(cx)),
        ContractSetting::new(true, Some("openapi.json".into()))
    );
}

#[gpui_kit::test]
fn an_unsaved_edit_decides_the_next_send_and_marks_a_typed_link(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", "", SPEC, PETS);
    let model = open(cx, &dir);
    assert!(matches!(plan(cx, &model), ContractPlan::Off));
    set_contract(cx, &model, Some(FILE_LINK));
    match plan(cx, &model) {
        ContractPlan::Load(load) => assert!(load.typed, "the person typed this link"),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn ticking_the_switch_over_a_link_from_the_file_is_not_typing_it(cx: &mut TestAppContext) {
    let off = format!(
        "extensions:\n  apinata:\n    contract:\n      enabled: false\n      source: \"{FILE_LINK}\"\n"
    );
    let dir = tree("http://127.0.0.1:1", &off, SPEC, PETS);
    let model = open(cx, &dir);
    set_contract(cx, &model, Some(FILE_LINK));
    match plan(cx, &model) {
        ContractPlan::Load(load) => assert!(!load.typed, "the link came with the file"),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn changing_a_link_from_the_file_and_changing_it_back_is_not_typing_it(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", &on_with(FILE_LINK), SPEC, PETS);
    let model = open(cx, &dir);
    // One more character and one fewer: the link is the file's own again.
    set_contract(cx, &model, Some(&format!("{FILE_LINK}x")));
    assert!(fresh_load(cx, &model).typed, "the changed link was typed");
    set_contract(cx, &model, Some(FILE_LINK));
    let back = fresh_load(cx, &model);
    assert_eq!(back.location, SpecLocation::Link(FILE_LINK.to_owned()));
    assert!(!back.typed, "the link came with the file");
    // Typing another link and discarding the edit leaves the file's link, unmarked.
    set_contract(cx, &model, Some(TYPED_LINK));
    assert!(fresh_load(cx, &model).typed);
    send(cx, &model, Command::Revert(Target::Collection));
    cx.run_until_parked();
    let reverted = fresh_load(cx, &model);
    assert_eq!(reverted.location, SpecLocation::Link(FILE_LINK.to_owned()));
    assert!(!reverted.typed, "the link came with the file");
}

#[gpui_kit::test]
fn a_link_that_arrives_in_the_file_is_never_marked_typed(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", "", SPEC, PETS);
    let model = open(cx, &dir);
    set_contract(cx, &model, Some(TYPED_LINK));
    assert!(fresh_load(cx, &model).typed);
    send(cx, &model, Command::Save(Target::Collection));
    cx.run_until_parked();
    assert!(fresh_load(cx, &model).typed, "saving keeps the mark");
    // A pull brings another link: it was never typed here.
    arrives(cx, &model, &dir, FILE_LINK);
    let pulled = fresh_load(cx, &model);
    assert_eq!(pulled.location, SpecLocation::Link(FILE_LINK.to_owned()));
    assert!(!pulled.typed, "the link arrived with the file");
    // Ticking the switch over it changes nothing.
    set_contract(cx, &model, Some(FILE_LINK));
    assert!(!fresh_load(cx, &model).typed);
    // Even the link the person once typed is unmarked when a file brings it back.
    arrives(cx, &model, &dir, TYPED_LINK);
    let returned = fresh_load(cx, &model);
    assert_eq!(returned.location, SpecLocation::Link(TYPED_LINK.to_owned()));
    assert!(!returned.typed, "the link arrived with the file");
}

#[gpui_kit::test]
fn a_typed_link_the_person_cleared_is_not_marked_when_a_file_brings_it(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", "", SPEC, PETS);
    let model = open(cx, &dir);
    set_contract(cx, &model, Some(TYPED_LINK));
    assert!(fresh_load(cx, &model).typed);
    set_contract(cx, &model, None);
    send(cx, &model, Command::Save(Target::Collection));
    cx.run_until_parked();
    arrives(cx, &model, &dir, TYPED_LINK);
    let load = fresh_load(cx, &model);
    assert_eq!(load.location, SpecLocation::Link(TYPED_LINK.to_owned()));
    assert!(!load.typed, "the link arrived with the file");
}

#[gpui_kit::test]
fn fetch_again_loads_past_a_kept_failure_and_says_what_it_found(cx: &mut TestAppContext) {
    http_ready(cx);
    let specs = mock_server(cx, ResponseTemplate::new(404));
    let s = sent(
        cx,
        GOOD,
        &on_with(&format!("{}/openapi.json", specs.uri())),
        "unused",
        PETS,
    );
    resend(cx, &s);
    assert_eq!(served(cx, &specs).len(), 1, "the failure was kept");
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, ed) = editor(cx, &s.ws, &s.root, ConfigTarget::Collection);
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.run_until_parked();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-refetch", cx)
    })
    .unwrap();
    wait_real(cx, |cx| served(cx, &specs).len() == 2);
    let section = ed
        .read_with(cx, |e, _| e.contract().cloned())
        .expect("the section");
    wait_real(cx, |cx| section.read_with(cx, |s, _| s.status().is_some()));
    assert_eq!(
        section
            .read_with(cx, |s, _| s.status().map(str::to_owned))
            .as_deref(),
        Some(
            "Not checked: the OpenAPI description could not be fetched: the server answered HTTP 404"
        )
    );
    assert!(note(cx, &s).is_some());
}

#[gpui_kit::test]
fn fetch_again_says_when_the_description_loaded_or_checks_are_off(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, ON, SPEC, PETS);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, section) = contract_editor(cx, &s.ws, &s.root);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some("Description loaded"));
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-enabled", cx)
    })
    .unwrap();
    cx.run_until_parked();
    press_fetch_again(cx, win);
    wait_real(cx, |cx| {
        status(cx, &section).as_deref() == Some("Contract checks are off")
    });
}

// The three tests below fetch a link on another host. Its name is never looked up: the app's
// proxy setting points at a loopback server, and what that server received is what was fetched.

#[gpui_kit::test]
fn fetch_again_asks_before_fetching_a_link_that_came_with_the_file(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    // Only the API call of the first send has gone out, and nothing to the description's host.
    let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
    while std::time::Instant::now() < until {
        cx.run_until_parked();
        assert!(
            served(cx, &a.specs).is_empty(),
            "not fetched before the answer"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        status(cx, &section),
        None,
        "nothing is found before the answer"
    );
    consent::answer(cx, &a, "contract-fetch-skip");
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some(consent::REFUSED));
    assert!(served(cx, &a.specs).is_empty(), "not now fetches nothing");
    assert_eq!(consent::kept(&a), None);
    // Pressed again and answered Fetch, it fetches: once, and without the link's query shown.
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-allow");
    wait_real(cx, |cx| {
        status(cx, &section).is_some_and(|s| s != consent::REFUSED)
    });
    assert_eq!(served(cx, &a.specs), ["/openapi.json"]);
    assert_eq!(consent::kept(&a), Some(true));
    let found = status(cx, &section).expect("a status");
    assert!(!found.contains("s3cr3t"), "{found}");
}

#[gpui_kit::test]
fn fetch_again_after_never_asks_and_fetches_nothing_unless_told(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-never");
    finished(cx, &a.model);
    wait_real(cx, |_| consent::kept(&a) == Some(false));
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    assert!(
        served(cx, &a.specs).is_empty(),
        "not fetched before the answer"
    );
    consent::answer(cx, &a, "contract-fetch-skip");
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some(consent::REFUSED));
    assert_eq!(consent::kept(&a), Some(false), "never is still kept");
    // A send after it is refused by the kept answer, without a question.
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!consent::asked(cx, &a));
    assert!(served(cx, &a.specs).is_empty(), "never fetches nothing");
}

#[gpui_kit::test]
fn a_link_typed_into_the_setting_is_fetched_without_the_question(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    let typed = "http://typed.example.invalid/typed.json";
    replace_input(cx, win, Some("config-contract"), "contract-source", typed);
    press_enter(cx, win);
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!consent::asked(cx, &a), "a typed link is not asked about");
    assert_eq!(served(cx, &a.specs), ["/typed.json"]);
    // Nothing is kept for later sessions until the link is saved.
    let kept = ScriptTrust::load(&a.trust)
        .ok()
        .and_then(|t| t.contract_fetch(&a.s.root, "typed.example.invalid"));
    assert_eq!(kept, None, "an unsaved typed link allows nothing for good");
    assert_eq!(consent::kept(&a), None);
}

/// The real app over a collection checked against its own file, with the settings open on
/// the Contract section. A fetch of any link is answered with the description.
pub fn typing_app(
    cx: &mut TestAppContext,
) -> (consent::App, AnyWindowHandle, Entity<ContractSection>) {
    let description = ResponseTemplate::new(200).set_body_string(SPEC);
    let a = consent::app_over(cx, GOOD, description, ON);
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    (a, win, section)
}

/// What went out for a description and what the trust file keeps for the half-typed and
/// the whole link's host.
type Reached = (Vec<(String, String)>, Option<bool>, Option<bool>);

fn reached(cx: &mut TestAppContext, a: &consent::App) -> Reached {
    (
        consent::fetched(cx, a),
        consent::kept_for(a, HALF_HOST),
        consent::kept_for(a, consent::HOST),
    )
}

#[gpui_kit::test]
fn a_send_started_while_a_link_is_half_typed_fetches_nothing_for_it(cx: &mut TestAppContext) {
    let (a, win, section) = typing_app(cx);
    replace_input(cx, win, Some("config-contract"), "contract-source", HALF);
    cx.run_until_parked();
    consent::start_send(cx, &a);
    let result = finished(cx, &a.model);
    assert!(!consent::asked(cx, &a), "nothing is asked about either");
    assert_eq!(
        reached(cx, &a),
        (Vec::new(), None, None),
        "nothing is fetched and no answer is kept for a link still being typed"
    );
    assert!(
        result.contract.is_some(),
        "checked against the file as committed"
    );
    // The field keeps what was typed, for the person to finish.
    assert_eq!(
        section
            .read_with(cx, |s, cx| s.setting(cx).source)
            .as_deref(),
        Some(HALF)
    );
}

#[gpui_kit::test]
fn a_committed_link_is_fetched_unasked_and_no_host_is_kept_unsaved(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    replace_input(cx, win, Some("config-contract"), "contract-source", HALF);
    cx.run_until_parked();
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    replace_input(cx, win, Some("config-contract"), "contract-source", WHOLE);
    press_enter(cx, win);
    consent::start_send(cx, &a);
    let result = finished(cx, &a.model);
    assert!(!consent::asked(cx, &a), "a typed link is not asked about");
    let whole = (consent::HOST.to_owned(), "/openapi.json".to_owned());
    assert_eq!(
        reached(cx, &a),
        (vec![whole], None, None),
        "only the committed link is fetched, and no host is kept before a save"
    );
    assert!(
        result.contract.is_some(),
        "checked against the fetched link"
    );
}

#[gpui_kit::test]
fn fetch_again_commits_the_link_in_the_field_before_it_fetches(cx: &mut TestAppContext) {
    let (a, win, section) = typing_app(cx);
    replace_input(cx, win, Some("config-contract"), "contract-source", WHOLE);
    cx.run_until_parked();
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some("Description loaded"));
    assert!(!consent::asked(cx, &a), "a typed link is not asked about");
    let whole = (consent::HOST.to_owned(), "/openapi.json".to_owned());
    assert_eq!(reached(cx, &a), (vec![whole], None, None));
}

#[gpui_kit::test]
fn typing_reaches_nothing_until_the_field_is_left(cx: &mut TestAppContext) {
    let filed = ContractSetting::new(false, Some("specs/api.json".into()));
    let (win, host) = section(cx, filed);
    let s = host.read_with(cx, |h, _| h.view.clone());
    // Focus events carry empty paths while the window is inactive, so no blur would fire.
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    replace_input(cx, win, None, "contract-source", TYPED_LINK);
    frame(cx, win);
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
    // The switch commits at once, over the source as last committed.
    cx.update_window(win, |_, w, cx| w.click("contract-enabled", cx))
        .unwrap();
    cx.run_until_parked();
    let ticked = ContractSetting::new(true, Some("specs/api.json".into()));
    assert_eq!(emitted(cx, &host), std::slice::from_ref(&ticked));
    // The snapshot that answers the tick leaves the typing alone and is no edit.
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&ticked, w, cx)))
        .unwrap();
    frame(cx, win);
    assert_eq!(
        s.read_with(cx, |s, cx| s.setting(cx).source).as_deref(),
        Some(TYPED_LINK)
    );
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 1);
    // Leaving the field commits the link, once.
    let elsewhere = host.read_with(cx, |h, _| h.elsewhere.clone());
    cx.update_window(win, |_, w, cx| elsewhere.focus(w, cx))
        .unwrap();
    frame(cx, win);
    let typed = ContractSetting::new(true, Some(TYPED_LINK.into()));
    assert_eq!(emitted(cx, &host), [ticked, typed]);
}

#[gpui_kit::test]
fn discarding_drops_a_source_typed_but_not_committed(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, ON, SPEC, PETS);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, section) = contract_editor(cx, &s.ws, &s.root);
    replace_input(
        cx,
        win,
        Some("config-contract"),
        "contract-source",
        "other.json",
    );
    cx.run_until_parked();
    let shown = |cx: &mut TestAppContext| section.read_with(cx, |s, cx| s.setting(cx).source);
    assert_eq!(shown(cx).as_deref(), Some("other.json"));
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Revert(Target::Collection), cx)
    });
    frame(cx, win);
    assert_eq!(shown(cx).as_deref(), Some("openapi.json"));
    // Nothing of it is left to commit: the collection still reads its file.
    press_enter(cx, win);
    assert!(resend(cx, &s).contract.is_some());
    assert_eq!(note(cx, &s), None);
}

// The file's link with a space after it, which no one typed. Never looked up: every fetch of
// it goes to the loopback stand-in.
const SPACED: &str = "http://specs.example.invalid/openapi.json ";

/// The real app over a collection whose file holds `SPACED`, with the settings open on the
/// Contract section. A fetch of the link is answered with the description.
fn spaced_app(cx: &mut TestAppContext) -> (consent::App, AnyWindowHandle, Entity<ContractSection>) {
    let description = ResponseTemplate::new(200).set_body_string(SPEC);
    let a = consent::app_over(cx, GOOD, description, &on_with(SPACED));
    assert_eq!(
        held(cx, &a.s.ws, &a.s.root).0.source.as_deref(),
        Some(SPACED)
    );
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    (a, win, section)
}

/// The Contract setting the collection holds, and whether the collection has unsaved edits.
pub fn held(
    cx: &mut TestAppContext,
    ws: &Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> (ContractSetting, bool) {
    cx.run_until_parked();
    let snapshot = ws
        .read_with(cx, |w, cx| w.snapshot(root, cx))
        .expect("open");
    let settings = &snapshot.content.collection;
    (
        settings.contract.clone().expect("a setting"),
        settings.dirty,
    )
}

/// Waits for the question or a fetch of the description, whichever comes first.
pub fn asked_or_fetched(cx: &mut TestAppContext, a: &consent::App) {
    wait_real(cx, |cx| {
        consent::asked(cx, a) || !consent::fetched(cx, a).is_empty()
    });
}

/// Clicks into the source field and leaves it again, typing nothing.
fn click_in_and_leave(cx: &mut TestAppContext, win: AnyWindowHandle) {
    // Focus events carry empty paths while the window is inactive, so no blur would fire.
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-source", cx)
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.blur(cx)).unwrap();
    frame(cx, win);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn leaving_the_unedited_field_is_not_typing_the_files_link(cx: &mut TestAppContext) {
    let (a, win, _section) = spaced_app(cx);
    click_in_and_leave(cx, win);
    consent::start_send(cx, &a);
    asked_or_fetched(cx, &a);
    assert_eq!(
        (consent::fetched(cx, &a), consent::kept(&a)),
        (Vec::new(), None),
        "nothing is fetched before the answer, and no answer is kept"
    );
    assert!(
        consent::asked(cx, &a),
        "a link from the file is asked about"
    );
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
    assert_eq!(
        (consent::fetched(cx, &a), consent::kept(&a)),
        (Vec::new(), None)
    );
    // Leaving the field was no edit: the collection holds its file's text, unchanged.
    let spaced = ContractSetting::new(true, Some(SPACED.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (spaced, false));
}

#[gpui_kit::test]
fn fetch_again_on_the_files_unedited_link_asks_and_marks_nothing(cx: &mut TestAppContext) {
    let (a, win, section) = spaced_app(cx);
    // Pressed twice: a link marked as typed by the first press would be fetched by the second.
    for _ in 0..2 {
        press_fetch_again(cx, win);
        asked_or_fetched(cx, &a);
        assert_eq!(
            (consent::fetched(cx, &a), consent::kept(&a)),
            (Vec::new(), None),
            "nothing is fetched before the answer, and no answer is kept"
        );
        assert!(
            consent::asked(cx, &a),
            "a link from the file is asked about"
        );
        consent::answer(cx, &a, "contract-fetch-skip");
        wait_real(cx, |cx| status(cx, &section).is_some());
        assert_eq!(status(cx, &section).as_deref(), Some(consent::REFUSED));
    }
    assert_eq!(
        (consent::fetched(cx, &a), consent::kept(&a)),
        (Vec::new(), None)
    );
    let spaced = ContractSetting::new(true, Some(SPACED.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (spaced, false));
}

#[gpui_kit::test]
fn a_field_no_one_edited_emits_nothing_whatever_the_file_held(cx: &mut TestAppContext) {
    let sources = [
        "specs/api.json ",
        " specs/api.json",
        "\tspecs/api.json\t",
        "   ",
        "specs/api.json\n",
        "specs/api.json\r\n",
        "specs/\napi.json",
        "\u{a0}specs/api.json\u{a0}",
        "\u{feff}specs/api.json",
    ];
    // Each source that was sent back as an edit, with what was sent.
    let mut echoed = Vec::new();
    for source in sources {
        let (win, host) = section(cx, ContractSetting::new(true, Some(source.into())));
        cx.update_window(win, |_, w, _| w.activate_window())
            .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.click("contract-source", cx))
            .unwrap();
        frame(cx, win);
        press_enter(cx, win);
        let elsewhere = host.read_with(cx, |h, _| h.elsewhere.clone());
        cx.update_window(win, |_, w, cx| elsewhere.focus(w, cx))
            .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.click("contract-refetch", cx))
            .unwrap();
        cx.run_until_parked();
        for sent in emitted(cx, &host) {
            echoed.push((source, sent.source));
        }
    }
    assert_eq!(echoed, [], "no edit without the person editing");
}

#[gpui_kit::test]
fn saving_with_the_caret_still_in_the_field_writes_the_link_shown(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, ON, SPEC, PETS);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, _section) = contract_editor(cx, &s.ws, &s.root);
    replace_input(
        cx,
        win,
        Some("config-contract"),
        "contract-source",
        TYPED_LINK,
    );
    cx.run_until_parked();
    // Save by its key, with no Enter and the field still focused.
    cx.update_window(win, |_, w, cx| w.press(&key("s"), cx))
        .unwrap();
    cx.run_until_parked();
    let typed = ContractSetting::new(true, Some(TYPED_LINK.into()));
    let written = apinata_core::Collection::open(&s.root).expect("opens");
    assert_eq!(
        written.file().contract(),
        typed,
        "the file holds what is shown"
    );
    assert_eq!(held(cx, &s.ws, &s.root), (typed, false));
}

#[gpui_kit::test]
fn closing_the_settings_tab_commits_nothing_typed_but_not_committed(cx: &mut TestAppContext) {
    let description = ResponseTemplate::new(200).set_body_string(SPEC);
    let a = consent::app_over(cx, GOOD, description, ON);
    let kind = apinata_app::tabs::TabKind::Collection;
    let tab = (a.s.ws).update(cx, |w, cx| w.open_settings(&a.s.root, kind, cx));
    let tab = tab.expect("a settings tab");
    frame(cx, a.s.win);
    let area = a.s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    let ed = area
        .read_with(cx, |area, _| area.config_editor(tab).cloned())
        .expect("the editor");
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.update_window(a.s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, a.s.win);
    replace_input(
        cx,
        a.s.win,
        Some("config-contract"),
        "contract-source",
        WHOLE,
    );
    cx.run_until_parked();
    cx.update_window(a.s.win, |_, w, cx| {
        area.update(cx, |area, cx| area.close(vec![tab], w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, a.s.win);
    frame(cx, a.s.win);
    assert!(a.s.ws.read_with(cx, |w, _| w.tabs().get(tab).is_none()));
    // The typed text went with the tab: the collection holds its file's setting, unedited.
    let filed = ContractSetting::new(true, Some("openapi.json".into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (filed, false));
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!consent::asked(cx, &a));
    assert_eq!(reached(cx, &a), (Vec::new(), None, None));
}
