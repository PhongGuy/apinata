//! Pure operations on a WebSocket request's message list. Each mirrors core's per-message
//! setter and returns the whole new list, which the editor sends as one `Edit::WsMessages`
//! so undo restores the list as a unit. An index past the end returns the list unchanged.

use apinata_core::{WsMessage, script_code};

/// The message types the type picker always offers.
pub const TYPES: [&str; 3] = ["text", "json", "xml"];

/// The picker's items: [`TYPES`], plus `current` last when it is another type, so an unknown
/// type is shown and kept.
pub fn type_items(current: &str) -> Vec<String> {
    let mut items: Vec<String> = TYPES.iter().map(|t| (*t).to_owned()).collect();
    if !TYPES.contains(&current) {
        items.push(current.to_owned());
    }
    items
}

/// Deselect every message and append a selected empty `json` one; returns it with its index.
pub fn add(list: &[WsMessage]) -> (Vec<WsMessage>, usize) {
    let mut next: Vec<WsMessage> = list
        .iter()
        .cloned()
        .map(|mut m| {
            m.selected = false;
            m
        })
        .collect();
    let index = next.len();
    let mut added = WsMessage::new(format!("message {}", index + 1), "json", "");
    added.selected = true;
    next.push(added);
    (next, index)
}

/// Remove the message at `index`.
pub fn remove(list: &[WsMessage], index: usize) -> Vec<WsMessage> {
    changed(list, index, |next| {
        next.remove(index);
    })
}

/// Retitle the message at `index`, trimmed as JavaScript trims; blank falls back to `message N`.
pub fn rename(list: &[WsMessage], index: usize, title: &str) -> Vec<WsMessage> {
    let title = match script_code(title) {
        "" => format!("message {}", index + 1),
        trimmed => trimmed.to_owned(),
    };
    changed(list, index, |next| next[index].title = title)
}

/// Move the message at `from` so it sits at `to`; both must name a message.
pub fn move_to(list: &[WsMessage], from: usize, to: usize) -> Vec<WsMessage> {
    if to >= list.len() {
        return list.to_vec();
    }
    changed(list, from, |next| {
        let moved = next.remove(from);
        next.insert(to, moved);
    })
}

/// Make the message at `index` the only selected one.
pub fn select(list: &[WsMessage], index: usize) -> Vec<WsMessage> {
    changed(list, index, |next| {
        for (i, m) in next.iter_mut().enumerate() {
            m.selected = i == index;
        }
    })
}

/// Set the type of the message at `index`.
pub fn set_type(list: &[WsMessage], index: usize, message_type: &str) -> Vec<WsMessage> {
    changed(list, index, |next| {
        next[index].message_type = message_type.to_owned();
    })
}

/// Set the data of the message at `index`.
pub fn set_data(list: &[WsMessage], index: usize, data: &str) -> Vec<WsMessage> {
    changed(list, index, |next| next[index].data = data.to_owned())
}

/// The index of the first selected message.
pub fn selected(list: &[WsMessage]) -> Option<usize> {
    list.iter().position(|m| m.selected)
}

// A copy of `list` with `change` applied, or the list as is when `index` names no message.
fn changed(
    list: &[WsMessage],
    index: usize,
    change: impl FnOnce(&mut Vec<WsMessage>),
) -> Vec<WsMessage> {
    let mut next = list.to_vec();
    if index < next.len() {
        change(&mut next);
    }
    next
}
