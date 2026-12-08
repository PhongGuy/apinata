//! Pure operations on an MCP request's saved calls. Each returns the whole new list, which the
//! editor sends as one `Edit::McpCalls` so undo restores the list as a unit. Calls are cloned,
//! never rebuilt, so each keeps the YAML it was read from. An index past the end returns the
//! list unchanged.

use apinata_core::{McpCall, script_code};

/// Deselect every call and append a selected one for `tool` with `arguments` as typed; returns
/// the list with its index. The title is the tool name, then "{tool} 2", "{tool} 3".
pub fn save_as(list: &[McpCall], tool: &str, arguments: &str) -> (Vec<McpCall>, usize) {
    let mut next: Vec<McpCall> = list
        .iter()
        .cloned()
        .map(|mut c| {
            c.selected = false;
            c
        })
        .collect();
    let taken = |title: &str| list.iter().any(|c| c.title == title);
    let mut title = tool.to_owned();
    let mut n = 1;
    while taken(&title) {
        n += 1;
        title = format!("{tool} {n}");
    }
    let mut added = McpCall::new(title, tool, arguments);
    added.selected = true;
    let index = next.len();
    next.push(added);
    (next, index)
}

/// Make the call at `index` the only selected one.
pub fn select(list: &[McpCall], index: usize) -> Vec<McpCall> {
    changed(list, index, |next| {
        for (i, c) in next.iter_mut().enumerate() {
            c.selected = i == index;
        }
    })
}

/// Retitle the call at `index`, trimmed as JavaScript trims; blank falls back to its tool name.
pub fn rename(list: &[McpCall], index: usize, title: &str) -> Vec<McpCall> {
    changed(list, index, |next| {
        let call = &mut next[index];
        call.title = match script_code(title) {
            "" => call.tool.clone(),
            trimmed => trimmed.to_owned(),
        };
    })
}

/// Remove the call at `index`.
pub fn remove(list: &[McpCall], index: usize) -> Vec<McpCall> {
    changed(list, index, |next| {
        next.remove(index);
    })
}

/// The index of the first selected call.
pub fn selected(list: &[McpCall]) -> Option<usize> {
    list.iter().position(|c| c.selected)
}

// A copy of `list` with `change` applied, or the list as is when `index` names no call.
fn changed(list: &[McpCall], index: usize, change: impl FnOnce(&mut Vec<McpCall>)) -> Vec<McpCall> {
    let mut next = list.to_vec();
    if index < next.len() {
        change(&mut next);
    }
    next
}
