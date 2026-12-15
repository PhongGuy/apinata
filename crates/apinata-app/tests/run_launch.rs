//! The stdio launches a run would start: resolved per data row, deduped, stored ones apart.

use crate::support::*;

use apinata_app::mcp_launch::{CODE_WARNING, LaunchRow, remember, warned};
use apinata_app::run_launch::{Launches, MAX_LISTED, pending_launches};
use apinata_core::{
    Collection, ContextOptions, IterationData, McpPlan, PlanOptions, VarContext, prepare_mcp,
};
use tempfile::TempDir;

use crate::mcp_launch_connect::launch_summary;
use crate::runner_mcp::with_calls;
use apinata_app::mcp_launch_dialog::open_list;
use apinata_app::run_launch::*;
use apinata_core::LaunchConsent;
use gpui_kit::AppContext as _;

/// A stdio item `name` running `node <arg>` with `env` rows and one saved call.
fn item(name: &str, seq: u32, arg: &str, env: &[(&str, &str)]) -> String {
    let q = |t: &str| serde_json::to_string(t).unwrap();
    let mut text = format!(
        "info:\n  name: {name}\n  type: mcp\n  seq: {seq}\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - {}\n",
        q(arg)
    );
    if !env.is_empty() {
        text.push_str("  env:\n");
        for (k, v) in env {
            text.push_str(&format!("    - name: {k}\n      value: {}\n", q(v)));
        }
    }
    text.push_str("  calls:\n    - title: \"t\"\n      selected: false\n      tool: \"pid\"\n      arguments: \"{}\"\n");
    text
}

struct Setup {
    dir: TempDir,
    state: TempDir,
    c: Collection,
    options: ContextOptions,
}

fn setup(files: &[(&str, String)], options: ContextOptions) -> Setup {
    let mut all: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    all.extend(files.iter().map(|(f, y)| (*f, y.as_str())));
    let dir = write_tree(&all);
    let c = Collection::open(dir.path()).expect("opens");
    Setup {
        dir,
        state: tempfile::tempdir().unwrap(),
        c,
        options,
    }
}

impl Setup {
    fn trust(&self) -> std::path::PathBuf {
        self.state.path().join("script-trust.json")
    }
    fn ctx(&self) -> VarContext {
        VarContext::new(&self.c, self.options.clone()).expect("ctx")
    }
    fn launches(&self, data: Option<&IterationData>, count: Option<usize>) -> Launches {
        self.launches_with(data, count, true)
    }
    fn launches_with(
        &self,
        data: Option<&IterationData>,
        count: Option<usize>,
        scripts: bool,
    ) -> Launches {
        let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
        let plan = self.c.plan_with(self.dir.path(), &plan).expect("plan");
        pending_launches(
            &plan,
            &self.ctx(),
            data,
            count,
            self.dir.path(),
            Some(&self.trust()),
            scripts,
        )
    }
    /// Stores the line `name.yml` resolves to under iteration `i` of `total` as Always.
    fn store(&self, name: &str, i: usize, total: usize) {
        let file = (self.c.tree().requests().iter())
            .find(|r| r.path().ends_with(format!("{name}.yml")))
            .unwrap()
            .clone();
        let ctx = self.ctx().for_iteration(None, i, total);
        let target = prepare_mcp(&file, &ctx, self.dir.path()).expect("resolves");
        remember(&self.trust(), self.dir.path(), &target).expect("stored");
    }
}

fn paths(items: &[apinata_core::ItemPath]) -> Vec<&str> {
    items.iter().map(|p| p.as_str()).collect()
}

#[test]
fn one_line_shared_by_two_items_is_listed_once_with_secrets_masked() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-run");
    let env = [("TOKEN", "{{tok}}")];
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &env)),
            ("b.yml", item("b", 2, "x.js", &env)),
        ],
        options,
    );
    let l = s.launches(None, None);
    assert_eq!(l.ask.len(), 1);
    assert_eq!(paths(&l.ask[0].items), ["a.yml", "b.yml"]);
    let token = l.ask[0]
        .rows
        .iter()
        .find(|r| r.label == "Env TOKEN")
        .expect("row");
    assert_eq!(
        token,
        &LaunchRow::new("Env TOKEN", "****", Some("secret, from {{tok}}"))
    );
    assert!(!format!("{:?}", l.ask[0].rows).contains("s3cr3t-run"));
    assert!(!l.ask[0].secret_differs && !l.more && l.hidden.is_empty());
}

#[test]
fn a_stored_line_is_not_asked() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[])),
            ("b.yml", item("b", 2, "y.js", &[])),
        ],
        ContextOptions::new(),
    );
    s.store("a", 0, 1);
    let l = s.launches(None, None);
    assert_eq!(l.stored.len(), 1);
    assert_eq!(l.ask.len(), 1);
    assert_eq!(paths(&l.ask[0].items), ["b.yml"]);
}

#[test]
fn a_line_that_cannot_resolve_yet_is_unresolved_not_asked() {
    let s = setup(
        &[("a.yml", item("a", 1, "{{later}}", &[]))],
        ContextOptions::new(),
    );
    let l = s.launches(None, None);
    assert!(l.ask.is_empty());
    assert_eq!(paths(&l.unresolved), ["a.yml"]);
}

#[test]
fn an_item_resolving_on_some_rows_only_is_both_asked_and_unresolved() {
    let s = setup(
        &[("a.yml", item("a", 1, "{{port}}", &[]))],
        ContextOptions::new(),
    );
    let data = IterationData::from_json(r#"[{"port": "1"}, {"other": "x"}]"#).expect("json");
    let l = s.launches(Some(&data), None);
    assert_eq!(l.ask.len(), 1);
    assert_eq!(paths(&l.unresolved), ["a.yml"]);
}

#[test]
fn data_rows_with_distinct_lines_are_listed_apart() {
    let s = setup(
        &[("a.yml", item("a", 1, "{{port}}", &[]))],
        ContextOptions::new(),
    );
    let data = IterationData::from_csv("port\n1\n2\n1\n").expect("csv");
    let l = s.launches(Some(&data), None);
    assert_eq!(l.ask.len(), 2);
}

#[test]
fn past_the_cap_resolution_stops_and_every_unstored_item_is_hidden() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "{{iteration}}", &[])),
            ("b.yml", item("b", 2, "same.js", &[])),
        ],
        ContextOptions::new(),
    );
    let l = s.launches(None, Some(25));
    assert_eq!(l.ask.len(), MAX_LISTED);
    assert!(l.more);
    assert_eq!(paths(&l.hidden), ["a.yml", "b.yml"]);
}

#[test]
fn stored_lines_do_not_count_toward_the_cap() {
    let s = setup(
        &[("a.yml", item("a", 1, "{{iteration}}", &[]))],
        ContextOptions::new(),
    );
    s.store("a", 0, 21);
    let l = s.launches(None, Some(21));
    assert_eq!(
        (l.ask.len(), l.more, l.stored.len()),
        (MAX_LISTED, false, 1)
    );
}

#[test]
fn lines_that_differ_only_in_a_secret_are_listed_apart_and_marked() {
    let options = ContextOptions::new().sensitive_env_var("tok", "one");
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[("T", "{{tok}}")])),
            ("b.yml", item("b", 2, "x.js", &[("T", "{{tok}}2")])),
        ],
        options,
    );
    let l = s.launches(None, None);
    assert_eq!(l.ask.len(), 2);
    assert_eq!(l.ask[0].rows, l.ask[1].rows);
    assert!(l.ask[0].secret_differs && l.ask[1].secret_differs);
}

#[test]
fn a_thousand_data_rows_with_one_line_ask_once() {
    let s = setup(
        &[("a.yml", item("a", 1, "x.js", &[]))],
        ContextOptions::new(),
    );
    let csv = std::iter::once("n".to_owned())
        .chain((0..1000).map(|i| i.to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    let data = IterationData::from_csv(&csv).expect("csv");
    let l = s.launches(Some(&data), None);
    assert_eq!(l.ask.len(), 1);
    assert!(!l.more && l.hidden.is_empty() && l.unresolved.is_empty());
}

#[test]
fn thirty_distinct_data_rows_stop_at_the_twenty_first() {
    let s = setup(
        &[("a.yml", item("a", 1, "{{n}}", &[]))],
        ContextOptions::new(),
    );
    // Row 25 lacks `n`, so it could not resolve; it lies past the stop and is never looked at.
    let rows: Vec<String> = (0..30)
        .map(|i| {
            if i == 25 {
                r#"{"m": "x"}"#.to_owned()
            } else {
                format!(r#"{{"n": "{i}"}}"#)
            }
        })
        .collect();
    let data = IterationData::from_json(&format!("[{}]", rows.join(","))).expect("json");
    let l = s.launches(Some(&data), None);
    assert_eq!(l.ask.len(), MAX_LISTED);
    assert!(l.more);
    assert_eq!(paths(&l.hidden), ["a.yml"]);
    assert!(l.unresolved.is_empty(), "{:?}", l.unresolved);
}

#[test]
fn the_run_ask_offers_allow_only_when_every_line_is_shown() {
    let ids = |a: &apinata_app::confirm::Ask| a.choices.iter().map(|c| c.id).collect::<Vec<_>>();
    let full = run_ask(true, &listed(false));
    assert_eq!(ids(&full), [RUN_ALWAYS, RUN_ONCE, RUN_WITHOUT, RUN_CANCEL]);
    let labels: Vec<String> = full.choices.iter().map(|c| c.label.to_string()).collect();
    assert_eq!(
        labels,
        [
            "Always allow",
            "Allow for this run",
            "Run without them",
            "Cancel run"
        ]
    );
    assert_eq!((full.default, full.cancel), (3, 3));
    assert_eq!(full.title.to_string(), "Run local commands?");
    assert_eq!(
        ids(&run_ask(false, &listed(false))),
        [RUN_ONCE, RUN_WITHOUT, RUN_CANCEL]
    );
    let past = run_ask(true, &listed(true));
    assert_eq!(ids(&past), [RUN_WITHOUT, RUN_CANCEL]);
    assert_eq!((past.default, past.cancel), (1, 1));
    assert_eq!(run_answer_of(&full, 1), RunLaunchAnswer::ThisRun);
    assert_eq!(run_answer_of(&past, 0), RunLaunchAnswer::Without);
    assert_eq!(run_answer_of(&past, 9), RunLaunchAnswer::Cancel);
    assert_eq!(full.detail.unwrap().to_string(), RUN_DETAIL);
}

#[test]
fn notes_count_unresolved_requests_and_say_when_lines_are_not_shown() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "{{later}}", &[])),
            ("b.yml", item("b", 2, "{{iteration}}", &[])),
        ],
        ContextOptions::new(),
    );
    let l = s.launches(None, Some(25));
    assert_eq!(launch_notes(&l), [
        "1 request builds its command line during the run, so it is not listed. The run asks about it then.".to_owned(),
        "More command lines are not shown, so they cannot be allowed here. Run without them skips them.".to_owned(),
    ]);
    let groups = launch_groups(&l, |p| p.as_str().trim_end_matches(".yml").to_owned());
    assert_eq!(groups.len(), MAX_LISTED);
    assert_eq!(groups[0].heading, "b");
}

#[test]
fn the_unresolved_note_counts_several_requests_in_the_plural() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "{{later}}", &[])),
            ("b.yml", item("b", 2, "{{later}}", &[])),
        ],
        ContextOptions::new(),
    );
    assert_eq!(launch_notes(&s.launches(None, None)), [
        "2 requests build their command lines during the run, so they are not listed. The run asks about them then.".to_owned(),
    ]);
}

#[gpui_kit::test]
fn the_list_opens_with_each_group_and_note(cx: &mut gpui_kit::TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
    ]);
    let s = started(cx, &col);
    let group = apinata_app::mcp_launch_dialog::LaunchGroup {
        heading: "Local".into(),
        note: Some("differs in a secret value".into()),
        rows: vec![LaunchRow::new("Program", "node", None)],
    };
    let notes = vec![
        "More command lines are not shown, so they cannot be allowed here. Run without them skips them.".to_owned(),
    ];
    let (rx, _q) = cx
        .update_window(s.win, |_, w, cx| {
            open_list(run_ask(true, &listed(false)), vec![group], notes, w, cx)
        })
        .unwrap();
    frame(cx, s.win);
    assert!(present(cx, s.win, ("run-launch-group", 0usize)));
    assert!(present(cx, s.win, ("run-launch-note", 0usize)));
    assert!(present(cx, s.win, "mcp-launch-rows"));
    assert_eq!(launch_summary(cx, s.win), None);
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(3));
}

#[test]
fn without_skips_ask_and_hidden_once_and_approves_stored_only() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[])),
            ("b.yml", item("b", 2, "y.js", &[])),
        ],
        ContextOptions::new(),
    );
    s.store("b", 0, 1);
    let mut l = s.launches(None, None);
    l.hidden = vec![
        apinata_core::ItemPath::new("c.yml").unwrap(),
        apinata_core::ItemPath::new("a.yml").unwrap(),
    ];
    assert_eq!(paths(&declined_items(&l)), ["a.yml", "c.yml"]);
    assert_eq!(approved_for(RunLaunchAnswer::Without, &l), l.stored);
    assert_eq!(approved_for(RunLaunchAnswer::ThisRun, &l).len(), 2);
    assert_eq!(approved_for(RunLaunchAnswer::Always, &l).len(), 2);
    assert!(approved_for(RunLaunchAnswer::Cancel, &l).is_empty());
}

/// The item at `dir/local.yml`, resolved.
fn target(dir: &std::path::Path) -> apinata_core::McpTarget {
    let c = Collection::open(dir).expect("opens");
    let file = c
        .tree()
        .requests()
        .iter()
        .find(|r| r.path().ends_with("local.yml"))
        .unwrap()
        .clone();
    prepare_mcp(
        &file,
        &VarContext::new(&c, ContextOptions::new()).unwrap(),
        dir,
    )
    .expect("resolves")
}

#[test]
fn the_callback_answers_approved_then_stored_lines_and_fails_closed_otherwise() {
    let spot = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let trust = state.path().join("script-trust.json");
    let col = stdio_collection(&spot.path().join("pid"), &[("A", "1")]);
    let first = target(col.path());
    let approved = LaunchConsent::for_collection(col.path(), &first).unwrap();
    let ask = run_consent(
        std::sync::Arc::new(std::sync::Mutex::new(vec![approved])),
        col.path().to_path_buf(),
        Some(trust.clone()),
    );
    assert!(ask(&first).is_some());
    let edited = with_calls(
        &stdio_item(&spot.path().join("pid"), &[("A", "2")]),
        &[("pid", "pid", "{}")],
    );
    std::fs::write(col.path().join("local.yml"), edited).unwrap();
    let changed = target(col.path());
    assert!(ask(&changed).is_none(), "a line nobody approved is refused");
    remember(&trust, col.path(), &changed).expect("stored");
    assert!(ask(&changed).is_some(), "a line stored as Always runs");
}

/// `item` with `code` as its before-connect script.
fn scripted_item(name: &str, seq: u32, arg: &str, env: &[(&str, &str)], code: &str) -> String {
    let q = serde_json::to_string(code).unwrap();
    format!(
        "{}runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: {q}\n",
        item(name, seq, arg, env)
    )
}

const SCRIPTED: &str = "a before-connect script runs first and may change this line";

#[test]
fn only_a_line_with_a_before_connect_script_is_scripted_and_only_with_scripts_on() {
    let s = setup(
        &[
            (
                "a.yml",
                scripted_item("a", 1, "x.js", &[], "bru.setVar('v', 1)"),
            ),
            ("b.yml", item("b", 2, "y.js", &[])),
        ],
        ContextOptions::new(),
    );
    let on: Vec<bool> = s
        .launches(None, None)
        .ask
        .iter()
        .map(|l| l.scripted)
        .collect();
    assert_eq!(on, [true, false]);
    let off = s.launches_with(None, None, false);
    assert!(off.ask.iter().all(|l| !l.scripted));
}

#[test]
fn a_shared_line_is_scripted_when_any_of_its_items_is() {
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[])),
            (
                "b.yml",
                scripted_item("b", 2, "x.js", &[], "bru.setVar('v', 1)"),
            ),
        ],
        ContextOptions::new(),
    );
    let l = s.launches(None, None);
    assert_eq!(l.ask.len(), 1);
    assert!(l.ask[0].scripted);
}

#[test]
fn each_group_notes_a_secret_difference_and_a_scripted_line() {
    let options = ContextOptions::new().sensitive_env_var("tok", "one");
    let code = "bru.setVar('v', 1)";
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[("T", "{{tok}}")])),
            (
                "b.yml",
                scripted_item("b", 2, "x.js", &[("T", "{{tok}}2")], code),
            ),
            ("c.yml", scripted_item("c", 3, "z.js", &[], code)),
            ("d.yml", item("d", 4, "w.js", &[])),
        ],
        options,
    );
    let l = s.launches(None, None);
    let notes: Vec<Option<String>> = launch_groups(&l, |p| p.as_str().to_owned())
        .into_iter()
        .map(|g| g.note)
        .collect();
    assert_eq!(
        notes,
        [
            Some("differs in a secret value".to_owned()),
            Some(format!("differs in a secret value, {SCRIPTED}")),
            Some(SCRIPTED.to_owned()),
            None,
        ]
    );
}

#[test]
fn a_listed_line_with_a_hidden_preload_warns_only_its_rows() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-run-1475");
    let s = setup(
        &[
            ("a.yml", item("a", 1, "x.js", &[("LD_PRELOAD", "{{tok}}")])),
            ("b.yml", item("b", 2, "y.js", &[("HOME_DIR", "/tmp")])),
        ],
        options,
    );
    let l = s.launches(None, None);
    assert_eq!(l.ask.len(), 2);
    let groups = launch_groups(&l, |p| p.as_str().to_owned());
    assert!(warned(&groups[0].rows));
    assert!(!warned(&groups[1].rows));
    assert!(!format!("{groups:?}").contains("s3cr3t-run-1475"));
}

#[gpui_kit::test]
fn a_warned_row_shows_its_warning_under_it(cx: &mut gpui_kit::TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
    ]);
    let s = started(cx, &col);
    let mut preload = LaunchRow::new("Env LD_PRELOAD", "****", Some("secret, from {{tok}}"));
    preload.warning = Some(CODE_WARNING.to_owned());
    let group = apinata_app::mcp_launch_dialog::LaunchGroup {
        heading: "Local".into(),
        note: None,
        rows: vec![LaunchRow::new("Program", "node", None), preload],
    };
    let (rx, _q) = cx
        .update_window(s.win, |_, w, cx| {
            open_list(
                run_ask(true, &listed(false)),
                vec![group],
                Vec::new(),
                w,
                cx,
            )
        })
        .unwrap();
    frame(cx, s.win);
    assert!(present(cx, s.win, ("mcp-launch-warning", 1usize)));
    assert!(!present(cx, s.win, ("mcp-launch-warning", 0usize)));
    assert_eq!(
        launch_summary(cx, s.win).as_deref(),
        Some("A hidden value makes the program load or run code: LD_PRELOAD")
    );
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(3), "Enter answers Cancel run");
}

/// A run's launches with only the past-cap flag set.
fn listed(more: bool) -> Launches {
    Launches {
        more,
        ..Launches::default()
    }
}

#[test]
fn a_warned_run_ask_styles_only_its_allows_as_danger() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-run-1475");
    let s = setup(
        &[("a.yml", item("a", 1, "x.js", &[("LD_PRELOAD", "{{tok}}")]))],
        options,
    );
    let ask = run_ask(true, &s.launches(None, None));
    let danger: Vec<(&str, bool)> = ask.choices.iter().map(|c| (c.id, c.danger)).collect();
    assert_eq!(
        danger,
        [
            (RUN_ALWAYS, true),
            (RUN_ONCE, true),
            (RUN_WITHOUT, false),
            (RUN_CANCEL, false)
        ]
    );
    assert_eq!((ask.default, ask.cancel), (3, 3));
    assert!(
        run_ask(true, &listed(false))
            .choices
            .iter()
            .all(|c| !c.danger)
    );
    assert!(
        run_ask(true, &listed(true))
            .choices
            .iter()
            .all(|c| !c.danger)
    );
}

/// Opens one group of `rows`, returns the footer's bottom, then cancels with Escape.
fn footer_bottom(
    cx: &mut gpui_kit::TestAppContext,
    s: &Started,
    rows: Vec<LaunchRow>,
) -> gpui_kit::Pixels {
    use gpui_kit::test::TestWindowExt as _;
    let group = apinata_app::mcp_launch_dialog::LaunchGroup {
        heading: "Local".into(),
        note: None,
        rows,
    };
    let (rx, _q) = cx
        .update_window(s.win, |_, w, cx| {
            open_list(
                run_ask(true, &listed(false)),
                vec![group],
                Vec::new(),
                w,
                cx,
            )
        })
        .unwrap();
    frame(cx, s.win);
    let bottom = cx
        .update_window(s.win, |_, w, _| {
            w.within("mcp-launch-dialog")
                .find("dialog-footer")
                .bounds()
                .bottom()
        })
        .unwrap();
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    assert_eq!(rx.try_recv().ok(), Some(3));
    bottom
}

#[gpui_kit::test]
fn a_summary_keeps_the_footer_where_it_was(cx: &mut gpui_kit::TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
    ]);
    let s = started(cx, &col);
    let plain = |n: usize| LaunchRow::new(&format!("Argument {n}"), "--flag", None);
    let many: Vec<LaunchRow> = (1..=40).map(plain).collect();
    let before = footer_bottom(cx, &s, many.clone());
    let mut warned_rows = many;
    let mut preload = LaunchRow::new("Env LD_PRELOAD", "****", Some("secret"));
    preload.warning = Some(CODE_WARNING.to_owned());
    warned_rows.push(preload);
    let after = footer_bottom(cx, &s, warned_rows);
    assert!(
        (after - before).abs() <= gpui_kit::px(1.),
        "footer moved from {before:?} to {after:?}"
    );
}
