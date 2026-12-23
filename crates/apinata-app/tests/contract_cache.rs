//! The contract cache: what a send is told, what is kept, and when a description is loaded
//! again.

use crate::support;

use apinata_app::command::Command;
use apinata_app::contract_cache::{ContractCache, ContractLoad, ContractPlan};
use apinata_core::contract::{
    Contract, ContractCheckKind, ContractSetting, ContractVerdict, WrittenPathFit,
};
use apinata_core::import::SpecLocation;
use apinata_core::{Collection, ContractAnswer, DescriptionOrigin, Response};
use gpui_kit::TestAppContext;
use support::*;
use tempfile::TempDir;

/// `/pets` answers a page of items with integer ids; `/tagged` an object of integers.
pub const SPEC: &str = r#"{"openapi":"3.0.3","info":{"title":"p","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","required":["items"],"properties":{"items":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}}}}}}}}}},"/tagged":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","additionalProperties":{"type":"integer"}}}}}}}}}}"#;
/// `/pets` with any JSON body allowed.
pub const LOOSE: &str = r#"{"openapi":"3.0.3","info":{"title":"p","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{}}}}}}}}}"#;
pub const GOOD: &str = r#"{"items":[{"id":1},{"id":2}]}"#;
pub const BROKEN: &str = r#"{"items":[{"id":1},{"id":"x"}]}"#;
pub const PETS: &str = "{{base}}/pets";
/// The address `PETS` goes out to in these tests.
const SENT: &str = "http://127.0.0.1:1/pets";
/// The setting switched on, reading `openapi.json` in the collection.
pub const ON: &str =
    "extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: openapi.json\n";

/// A setting switched on with `source`.
pub fn on_with(source: &str) -> String {
    format!(
        "extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: \"{source}\"\n"
    )
}

/// A collection whose `base` is `uri`, with `extensions` in its root file, the description
/// file `openapi.json` as `spec`, and `a.yml` calling `url`.
pub fn tree(uri: &str, extensions: &str, spec: &str, url: &str) -> TempDir {
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{uri}\"\n{extensions}"
    );
    write_tree(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", spec),
        ("a.yml", request("a", url).as_str()),
    ])
}

/// A 200 JSON response holding `body`.
pub fn json_response(body: &str) -> Response {
    Response::new(200)
        .with_header("Content-Type", "application/json")
        .with_text_body(body)
}

/// The body check's verdict when `contract` checks `a.yml`'s answer `body`.
pub fn body_verdict(contract: &Contract, body: &str) -> ContractVerdict {
    let report = contract.check(
        &ip("a.yml"),
        PETS,
        SENT,
        WrittenPathFit::Exact,
        "GET",
        &json_response(body),
    );
    report
        .checks
        .iter()
        .find(|c| c.kind == ContractCheckKind::Body)
        .expect("a body check")
        .verdict
        .clone()
}

fn opened(dir: &TempDir) -> Collection {
    Collection::open(dir.path()).expect("opens")
}

/// The answer to a plan, or `None` while it waits behind a load.
fn ask(cache: &mut ContractCache, c: &Collection) -> Option<ContractPlan> {
    let (reply, answer) = async_channel::bounded(1);
    cache.plan(c, reply);
    answer.try_recv().ok()
}

fn load(plan: Option<ContractPlan>) -> ContractLoad {
    match plan {
        Some(ContractPlan::Load(load)) => load,
        other => panic!("{other:?}"),
    }
}

fn ready(plan: Option<ContractPlan>) -> Contract {
    match plan {
        Some(ContractPlan::Ready(contract)) => contract,
        other => panic!("{other:?}"),
    }
}

fn failed(plan: Option<ContractPlan>) -> String {
    match plan {
        Some(ContractPlan::Failed(text)) => text,
        other => panic!("{other:?}"),
    }
}

fn parsed(c: &Collection, spec: &str) -> Contract {
    Contract::parse(c, spec.as_bytes()).expect("parses")
}

#[test]
fn a_switch_that_is_off_plans_nothing() {
    let dir = tree("http://127.0.0.1:1", "", SPEC, PETS);
    let mut cache = ContractCache::default();
    assert!(matches!(
        ask(&mut cache, &opened(&dir)),
        Some(ContractPlan::Off)
    ));
}

#[test]
fn the_first_plan_gets_the_load_and_later_ones_wait_for_it() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let first = load(ask(&mut cache, &c));
    assert!(matches!(&first.location, SpecLocation::File(p) if p.ends_with("openapi.json")));
    assert!(!first.typed);
    let (reply, waiting) = async_channel::bounded(1);
    cache.plan(&c, reply);
    assert!(waiting.try_recv().is_err(), "the second send waits");
    cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
    let served = ready(waiting.try_recv().ok());
    assert_eq!(body_verdict(&served, BROKEN), ContractVerdict::Fail);
    ready(ask(&mut cache, &c));
}

#[test]
fn a_failure_is_kept_until_it_is_forgotten() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let first = load(ask(&mut cache, &c));
    cache.loaded(&c, first.ticket, Err("the fetch timed out".into()));
    assert_eq!(failed(ask(&mut cache, &c)), "the fetch timed out");
    assert_eq!(failed(ask(&mut cache, &c)), "the fetch timed out");
    cache.forget();
    let again = load(ask(&mut cache, &c));
    assert_ne!(again.ticket, first.ticket);
}

#[test]
fn a_changed_file_or_source_is_loaded_again() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let first = load(ask(&mut cache, &c));
    cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
    // A different length, so the change shows whatever the clock's resolution.
    std::fs::write(dir.path().join("openapi.json"), LOOSE).unwrap();
    let second = load(ask(&mut cache, &c));
    cache.loaded(&c, second.ticket, Ok(parsed(&c, LOOSE)));
    assert_eq!(
        body_verdict(&ready(ask(&mut cache, &c)), BROKEN),
        ContractVerdict::Pass
    );
    std::fs::write(dir.path().join("other.json"), SPEC).unwrap();
    let root = std::fs::read_to_string(dir.path().join("opencollection.yml")).unwrap();
    let moved = root.replace("source: openapi.json", "source: other.json");
    std::fs::write(dir.path().join("opencollection.yml"), moved).unwrap();
    let third = load(ask(&mut cache, &opened(&dir)));
    assert!(matches!(&third.location, SpecLocation::File(p) if p.ends_with("other.json")));
}

#[test]
fn a_result_made_stale_is_dropped_and_its_waiters_load_again() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let stale = load(ask(&mut cache, &c));
    // The file changes while the load runs: the next send waits, it does not start a second.
    std::fs::write(dir.path().join("openapi.json"), LOOSE).unwrap();
    let (reply, waiting) = async_channel::bounded(1);
    cache.plan(&c, reply);
    assert!(waiting.try_recv().is_err());
    cache.loaded(&c, stale.ticket, Ok(parsed(&c, SPEC)));
    let fresh = load(waiting.try_recv().ok());
    assert_ne!(fresh.ticket, stale.ticket);
    cache.loaded(&c, fresh.ticket, Ok(parsed(&c, LOOSE)));
    assert_eq!(
        body_verdict(&ready(ask(&mut cache, &c)), BROKEN),
        ContractVerdict::Pass
    );
}

#[test]
fn a_reload_or_retry_during_a_load_drops_its_result() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    for retry in [false, true] {
        let mut cache = ContractCache::default();
        let first = load(ask(&mut cache, &c));
        let (reply, waiting) = async_channel::bounded(1);
        cache.plan(&c, reply);
        match (&first.location, retry) {
            (_, true) => cache.forget(),
            (SpecLocation::File(path), false) => cache.touched(path),
            (other, false) => panic!("{other:?}"),
        }
        cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
        let again = load(waiting.try_recv().ok());
        assert_ne!(again.ticket, first.ticket, "retry {retry}");
        // With nobody waiting, a stale result leaves nothing kept and nothing loading.
        cache.forget();
        cache.loaded(&c, again.ticket, Ok(parsed(&c, SPEC)));
        load(ask(&mut cache, &c));
    }
}

#[test]
fn a_send_that_stopped_listening_does_not_hold_the_load() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let (reply, gone) = async_channel::bounded(1);
    drop(gone);
    cache.plan(&c, reply);
    // The load was offered to nobody, so the next send gets it instead of waiting for ever.
    let first = load(ask(&mut cache, &c));
    // A waiter that left is skipped when a stale result is planned again.
    let (reply, gone) = async_channel::bounded(1);
    cache.plan(&c, reply);
    drop(gone);
    let (reply, waiting) = async_channel::bounded(1);
    cache.plan(&c, reply);
    cache.forget();
    cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
    load(waiting.try_recv().ok());
}

#[test]
fn a_reload_of_the_source_file_forgets_and_another_path_does_not() {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let first = load(ask(&mut cache, &c));
    let source = match &first.location {
        SpecLocation::File(path) => path.clone(),
        other => panic!("{other:?}"),
    };
    cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
    cache.touched(&source.with_file_name("a.yml"));
    ready(ask(&mut cache, &c));
    cache.touched(&source);
    let second = load(ask(&mut cache, &c));
    cache.loaded(&c, second.ticket, Ok(parsed(&c, SPEC)));
    cache.touched(source.parent().expect("a folder"));
    load(ask(&mut cache, &c));
}

#[test]
fn a_link_is_a_load_marked_typed_only_when_the_person_typed_it() {
    let link = "https://specs.example.invalid/openapi.json";
    let other = "https://other.example.invalid/openapi.json";
    let dir = tree("http://127.0.0.1:1", &on_with(link), SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let from_file = load(ask(&mut cache, &c));
    assert_eq!(from_file.location, SpecLocation::Link(link.to_owned()));
    assert!(!from_file.typed);
    cache.loaded(&c, from_file.ticket, Err("refused".into()));
    // Ticking the switch re-sends the link that came with the file: that is not typing it.
    cache.edited(&c, &ContractSetting::new(true, Some(link.to_owned())));
    cache.forget();
    let toggled = load(ask(&mut cache, &c));
    assert!(!toggled.typed);
    cache.loaded(&c, toggled.ticket, Err("refused".into()));
    // A different link is typed; once the collection holds it, its load is marked.
    cache.edited(&c, &ContractSetting::new(true, Some(other.to_owned())));
    let root = std::fs::read_to_string(dir.path().join("opencollection.yml")).unwrap();
    std::fs::write(
        dir.path().join("opencollection.yml"),
        root.replace(link, other),
    )
    .unwrap();
    let typed = load(ask(&mut cache, &opened(&dir)));
    assert_eq!(typed.location, SpecLocation::Link(other.to_owned()));
    assert!(typed.typed);
}

#[test]
fn a_link_equal_to_an_arrived_one_but_for_outer_spaces_is_never_marked_typed() {
    let link = "https://specs.example.invalid/openapi.json";
    // The file's text and the edit that differs from it only by spaces no one typed.
    for (filed, sent) in [
        (format!("{link} "), link.to_owned()),
        (format!(" {link}"), link.to_owned()),
        (link.to_owned(), format!("{link} ")),
        // A line break inside the file's text, written as YAML's escape.
        (link.replace("openapi", "\\nopenapi"), link.to_owned()),
    ] {
        let dir = tree("http://127.0.0.1:1", &on_with(&filed), SPEC, PETS);
        let c = opened(&dir);
        let mut cache = ContractCache::default();
        cache.arrived(c.file().contract().source);
        cache.edited(&c, &ContractSetting::new(true, Some(sent.clone())));
        // The collection now holds the edit's text: its load is still not a typed one.
        let root = std::fs::read_to_string(dir.path().join("opencollection.yml")).unwrap();
        let edited = root.replace(&format!("\"{filed}\""), &format!("\"{sent}\""));
        std::fs::write(dir.path().join("opencollection.yml"), edited).unwrap();
        let after = opened(&dir);
        assert_eq!(after.file().contract().source, Some(sent.clone()));
        assert!(
            !load(ask(&mut cache, &after)).typed,
            "{filed:?} sent as {sent:?}"
        );
    }
}

#[test]
fn a_switch_on_with_no_source_fails_plainly() {
    let bare = "extensions:\n  apinata:\n    contract:\n      enabled: true\n";
    let dir = tree("http://127.0.0.1:1", bare, SPEC, PETS);
    let mut cache = ContractCache::default();
    assert_eq!(
        failed(ask(&mut cache, &opened(&dir))),
        "no OpenAPI description is recorded or set"
    );
}

#[gpui_kit::test]
fn the_actor_plans_keeps_and_forgets(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let c = opened(&dir);
    let model = open(cx, &dir);
    let plan = |cx: &mut TestAppContext| {
        let (reply, answer) = async_channel::bounded(1);
        send(cx, &model, Command::Contract { reply });
        cx.run_until_parked();
        answer.try_recv().ok()
    };
    let first = load(plan(cx));
    let outcome = Ok(parsed(&c, SPEC));
    send(
        cx,
        &model,
        Command::ContractLoaded {
            ticket: first.ticket,
            outcome,
        },
    );
    cx.run_until_parked();
    assert_eq!(body_verdict(&ready(plan(cx)), GOOD), ContractVerdict::Pass);
    send(cx, &model, Command::ContractRetry);
    cx.run_until_parked();
    let second = load(plan(cx));
    let outcome = Ok(parsed(&c, SPEC));
    send(
        cx,
        &model,
        Command::ContractLoaded {
            ticket: second.ticket,
            outcome,
        },
    );
    send(
        cx,
        &model,
        Command::Reload(vec![dir.path().join("openapi.json")]),
    );
    cx.run_until_parked();
    load(plan(cx));
}

const REMOTE: &str = "https://specs.example.invalid/openapi.json";

fn allowed(link: &str) -> ContractAnswer {
    ContractAnswer::Allowed(DescriptionOrigin::of(link).expect("an address"))
}

fn never(host: &str) -> ContractAnswer {
    ContractAnswer::Never(host.to_owned())
}

#[test]
fn a_removed_answer_drops_only_the_failure_of_a_link_it_covered() {
    let dir = tree("http://127.0.0.1:1", &on_with(REMOTE), SPEC, PETS);
    let c = opened(&dir);
    for (answer, drops) in [
        (never("specs.example.invalid"), true),
        (allowed(REMOTE), true),
        (never("other.example.invalid"), false),
        (allowed("https://specs.example.invalid:8443/a"), false),
    ] {
        let mut cache = ContractCache::default();
        let first = load(ask(&mut cache, &c));
        cache.loaded(&c, first.ticket, Err("refused".into()));
        cache.answer_removed(&answer);
        match ask(&mut cache, &c) {
            Some(ContractPlan::Load(_)) => assert!(drops, "{answer:?}"),
            Some(ContractPlan::Failed(_)) => assert!(!drops, "{answer:?}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_removed_answer_keeps_a_loaded_description_and_a_load_under_way() {
    let dir = tree("http://127.0.0.1:1", &on_with(REMOTE), SPEC, PETS);
    let c = opened(&dir);
    let mut cache = ContractCache::default();
    let first = load(ask(&mut cache, &c));
    cache.answer_removed(&allowed(REMOTE));
    cache.loaded(&c, first.ticket, Ok(parsed(&c, SPEC)));
    ready(ask(&mut cache, &c));
    cache.answer_removed(&allowed(REMOTE));
    ready(ask(&mut cache, &c));
    // The next load is a new one, for the gate to ask about.
    cache.forget();
    load(ask(&mut cache, &c));
}

#[gpui_kit::test]
fn the_actor_drops_a_refusal_when_its_answer_is_removed(cx: &mut TestAppContext) {
    let dir = tree("http://127.0.0.1:1", &on_with(REMOTE), SPEC, PETS);
    let model = open(cx, &dir);
    let plan = |cx: &mut TestAppContext| {
        let (reply, answer) = async_channel::bounded(1);
        send(cx, &model, Command::Contract { reply });
        cx.run_until_parked();
        answer.try_recv().ok()
    };
    let ticket = load(plan(cx)).ticket;
    let outcome = Err("refused".to_owned());
    send(cx, &model, Command::ContractLoaded { ticket, outcome });
    cx.run_until_parked();
    assert_eq!(failed(plan(cx)), "refused");
    let removed = Command::ContractAnswerRemoved(never("specs.example.invalid"));
    send(cx, &model, removed);
    cx.run_until_parked();
    load(plan(cx));
}
