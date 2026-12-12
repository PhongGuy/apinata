//! The stdio launches a run would start: resolved per data row, deduped, stored ones apart.

use crate::support::*;

use apinata_app::mcp_launch::{LaunchRow, remember};
use apinata_app::run_launch::{Launches, MAX_LISTED, pending_launches};
use apinata_core::{
    Collection, ContextOptions, IterationData, McpPlan, PlanOptions, VarContext, prepare_mcp,
};
use tempfile::TempDir;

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
        let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
        let plan = self.c.plan_with(self.dir.path(), &plan).expect("plan");
        pending_launches(
            &plan,
            &self.ctx(),
            data,
            count,
            self.dir.path(),
            Some(&self.trust()),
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
