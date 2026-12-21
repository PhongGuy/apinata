//! The History command: a palette of recent sends across the open collections, newest
//! first. Choosing a send opens its request's tab showing that send.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use apinata_core::ItemPath;

use gpui_kit::assets::IconName;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, App, AppContext as _, FocusHandle, Focusable as _, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, StyledText, TestSupportExt as _, Window, actions,
    div, relative, rems,
};

use crate::dialog_focus::ReturnTo;
use crate::last_response::{KeptSend, RecentFailure, RecentSend, age_of};
use crate::palette::{RowsKey, request_entries};
use crate::response_pane::UNVERIFIED_LINE;
use crate::style;
use crate::workspace::Workspace;

actions!(
    apinata,
    [
        /// Lists recent sends across the open collections.
        OpenHistory
    ]
);

/// Opens a request's tab showing one of its kept sends; the Shell handles it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = apinata, no_json)]
pub struct OpenHistoryEntry {
    /// The root of the request's collection.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
    /// The send to show.
    pub seq: u64,
}

/// Opens the request of a failed send listed in History; the Shell handles it.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = apinata, no_json)]
pub struct OpenHistoryFailure {
    /// The root of the request's collection.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
}

/// One row of the History palette.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// The root of the request's collection.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
    /// The send's number within its request.
    pub seq: u64,
    /// The request's name; the search matches inside it.
    pub label: String,
    /// The send's status and age.
    pub detail: String,
    /// `KeptSend::target` of the send.
    pub target: String,
    /// A muted mark after the target: [`UNSAVED_TAG`] or [`RUN_TAG`].
    pub tag: Option<&'static str>,
    /// The method sent, "" when unknown.
    pub method: String,
    /// The URL sent to as stored, secrets already scrubbed.
    pub url: String,
    /// The response status; 0 for a failure.
    pub status: u16,
    /// Why the send failed, for a send that got no response.
    pub reason: Option<String>,
    /// Whether a hop of the send skipped the certificate check; marked apart from `tag`, since
    /// a runner send can be both.
    pub unverified: bool,
}

/// A row the History search keeps, with the byte ranges of its label, target and detail
/// to highlight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMatch {
    /// The row's place in the searched entries.
    pub index: usize,
    /// Ranges in [`HistoryEntry::label`].
    pub name: Vec<Range<usize>>,
    /// Ranges in [`HistoryEntry::target`].
    pub target: Vec<Range<usize>>,
    /// Ranges in [`HistoryEntry::detail`].
    pub detail: Vec<Range<usize>>,
}

// The method words a search term names; such a term never matches inside a URL.
const METHODS: [&str; 9] = [
    "get", "post", "put", "patch", "delete", "head", "options", "trace", "connect",
];

// One whitespace-separated search term, lowercased.
enum Term {
    // `4xx`: a status class, by its first digit.
    Class(u16),
    // A method word: the method exactly, or inside the name.
    Method(String),
    // Anything else: inside the name, the URL, the method or the status digits.
    Text(String),
}

impl Term {
    fn parse(raw: &str) -> Term {
        // Folded as the searched text is, so both sides agree char for char.
        let lower = Folded::new(raw).lower;
        if let [d @ b'1'..=b'5', b'x', b'x'] = lower.as_bytes() {
            return Term::Class(u16::from(d - b'0'));
        }
        if METHODS.contains(&lower.as_str()) {
            Term::Method(lower)
        } else {
            Term::Text(lower)
        }
    }
}

/// The entries matching every whitespace-separated term of `query`, case-insensitively, in
/// order and at most [`HISTORY_MAX`], with what to highlight. Only the name, method, stored
/// URL and status (a failure's reason) are searched; an empty query keeps the first rows, unhighlighted.
pub fn filter_history(entries: &[HistoryEntry], query: &str) -> Vec<HistoryMatch> {
    let terms: Vec<Term> = query.split_whitespace().map(Term::parse).collect();
    entries
        .iter()
        .enumerate()
        .filter_map(|(index, e)| match_entry(index, e, &terms))
        .take(HISTORY_MAX)
        .collect()
}

/// The History palette's search over its entries, remembering the last query it answered
/// so a redraw or a confirm with the same query does not search again.
pub struct HistorySearch {
    entries: Rc<[HistoryEntry]>,
    last: RefCell<(String, Rc<[HistoryMatch]>)>,
}

impl HistorySearch {
    /// A search over `entries`, primed for the empty query.
    pub fn new(entries: Vec<HistoryEntry>) -> HistorySearch {
        let entries: Rc<[HistoryEntry]> = entries.into();
        let all = filter_history(&entries, "").into();
        HistorySearch {
            entries,
            last: RefCell::new((String::new(), all)),
        }
    }

    /// The searched entries, which [`HistoryMatch::index`] points into.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// The matches for `query`, from the cache when it last answered `query`.
    pub fn matches(&self, query: &str) -> Rc<[HistoryMatch]> {
        let mut last = self.last.borrow_mut();
        if last.0 != query {
            *last = (
                query.to_owned(),
                filter_history(&self.entries, query).into(),
            );
        }
        Rc::clone(&last.1)
    }
}

// A field lowercased for search, with the byte range in the original that each lowercased
// byte came from; `None` for ASCII, where the offsets are the same.
struct Folded {
    lower: String,
    from: Option<Vec<(usize, usize)>>,
}

impl Folded {
    fn new(text: &str) -> Folded {
        if text.is_ascii() {
            return Folded {
                lower: text.to_ascii_lowercase(),
                from: None,
            };
        }
        let mut lower = String::with_capacity(text.len());
        let mut from = Vec::with_capacity(text.len());
        for (at, c) in text.char_indices() {
            // A final sigma folds to the plain one, as Unicode case folding does.
            lower.extend(c.to_lowercase().map(|l| if l == 'ς' { 'σ' } else { l }));
            from.resize(lower.len(), (at, at + c.len_utf8()));
        }
        Folded {
            lower,
            from: Some(from),
        }
    }

    // Where `needle`, already lowercase, first occurs, as a range of the original text.
    fn find(&self, needle: &str) -> Option<Range<usize>> {
        let at = self.lower.find(needle)?;
        let end = at + needle.len();
        Some(match &self.from {
            None => at..end,
            Some(from) => from[at].0..from[end - 1].1,
        })
    }
}

fn match_entry(index: usize, e: &HistoryEntry, terms: &[Term]) -> Option<HistoryMatch> {
    let mut m = HistoryMatch {
        index,
        name: Vec::new(),
        target: Vec::new(),
        detail: Vec::new(),
    };
    if terms.is_empty() {
        return Some(m);
    }
    // A draft's name is its target, so its name is searched as method and URL only, and
    // their highlights land in the name.
    let name_is_target = e.target.is_empty() && !e.url.is_empty();
    let name = (!name_is_target).then(|| Folded::new(&e.label));
    let (url, method) = (Folded::new(&e.url), Folded::new(&e.method));
    // A failure shows its reason where a send shows its status, and is searched there.
    let status_text = match &e.reason {
        Some(reason) => reason.clone(),
        None => e.status.to_string(),
    };
    let status = Folded::new(&status_text);
    let url_at = if e.method.is_empty() {
        0
    } else {
        e.method.len() + 1
    };
    let shown_status = e.detail.starts_with(&status_text);
    let status_class = e.reason.is_none().then_some(e.status / 100);
    for term in terms {
        let (method_hit, url_hit, status_hit, name_hit) = match term {
            Term::Class(class) => (
                None,
                None,
                (status_class == Some(*class)).then_some(0..status_text.len()),
                None,
            ),
            Term::Method(word) => (
                (method.lower == *word).then_some(0..e.method.len()),
                None,
                None,
                name.as_ref().and_then(|n| n.find(word)),
            ),
            Term::Text(text) => (
                method.find(text),
                url.find(text),
                status.find(text),
                name.as_ref().and_then(|n| n.find(text)),
            ),
        };
        if method_hit.is_none() && url_hit.is_none() && status_hit.is_none() && name_hit.is_none() {
            return None;
        }
        let shown = if name_is_target {
            &mut m.name
        } else {
            &mut m.target
        };
        // The target shows only with a URL, so the method highlights only then.
        shown.extend(method_hit.filter(|_| !e.url.is_empty()));
        shown.extend(url_hit.map(|r| r.start + url_at..r.end + url_at));
        m.detail.extend(status_hit.filter(|_| shown_status));
        m.name.extend(name_hit);
    }
    for ranges in [&mut m.name, &mut m.target, &mut m.detail] {
        merge(ranges);
    }
    Some(m)
}

// Sorts `ranges` and joins the ones that overlap or touch, as highlights must not overlap.
fn merge(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges.drain(..) {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    *ranges = merged;
}

/// The colour class of a row's status: the error colour for a failure, otherwise the class
/// the response status line gives its code.
pub fn status_class(e: &HistoryEntry) -> crate::ui::StatusClass {
    match e.reason {
        Some(_) => crate::ui::StatusClass::Danger,
        None => crate::ui::status_class(e.status),
    }
}

// Where a row's detail splits into its status (a failure's reason) and the " · age" after
// it; a detail that does not start with the status is all status.
fn status_end(e: &HistoryEntry) -> usize {
    let status = match &e.reason {
        Some(reason) => reason.clone(),
        None => e.status.to_string(),
    };
    if e.detail.starts_with(&status) {
        status.len()
    } else {
        e.detail.len()
    }
}

/// The tag of a send from an unsaved draft.
pub const UNSAVED_TAG: &str = "Unsaved";

/// The tag of a send made by the collection runner.
pub const RUN_TAG: &str = "Runner";

/// What the Run tag means, shown on hover.
pub const RUN_TIP: &str = "Sent by the collection runner";

/// What the Unsaved tag means, shown on hover.
pub const UNSAVED_TIP: &str = "Sent from a request that was never saved";

// The hover text of a row's tag.
fn tag_tip(tag: &str) -> &'static str {
    if tag == RUN_TAG { RUN_TIP } else { UNSAVED_TIP }
}

// `text` without its leading "{method} ", with `ranges` moved to match; a range inside the
// cut part is dropped. Text that does not start with the method is kept whole.
fn after_method(text: &str, method: &str, ranges: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
    let cut = method.len() + 1;
    let starts = !method.is_empty()
        && text.starts_with(method)
        && text.as_bytes().get(method.len()) == Some(&b' ');
    if !starts {
        return (text.to_owned(), ranges.to_vec());
    }
    let moved = ranges
        .iter()
        .filter(|r| r.end > cut)
        .map(|r| r.start.max(cut) - cut..r.end - cut)
        .collect();
    (text[cut..].to_owned(), moved)
}

// The label of a draft send that kept no target.
const UNTITLED: &str = "Untitled request";

/// The most sends the History palette lists.
pub const HISTORY_MAX: usize = 100;

/// Shown when an unsaved draft's send has no request snapshot left to reopen.
pub const DRAFT_GONE: &str = "This request can no longer be opened.";

/// Shown when a reopened draft's kept copy had credentials hidden, so they are not sent as is.
pub const DRAFT_MASKED: &str = "Credentials were hidden in this saved copy and show as [redacted]. Enter them again before sending.";

/// The palette rows for `recent`, in order, without sends of requests no open collection has,
/// at most [`HISTORY_MAX`] of them.
pub fn history_entries(recent: &[RecentSend], ws: &Workspace, cx: &App) -> Vec<HistoryEntry> {
    let mut entries = all_history_entries(recent, ws, cx);
    entries.truncate(HISTORY_MAX);
    entries
}

/// As [`history_entries`], uncapped: the History palette searches every listable send.
pub fn all_history_entries(recent: &[RecentSend], ws: &Workspace, cx: &App) -> Vec<HistoryEntry> {
    history_rows(recent, &[], ws, cx)
}

/// The rows for `recent` and `failures`, both newest first, merged newest first (a send before
/// a failure saved in the same instant), without requests no open collection has; uncapped.
pub fn history_rows(
    recent: &[RecentSend],
    failures: &[RecentFailure],
    ws: &Workspace,
    cx: &App,
) -> Vec<HistoryEntry> {
    let names: HashMap<(PathBuf, ItemPath), String> = request_entries(ws, cx)
        .into_iter()
        .map(|r| ((r.root, r.path), r.label))
        .collect();
    let now = SystemTime::now();
    let open = |root: &PathBuf| ws.collections().iter().any(|c| c.root() == root);
    // A draft's send names its request by method and URL alone, since the draft itself may be
    // long gone; a saved request's send needs the request still listed.
    let naming = |root: &PathBuf, item: &ItemPath, target: String, origin: Option<&str>| {
        if item.is_draft() {
            if !open(root) {
                return None;
            }
            let label = if target.is_empty() {
                UNTITLED.to_owned()
            } else {
                target
            };
            Some((label, String::new(), Some(UNSAVED_TAG)))
        } else {
            let label = names.get(&(root.clone(), item.clone()))?.clone();
            let run = origin == Some(crate::last_response::RUN_ORIGIN);
            Some((label, target, run.then_some(RUN_TAG)))
        }
    };
    let sends = recent.iter().filter_map(|r| {
        let (label, target, tag) = naming(&r.root, &r.item, r.send.target(), r.origin.as_deref())?;
        let entry = HistoryEntry {
            root: r.root.clone(),
            path: r.item.clone(),
            seq: r.send.seq,
            label,
            detail: format!("{} · {}", r.send.status, age_of(r.send.saved_at, now)),
            target,
            tag,
            method: r.send.method.clone(),
            url: r.send.url.clone(),
            status: r.send.status,
            reason: None,
            unverified: r.send.tls_unverified,
        };
        Some((r.send.saved_at, entry))
    });
    let failed = failures.iter().filter_map(|f| {
        let target = KeptSend::target_of(&f.method, &f.url);
        let (label, target, tag) = naming(&f.root, &f.item, target, f.origin.as_deref())?;
        let entry = HistoryEntry {
            root: f.root.clone(),
            path: f.item.clone(),
            seq: 0,
            label,
            detail: format!("{} · {}", f.reason, age_of(f.at, now)),
            target,
            tag,
            method: f.method.clone(),
            url: f.url.clone(),
            status: 0,
            reason: Some(f.reason.clone()),
            unverified: false,
        };
        Some((f.at, entry))
    });
    let (mut sends, mut failed) = (sends.peekable(), failed.peekable());
    std::iter::from_fn(|| match (sends.peek(), failed.peek()) {
        (Some((s, _)), Some((f, _))) if f > s => failed.next(),
        (Some(_), _) => sends.next(),
        _ => failed.next(),
    })
    .map(|(_, entry)| entry)
    .collect()
}

/// Opens the History dialog (`#history-palette`) over `window`; confirming dispatches
/// `OpenHistoryEntry`.
pub fn open_history(
    fallback: FocusHandle,
    entries: Vec<HistoryEntry>,
    window: &mut Window,
    cx: &mut App,
) {
    let target = ReturnTo::now(fallback, window, cx);
    // The dialog builder runs every frame, so the rows are shared, and the state outlives it
    // so the query and highlight persist. The search runs once per query change, with the
    // kit's own filter off; Enter asks it for the current query too, since a key can land
    // before the frame that draws the new rows.
    let columns = Columns::of(&entries, window, cx);
    let search = Rc::new(HistorySearch::new(entries));
    let state = cx.new(|cx| CommandState::new(window, cx));
    let dialog_state = state.clone();
    let rows_key = Rc::new(RowsKey::new());
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        // The entries are fixed while the dialog is open, so the query and height decide
        // whether the rows need building again.
        let query = dialog_state.read(cx).query(cx);
        let max_h = crate::palette::list_max_height(window);
        let command = rows_key.render(&dialog_state, (query.clone(), max_h), || {
            let found = search.matches(&query);
            let rows = found
                .iter()
                .enumerate()
                .map(|(r, m)| history_row(r, &search.entries()[m.index], m, columns));
            let none = search.entries().is_empty();
            Command::new(&dialog_state)
                .bordered(false)
                .filterable(false)
                .max_h(max_h)
                .placeholder("Search by name, URL, method or status")
                .group(CommandGroup::new().label("History").items(rows))
                .on_confirm({
                    let (target, search, state) =
                        (target.clone(), Rc::clone(&search), dialog_state.clone());
                    move |path, window, cx| {
                        let query = state.read(cx).query(cx);
                        let found = search.matches(&query);
                        let Some(m) = found.get(path.row) else {
                            return;
                        };
                        confirm(&search.entries()[m.index], &target, window, cx);
                    }
                })
                .empty(move |_, _, cx| {
                    if none {
                        empty_message("history-empty", NO_HISTORY, cx)
                    } else {
                        empty_message("history-no-match", NO_MATCH, cx)
                    }
                })
        });
        crate::dialog_frame::place(dialog, window)
            .w(style::resolve(style::PALETTE_WIDTH, window))
            .close_button(false)
            .child(
                div()
                    .id("history-palette")
                    .test_support()
                    .capture_action(crate::palette::escape_closes(&dialog_state))
                    .child(command),
            )
    });
    // The dialog took focus for itself; the query input takes it over so typing filters.
    state.read(cx).focus_handle(cx).focus(window, cx);
}

// The fixed columns, sized once per opening over every listed send so they line up and
// stay put while a search narrows the list: the detail as wide as the widest detail (at
// most its cap) and the tag slot only while a send is tagged. The target takes the rest.
#[derive(Clone, Copy)]
struct Columns {
    detail: Pixels,
    tagged: bool,
}

impl Columns {
    fn of(entries: &[HistoryEntry], window: &Window, cx: &App) -> Columns {
        // The rows draw in the theme's font at the kit's small size.
        let mut text = window.text_style();
        text.font_family = cx.theme().font_family.clone();
        let size = rems(0.875).to_pixels(window.rem_size());
        let widest = entries
            .iter()
            .map(|e| {
                let line = crate::ui::display_safe_shared(e.detail.clone());
                let run = text.to_run(line.len());
                window
                    .text_system()
                    .shape_line(line, size, &[run], None)
                    .width
            })
            .fold(Pixels::ZERO, Pixels::max);
        let cap = style::resolve(style::HISTORY_DETAIL_WIDTH, window);
        Columns {
            detail: widest.ceil().min(cap),
            tagged: entries.iter().any(|e| e.tag.is_some()),
        }
    }
}

/// The empty History palette's message.
const NO_HISTORY: &str = "No history yet";

/// The message of a search that kept no send.
const NO_MATCH: &str = "No matching sends";

// An empty-list message, styled as the kit's no-results message.
fn empty_message(id: &'static str, message: &'static str, cx: &App) -> impl IntoElement + use<> {
    div()
        .id(id)
        .test_support()
        .aria_label(message)
        .py_6()
        .w_full()
        .text_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message)
}

// As in the command palette: close first so the dialog restores its focus record, focus
// `target` so the fallback wins, then dispatch from there a defer later.
fn confirm(e: &HistoryEntry, target: &ReturnTo, window: &mut Window, cx: &mut App) {
    // A failure kept no response, so its row opens the request alone.
    let action: Box<dyn Action> = match e.reason {
        Some(_) => Box::new(OpenHistoryFailure {
            root: e.root.clone(),
            path: e.path.clone(),
        }),
        None => Box::new(OpenHistoryEntry {
            root: e.root.clone(),
            path: e.path.clone(),
            seq: e.seq,
        }),
    };
    window.close_dialog(cx);
    target.focus(window, cx);
    window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
}

/// A row's texts as they are drawn, hidden characters marked, each with the search's ranges
/// moved to the same characters of the marked text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownRow {
    /// The request's name; a draft's is its target without the method.
    pub name: String,
    /// The ranges of `name` to highlight.
    pub name_found: Vec<Range<usize>>,
    /// The target without its method; empty when the row has none.
    pub target: String,
    /// The ranges of `target` to highlight.
    pub target_found: Vec<Range<usize>>,
    /// The status (a failure's reason) and the age.
    pub detail: String,
    /// The ranges of `detail` to highlight.
    pub detail_found: Vec<Range<usize>>,
    /// Where `detail` splits into the status and the age after it.
    pub split: usize,
}

/// What the row of `entry` draws for the match `found`.
pub fn shown_row(entry: &HistoryEntry, found: &HistoryMatch) -> ShownRow {
    // The tag column shows the method, so the text that names the send drops it: a draft's
    // name, or a saved request's target.
    let (target, target_found) = after_method(&entry.target, &entry.method, &found.target);
    let (name, name_found) = match entry.tag {
        Some(UNSAVED_TAG) => after_method(&entry.label, &entry.method, &found.name),
        _ => (entry.label.clone(), found.name.clone()),
    };
    // The search indexes the text as stored, so every range moves with the marks.
    let marked = |text: String, ranges: &[Range<usize>]| {
        let shown = crate::ui::MarkedText::new(text);
        let ranges = ranges.iter().map(|r| shown.range(r)).collect();
        (shown, ranges)
    };
    let (name, name_found) = marked(name, &name_found);
    let (target, target_found) = marked(target, &target_found);
    let (detail, detail_found) = marked(entry.detail.clone(), &found.detail);
    ShownRow {
        split: detail.at(status_end(entry)),
        name: name.text().to_string(),
        name_found,
        target: target.text().to_string(),
        target_found,
        detail: detail.text().to_string(),
        detail_found,
    }
}

// A row shows the sidebar's method tag, the request's name, the send's URL muted and
// truncated (whole on hover), the status and age in a shared column, then its tag, explained
// on hover, in a column of its own. The search's hits are highlighted in each.
fn history_row(
    r: usize,
    entry: &HistoryEntry,
    found: &HistoryMatch,
    columns: Columns,
) -> CommandItem {
    let (tag, method) = (entry.tag, entry.method.clone());
    let unverified = entry.unverified;
    let class = status_class(entry);
    let ShownRow {
        name: label,
        name_found,
        target,
        target_found,
        detail,
        detail_found,
        split,
    } = shown_row(entry, found);
    CommandItem::new().label(label.clone()).child(move |_, cx| {
        crate::palette::count_row_build();
        let muted = cx.theme().muted_foreground;
        let (_, colour) = crate::body_find::match_colours(cx);
        let marked = |text: &str, ranges: &[Range<usize>]| {
            let style = HighlightStyle {
                background_color: Some(colour),
                ..Default::default()
            };
            StyledText::new(text.to_owned())
                .with_highlights(ranges.iter().map(|r| (r.clone(), style)))
        };
        let target = (!target.is_empty()).then(|| {
            let tip = target.clone();
            div()
                .id(("history-target", r))
                .test_support()
                .aria_label(target.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(muted)
                .child(marked(&target, &target_found))
                .tooltip(crate::ui::tooltip(move |window, cx| {
                    Tooltip::new(tip.clone()).build(window, cx)
                }))
        });
        // A highlighted name or detail changes its id, so tests can tell a hit from a
        // plain row.
        let name_id = if name_found.is_empty() {
            "history-name"
        } else {
            "history-name-match"
        };
        let detail_id = if detail_found.is_empty() {
            "history-detail"
        } else {
            "history-detail-match"
        };
        let method_tag = crate::ui::method_tag(&method);
        h_flex()
            .flex_1()
            .min_w_0()
            .gap(style::SPACE_2)
            .justify_between()
            .child(
                div()
                    .id(("history-method", r))
                    .test_support()
                    .flex_none()
                    .aria_label(method_tag.label().clone())
                    .child(method_tag),
            )
            // The name truncates within two fifths of the row, so a long one never pushes
            // the target or the fixed columns out of sight.
            .child(
                div()
                    .id((name_id, r))
                    .test_support()
                    .aria_label(label.clone())
                    .min_w_0()
                    .max_w(relative(0.4))
                    .truncate()
                    .child(marked(&label, &name_found)),
            )
            // A row with no target fills its place, so the detail stays right.
            .when(target.is_none(), |row| row.child(div().flex_1()))
            .children(target)
            // A send made without a certificate check shows the editor's open lock before
            // its status; the fixed columns stay put since the target gives the room.
            .when(unverified, |row| {
                row.child(
                    div()
                        .id(("history-unverified", r))
                        .test_support()
                        .flex_none()
                        .aria_label(UNVERIFIED_LINE)
                        .text_color(cx.theme().warning)
                        .child(Icon::new(IconName::LockOpen).small())
                        .tooltip(crate::ui::text_tooltip(
                            "history-unverified-tooltip",
                            UNVERIFIED_LINE,
                        )),
                )
            })
            // The status takes the response status line's colour and the age stays muted;
            // the search only highlights inside the status, so its ranges carry over.
            .child(
                h_flex()
                    .id((detail_id, r))
                    .test_support()
                    .flex_none()
                    .overflow_hidden()
                    .aria_label(detail.clone())
                    .w(columns.detail)
                    .child(
                        div()
                            .id(("history-status", r))
                            .test_support()
                            .aria_label(detail[..split].to_owned())
                            .min_w_0()
                            .truncate()
                            .text_color(class.color(cx))
                            .child(marked(&detail[..split], &detail_found)),
                    )
                    .when(split < detail.len(), |cell| {
                        cell.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(muted)
                                .child(detail[split..].to_owned()),
                        )
                    }),
            )
            // Every row keeps the tag slot last while any send is tagged, so tags line up
            // whatever the detail.
            .when(columns.tagged, |row| {
                row.child(
                    div()
                        .id(("history-tag-slot", r))
                        .test_support()
                        .flex_none()
                        .w(style::HISTORY_TAG_WIDTH)
                        .children(tag.map(|tag| {
                            div()
                                .id(("history-tag", r))
                                .test_support()
                                .aria_label(tag)
                                .flex_none()
                                .text_color(muted)
                                .child(tag)
                                .tooltip(crate::ui::text_tooltip(
                                    "history-tag-tooltip",
                                    tag_tip(tag),
                                ))
                        })),
                )
            })
    })
}
