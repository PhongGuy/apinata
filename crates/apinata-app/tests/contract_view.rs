//! The Tests tab's Contract block: each check with its verdict, a skipped check's reason and a
//! failure's place.

use crate::contract_cache::{BROKEN, GOOD, ON, PETS, SPEC, on_with};
use crate::contract_send::{Checked, note, sent};
use crate::support;
use crate::support::Opened as _;

use apinata_app::response_pane::{ResponsePane, ResponseTab, check_counts, tests_total};
use apinata_app::tests_view::{contract_failure_line, contract_line, contract_summary, tests_tone};
use apinata_app::ui::Tone;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions};
use support::*;

pub const TYPE_AT: &str = "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";

pub fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

/// The response pane on its Tests tab over `s`'s result.
pub fn tests_tab(cx: &mut TestAppContext, s: &Checked) -> (AnyWindowHandle, Entity<ResponsePane>) {
    support::init(cx);
    let model = s.model.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    view.update(cx, |p, cx| p.set_tab(ResponseTab::Tests, cx));
    cx.run_until_parked();
    (win, view)
}

#[gpui_kit::test]
fn a_failed_body_check_shows_where_and_why(cx: &mut TestAppContext) {
    let s = sent(cx, BROKEN, ON, SPEC, PETS);
    let (win, view) = tests_tab(cx, &s);
    assert_eq!(
        label(cx, win, "contract-heading").as_deref(),
        Some("Contract")
    );
    assert_eq!(
        label(cx, win, "contract-summary").as_deref(),
        Some("2 passed, 1 failed, 0 skipped")
    );
    assert_eq!(
        label(cx, win, "contract-operation").as_deref(),
        Some("GET /pets")
    );
    assert_eq!(
        label(cx, win, ("contract", 0usize)).as_deref(),
        Some("Status")
    );
    assert_eq!(
        label(cx, win, ("contract", 1usize)).as_deref(),
        Some("Content type")
    );
    assert_eq!(
        label(cx, win, ("contract", 2usize)).as_deref(),
        Some("Body")
    );
    assert_eq!(
        label(cx, win, ("contract-failure", 0usize)),
        Some(format!(
            "/items/1/id: expected integer, found string ({TYPE_AT})"
        ))
    );
    assert_eq!(
        label(cx, win, "tests-total").as_deref(),
        Some("2 passed, 1 failed")
    );
    assert!(!present(cx, win, "tests-none"));
    assert_eq!(
        view.read_with(cx, |p, cx| p.tab_count(ResponseTab::Tests, cx)),
        Some(3)
    );
    assert_eq!(tests_tone(&s.result), Tone::Danger);
    assert!(view.read_with(cx, |p, cx| p.count_is_danger(ResponseTab::Tests, cx)));
    // A failed tab's badge reads in words, not as a count.
    assert_eq!(
        view.read_with(cx, |p, cx| p.badge_text(ResponseTab::Tests, cx))
            .as_deref(),
        Some("1 failed")
    );
    // The Failed filter keeps the failed check and its failure, and drops the passes.
    view.update(cx, |p, cx| {
        p.set_tests_filter(Some(apinata_app::response_pane::TestFilter::Failed), cx)
    });
    cx.run_until_parked();
    assert!(!present(cx, win, ("contract", 0usize)));
    assert!(present(cx, win, ("contract", 2usize)));
    assert!(present(cx, win, ("contract-failure", 0usize)));
    assert!(!present(cx, win, "tests-filter-none"));
}

#[gpui_kit::test]
fn a_request_that_matches_no_operation_says_so_plainly(cx: &mut TestAppContext) {
    // A literal URL on a path the description has no operation for.
    let s = sent(cx, GOOD, ON, SPEC, "{uri}/owners");
    let (win, _view) = tests_tab(cx, &s);
    assert_eq!(
        label(cx, win, ("contract", 0usize)).as_deref(),
        Some("Operation (skipped: no operation in the description matches this request)")
    );
    assert!(!present(cx, win, "contract-operation"));
    assert_eq!(
        label(cx, win, "contract-summary").as_deref(),
        Some("0 passed, 0 failed, 1 skipped")
    );
    assert!(!present(cx, win, "tests-none"));
    assert_eq!(tests_tone(&s.result), Tone::Muted);
}

#[gpui_kit::test]
fn the_counts_and_lines_are_the_rows_words(cx: &mut TestAppContext) {
    let s = sent(cx, BROKEN, ON, SPEC, PETS);
    let c = check_counts(&s.result);
    assert_eq!((c.passed, c.failed, c.skipped, c.errored), (2, 1, 0, 0));
    assert_eq!(
        tests_total(&s.result).as_deref(),
        Some("2 passed, 1 failed")
    );
    assert_eq!(
        contract_summary(&s.result).as_deref(),
        Some("2 passed, 1 failed, 0 skipped")
    );
    let report = s.result.contract.as_ref().expect("checked");
    assert_eq!(
        contract_line(&report.checks[0]),
        ("pass", "Status".to_owned())
    );
    assert_eq!(
        contract_line(&report.checks[2]),
        ("fail", "Body".to_owned())
    );
    // A status the operation does not declare fails with no place in the body.
    let contract = apinata_core::contract::Contract::parse(
        &apinata_core::Collection::open(s.col.path()).expect("opens"),
        SPEC.as_bytes(),
    )
    .expect("parses");
    let mut odd = (*s.result).clone();
    let response = apinata_core::Response::new(404).with_text_body("");
    odd.contract = Some(contract.check(
        &ip("a.yml"),
        PETS,
        "http://127.0.0.1:9/pets",
        apinata_core::contract::WrittenPathFit::Exact,
        "GET",
        &response,
    ));
    let status = &odd.contract.as_ref().expect("checked").checks[0];
    assert_eq!(contract_line(status), ("fail", "Status".to_owned()));
    assert_eq!(
        contract_failure_line(&status.failures[0], &odd),
        "status is not declared for this operation (/paths/~1pets/get/responses)"
    );
    let unchecked = {
        let mut r = (*s.result).clone();
        r.contract = None;
        r
    };
    assert_eq!(contract_summary(&unchecked), None);
}

#[gpui_kit::test]
fn a_description_that_did_not_load_reads_not_checked(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, &on_with("missing.json"), SPEC, PETS);
    let (win, _view) = tests_tab(cx, &s);
    assert_eq!(
        label(cx, win, "contract-note").as_deref(),
        Some(
            "Not checked: the OpenAPI description could not be read: there is no file at that path"
        )
    );
    assert!(present(cx, win, "contract-note-retry"));
    assert!(!present(cx, win, "contract-heading"));
}

#[gpui_kit::test]
fn retry_loads_again_and_says_what_it_found(cx: &mut TestAppContext) {
    let s = sent(cx, GOOD, &on_with("later.json"), SPEC, PETS);
    let (win, _view) = tests_tab(cx, &s);
    let press = |cx: &mut TestAppContext| {
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.click("contract-note-retry", cx))
            .unwrap();
    };
    // The file now exists but does not parse: the retry's own, different, reason shows.
    std::fs::write(s.col.path().join("later.json"), "{").unwrap();
    press(cx);
    wait_real(cx, |cx| {
        note(cx, &s)
            .is_some_and(|n| n.starts_with("Not checked: the OpenAPI description does not parse: "))
    });
    assert!(present(cx, win, "contract-note-retry"));
    // A good file loads; the note says to send again and offers no further retry.
    std::fs::write(s.col.path().join("later.json"), SPEC).unwrap();
    press(cx);
    wait_real(cx, |cx| {
        note(cx, &s).as_deref() == Some(apinata_app::send_model::CONTRACT_LOADED)
    });
    assert_eq!(
        label(cx, win, "contract-note").as_deref(),
        Some(apinata_app::send_model::CONTRACT_LOADED)
    );
    assert!(!present(cx, win, "contract-note-retry"));
    assert_eq!(served(cx, &s.server).len(), 1, "a retry sends no request");
    let shown = s.model.read_with(cx, |m, _| match m.state() {
        apinata_app::send_model::SendState::Done(r) => r.contract.is_some(),
        _ => panic!("no result"),
    });
    assert!(!shown, "the shown response stays unchecked");
}

#[gpui_kit::test]
fn retry_after_checks_were_switched_off_clears_the_note(cx: &mut TestAppContext) {
    use apinata_app::command::{Command, Edit, Target};
    use apinata_core::contract::ContractSetting;
    let s = sent(cx, GOOD, &on_with("later.json"), SPEC, PETS);
    let (win, _view) = tests_tab(cx, &s);
    let before = note(cx, &s).expect("a not-checked note shows");
    assert!(present(cx, win, "contract-note-retry"));
    // The person switches checks off in the collection settings, unsaved, then presses Retry.
    let edit = Edit::Contract(ContractSetting::new(false, Some("later.json".into())));
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.send(
            &root,
            Command::Edit {
                target: Target::Collection,
                edit,
            },
            cx,
        )
    })
    .expect("the collection is open");
    cx.run_until_parked();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("contract-note-retry", cx))
        .unwrap();
    wait_real(cx, |cx| note(cx, &s).as_deref() != Some(before.as_str()));
    assert_eq!(note(cx, &s), None, "checks are off: nothing to note");
    assert!(!present(cx, win, "contract-note-retry"));
    assert_eq!(served(cx, &s.server).len(), 1, "a retry sends no request");
}

#[test]
fn the_guide_documents_the_apps_contract_checks() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GUIDE.md");
    let guide = std::fs::read_to_string(path).expect("GUIDE.md");
    let section = guide
        .split("### Contract checks")
        .nth(1)
        .expect("the section");
    let section = section.split("\n### ").next().expect("its text");
    for phrase in [
        "In the app,",
        "Check responses",
        "Tests tab",
        "Operation (skipped: no operation in the description matches this request)",
        "Not checked",
        "Fetch again",
        "only after the app asked",
    ] {
        assert!(section.contains(phrase), "the section lacks {phrase:?}");
    }
}

#[test]
fn the_guide_states_what_fetch_and_never_cover() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GUIDE.md");
    let guide = std::fs::read_to_string(path).expect("GUIDE.md");
    let section = guide
        .split("### Contract checks")
        .nth(1)
        .expect("the section");
    let section = section.split("\n### ").next().expect("its text");
    // The paragraph is wrapped, so it is read with its line breaks as spaces.
    let section = section.split_whitespace().collect::<Vec<_>>().join(" ");
    for phrase in [
        "once per address for each collection",
        "Fetch allows this address (scheme, host and port); choosing Never refuses the whole host",
        "lists these answers under `Remembered`",
        "the app asks again before the next fetch",
        "except for a link you typed since opening this collection",
        "A description already loaded stays in use until then",
        "removes that whole-host refusal",
        "A redirect of the description must stay on its address",
        "remembers a typed link's address",
    ] {
        assert!(section.contains(phrase), "the section lacks {phrase:?}");
    }
}
