//! Pure operations on an MCP item's saved calls; each returns the whole new list.

use apinata_app::mcp_calls as ops;
use apinata_core::{McpCall, RequestFile};

fn call(title: &str, selected: bool) -> McpCall {
    let mut c = McpCall::new(title, "add", "{}");
    c.selected = selected;
    c
}

fn titles(list: &[McpCall]) -> Vec<(String, bool)> {
    list.iter().map(|c| (c.title.clone(), c.selected)).collect()
}

fn pairs(items: &[(&str, bool)]) -> Vec<(String, bool)> {
    items.iter().map(|(t, s)| ((*t).to_owned(), *s)).collect()
}

#[test]
fn save_as_appends_a_selected_call_titled_after_its_tool() {
    let (list, index) = ops::save_as(&[], "add", "{\"a\": {{n}}}");
    assert_eq!(index, 0);
    assert_eq!(
        (list[0].tool.as_str(), list[0].arguments.as_str()),
        ("add", "{\"a\": {{n}}}")
    );
    assert_eq!(titles(&list), pairs(&[("add", true)]));
    let (list, index) = ops::save_as(&list, "add", "{}");
    assert_eq!(index, 1);
    assert_eq!(titles(&list), pairs(&[("add", false), ("add 2", true)]));
    let (list, _) = ops::save_as(&list, "add", "{}");
    assert_eq!(titles(&list)[2], ("add 3".to_owned(), true));
}

#[test]
fn select_leaves_exactly_one_call_selected() {
    let list = [call("a", true), call("b", false)];
    assert_eq!(
        titles(&ops::select(&list, 1)),
        pairs(&[("a", false), ("b", true)])
    );
    assert_eq!(ops::selected(&ops::select(&list, 1)), Some(1));
    assert_eq!(ops::selected(&[call("a", false)]), None);
}

#[test]
fn rename_trims_and_a_blank_title_falls_back_to_the_tool() {
    let list = [call("a", true)];
    assert_eq!(ops::rename(&list, 0, "  sum ")[0].title, "sum");
    assert_eq!(ops::rename(&list, 0, "   ")[0].title, "add");
}

#[test]
fn remove_drops_one_and_indexes_past_the_end_change_nothing() {
    let list = [call("a", false), call("b", true)];
    assert_eq!(titles(&ops::remove(&list, 0)), pairs(&[("b", true)]));
    assert_eq!(ops::remove(&list, 9), list.to_vec());
    assert_eq!(ops::rename(&list, 9, "x"), list.to_vec());
    assert_eq!(ops::select(&list, 9), list.to_vec());
}

#[test]
fn ops_carry_each_calls_origin_so_unknown_keys_survive() {
    let text = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n  calls:\n    - title: a\n      selected: false\n      tool: add\n      arguments: \"{}\"\n      note: x\n    - title: b\n      selected: false\n      tool: add\n      arguments: \"{}\"\n      note: y\n";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.yml");
    std::fs::write(&path, text).unwrap();
    let mut r = RequestFile::load(&path).unwrap();
    let next = ops::select(&r.mcp_calls(), 0);
    r.set_mcp_calls(&next).unwrap();
    r.save().unwrap();
    let want = text.replacen("selected: false", "selected: true", 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
}
