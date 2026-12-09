//! Pure operations on a Socket.IO request's saved events. Each returns the whole new list,
//! which the editor sends as one `Edit::SioMessages` so undo restores the list as a unit. An
//! index past the end returns the list unchanged.

use apinata_core::{SioMessage, script_code};

/// Append `message N` with no event name and args `[]`.
pub fn add(list: &[SioMessage]) -> Vec<SioMessage> {
    let mut next = list.to_vec();
    next.push(SioMessage::new(
        format!("message {}", list.len() + 1),
        "",
        "[]",
    ));
    next
}

/// Remove the event at `index`.
pub fn remove(list: &[SioMessage], index: usize) -> Vec<SioMessage> {
    changed(list, index, |next| {
        next.remove(index);
    })
}

/// Retitle the event at `index` as typed; a title blank after JavaScript trimming becomes
/// `message N`. Core writes titles untrimmed, so a trimmed copy would echo back changed.
pub fn rename(list: &[SioMessage], index: usize, title: &str) -> Vec<SioMessage> {
    let title = match script_code(title) {
        "" => format!("message {}", index + 1),
        _ => title.to_owned(),
    };
    changed(list, index, |next| next[index].title = title)
}

/// Set the event name of the event at `index`.
pub fn set_event(list: &[SioMessage], index: usize, event: &str) -> Vec<SioMessage> {
    changed(list, index, |next| next[index].event = event.to_owned())
}

/// Set the args text of the event at `index`.
pub fn set_args(list: &[SioMessage], index: usize, args: &str) -> Vec<SioMessage> {
    changed(list, index, |next| next[index].args = args.to_owned())
}

/// Set whether the event at `index` asks for an ack.
pub fn set_ack(list: &[SioMessage], index: usize, ack: bool) -> Vec<SioMessage> {
    changed(list, index, |next| next[index].ack = ack)
}

// A copy of `list` with `change` applied, or the list as is when `index` names no event.
fn changed(
    list: &[SioMessage],
    index: usize,
    change: impl FnOnce(&mut Vec<SioMessage>),
) -> Vec<SioMessage> {
    let mut next = list.to_vec();
    if index < next.len() {
        change(&mut next);
    }
    next
}
