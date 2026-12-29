//! A titled group of labelled rows in Preferences that the search box can filter. Each row
//! carries the texts the search may read, apart from its control and what the control holds.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, FocusHandle, Hsla, Pixels, Role, SharedString, TestSupportExt, div,
};

use crate::style::{FOCUS_RING_ROOM, RADIUS, SPACE_1, SPACE_2};
use crate::ui;

/// What the Preferences rows show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// One page, by its section id.
    Page(SharedString),
    /// Every page in one column, for a narrow window.
    All,
    /// What a search leaves of every page.
    Results(String),
}

/// The row a link opened Preferences at, which is drawn in a wrapper that can hold the focus.
#[derive(Clone)]
pub struct Landing {
    /// The row's id; the wrapper's is `"{row}-landing"`.
    pub row: SharedString,
    /// What the wrapper tracks.
    pub focus: FocusHandle,
    /// The colour behind the row, drawn as `"{row}-tint"`, until the tint ends.
    pub tint: Option<Hsla>,
    /// Where the frame painted the row; stays empty when it did not.
    pub spot: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Landing {
    fn around(&self, label: SharedString, row: AnyElement) -> AnyElement {
        let id = |what: &str| SharedString::from(format!("{}-{what}", self.row));
        let spot = Rc::clone(&self.spot);
        let tint = self.tint.map(|color| {
            div()
                .id(id("tint"))
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .left(-FOCUS_RING_ROOM)
                .right(-FOCUS_RING_ROOM)
                .rounded(RADIUS)
                .bg(color)
        });
        // The tint comes first, so the row paints over it and is the last child measured.
        div()
            .on_children_prepainted(move |painted, _, _| spot.set(painted.last().copied()))
            .id(id("landing"))
            .test_support()
            .track_focus(&self.focus)
            .role(Role::Group)
            .aria_label(label)
            .relative()
            .w_full()
            .children(tint)
            .child(row)
            .into_any_element()
    }
}

/// The texts of one row that the search reads: fixed words and names, never a value the user
/// typed or saved.
#[derive(Debug, Clone)]
pub struct RowText {
    label: SharedString,
    help: Option<&'static str>,
    keywords: Vec<SharedString>,
    options: Rc<[SharedString]>,
    covers: Vec<Cover>,
}

/// A setting that has no row in the current state; the row that brings it back answers for it.
#[derive(Debug, Clone)]
pub struct Cover {
    /// The id its row has while it shows.
    pub id: &'static str,
    /// What the line under the covering row calls it.
    pub name: &'static str,
    /// What the search reads of it; its help and its own covers are left out.
    pub text: RowText,
    /// What the line says after "shown when".
    pub when: &'static str,
}

impl RowText {
    /// The text of a row labelled `label`, with nothing else to find it by.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            help: None,
            keywords: Vec::new(),
            options: Rc::from([]),
            covers: Vec::new(),
        }
    }

    /// Sets the help text the row shows.
    pub fn help(mut self, help: &'static str) -> Self {
        self.help = Some(help);
        self
    }

    /// Adds words that find the row, such as a button's name or a unit.
    pub fn keywords(mut self, words: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.keywords.extend(words.into_iter().map(Into::into));
        self
    }

    /// Sets the names of the choices the row offers, never the one that is saved.
    pub fn options(mut self, names: impl Into<Rc<[SharedString]>>) -> Self {
        self.options = names.into();
        self
    }

    /// Sets the hidden settings this row answers for.
    pub fn covers(mut self, covers: impl IntoIterator<Item = Cover>) -> Self {
        self.covers = covers.into_iter().collect();
        self
    }

    // The label, keywords and choices, then the help when asked, in lower case. A word holds no
    // whitespace, so the line breaks keep it from matching across two texts.
    fn searched(&self, with_help: bool) -> String {
        let help = self.help.filter(|_| with_help);
        let texts: Vec<&str> = std::iter::once(&self.label)
            .chain(&self.keywords)
            .chain(self.options.iter())
            .map(|text| text.as_ref())
            .chain(help)
            .collect();
        texts.join("\n").to_lowercase()
    }
}

impl<T: Into<SharedString>> From<T> for RowText {
    fn from(label: T) -> Self {
        Self::new(label)
    }
}

fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

struct Row {
    id: SharedString,
    text: RowText,
    control: AnyElement,
    note: Option<(&'static str, &'static str)>,
}

impl Row {
    // The covers `words` point at, or `None` when a word is neither in `title` nor in any text
    // of the row. A cover is pointed at when it holds the whole query, or a word that the row's
    // own text lacks.
    fn found(&self, title: &str, words: &[String]) -> Option<Vec<Cover>> {
        if words.is_empty() {
            return Some(Vec::new());
        }
        let own = self.text.searched(true);
        let covers: Vec<_> = self
            .text
            .covers
            .iter()
            .map(|cover| (cover, cover.text.searched(false)))
            .collect();
        let hit = words.iter().all(|word| {
            title.contains(word)
                || own.contains(word)
                || covers.iter().any(|(_, text)| text.contains(word))
        });
        hit.then(|| {
            covers
                .into_iter()
                .filter(|(_, text)| {
                    words.iter().all(|word| text.contains(word))
                        || words
                            .iter()
                            .any(|word| text.contains(word) && !own.contains(word))
                })
                .map(|(cover, _)| cover.clone())
                .collect()
        })
    }

    // The row with its note as help, and a line for each of `covers`.
    fn drawn(self, covers: Vec<Cover>, landing: Option<&Landing>) -> Vec<AnyElement> {
        let landing = landing.filter(|landing| landing.row == self.id);
        let label = self.text.label.clone();
        let help = self.note.map(|(id, text)| (id.into(), text.into()));
        let row = ui::setting_row(self.id, self.text.label, help, self.control).into_any_element();
        let row = match landing {
            Some(landing) => landing.around(label, row),
            None => row,
        };
        let lines = covers.into_iter().map(|cover| {
            let line = format!("{}: shown when {}", cover.name, cover.when);
            ui::form_note(SharedString::from(format!("{}-hidden", cover.id)), line)
                .in_settings()
                .into_any_element()
        });
        std::iter::once(row).chain(lines).collect()
    }
}

/// Draws a section's leading rows as one block, given each kept row's id and element in order.
pub type ListWrap = Box<dyn FnOnce(Vec<(SharedString, AnyElement)>) -> AnyElement>;

/// A titled group of labelled rows in Preferences, filtered by the search box.
pub struct PrefsSection {
    id: SharedString,
    title: SharedString,
    about: Option<&'static str>,
    rows: Vec<Row>,
    notes: Vec<(SharedString, SharedString)>,
    // How many leading rows render through the wrap, and the wrap itself.
    list: Option<(usize, ListWrap)>,
    landing: Option<Landing>,
}

impl PrefsSection {
    /// An empty section; its heading's id is `"{id}-heading"`.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            about: None,
            rows: Vec::new(),
            notes: Vec::new(),
            list: None,
            landing: None,
        }
    }

    /// The line under the page's title, shown only while the page shows alone. The search does
    /// not read it.
    pub fn about(mut self, text: &'static str) -> Self {
        self.about = Some(text);
        self
    }

    /// Sets the row a link landed on, which may be on another page.
    pub fn landing(mut self, landing: Option<Landing>) -> Self {
        self.landing = landing;
        self
    }

    /// Renders the rows added so far through `wrap`, as one block where the first of them
    /// stood, so a keyboard list can hold them; rows added later render as usual.
    pub fn list(
        mut self,
        wrap: impl FnOnce(Vec<(SharedString, AnyElement)>) -> AnyElement + 'static,
    ) -> Self {
        self.list = Some((self.rows.len(), Box::new(wrap)));
        self
    }

    /// Adds a row rendered with `ui::setting_row`, found by `text`.
    pub fn row(
        mut self,
        id: impl Into<SharedString>,
        text: impl Into<RowText>,
        control: impl IntoElement,
    ) -> Self {
        self.rows.push(Row {
            id: id.into(),
            text: text.into(),
            control: control.into_any_element(),
            note: None,
        });
        self
    }

    /// Adds a note shown under the rows whenever the section shows. Words that only the notes
    /// have show the section without its rows.
    pub fn note(mut self, id: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        self.notes.push((id.into(), text.into()));
        self
    }

    /// Draws `help` under the last row's label, and sets it as the row's help text.
    pub fn row_note(mut self, id: &'static str, help: &'static str) -> Self {
        if let Some(row) = self.rows.last_mut() {
            row.text.help = Some(help);
            row.note = Some((id, help));
        }
        self
    }

    /// The section's id, such as `"prefs-network"`.
    pub fn id(&self) -> &SharedString {
        &self.id
    }

    /// The section's title, shown as its heading.
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    /// The row a link to setting `row` lands on: the row itself, else the one that covers it.
    pub fn lands(&self, row: &str) -> Option<SharedString> {
        let own = self.rows.iter().find(|r| r.id == row);
        let covering = || {
            let mut rows = self.rows.iter();
            rows.find(|r| r.text.covers.iter().any(|cover| cover.id == row))
        };
        own.or_else(covering).map(|r| r.id.clone())
    }

    /// The ids of the rows `query` leaves, in order: those where every word is in the
    /// section's title or in the row's texts.
    pub fn matching_rows(&self, query: &str) -> Vec<SharedString> {
        self.rows
            .iter()
            .zip(self.found(&words(query)))
            .filter_map(|(row, found)| found.map(|_| row.id.clone()))
            .collect()
    }

    // For each row, the covers to name under it, or `None` when `words` leave it out.
    fn found(&self, words: &[String]) -> Vec<Option<Vec<Cover>>> {
        let title = self.title.to_lowercase();
        self.rows
            .iter()
            .map(|row| row.found(&title, words))
            .collect()
    }

    // Whether every word is in the title or a note, which shows the notes without any row.
    fn notes_hold(&self, words: &[String]) -> bool {
        let texts = self.notes.iter().map(|(_, text)| text.to_lowercase());
        let texts: Vec<_> = texts
            .chain(std::iter::once(self.title.to_lowercase()))
            .collect();
        words
            .iter()
            .all(|word| texts.iter().any(|text| text.contains(word)))
    }

    /// Finds what `shown` has of the section, once for its hits, its rows and its drawing.
    pub fn matched(self, shown: &Shown) -> Matched {
        let (query, alone) = match shown {
            Shown::Page(id) if *id != self.id => {
                return Matched {
                    found: self.rows.iter().map(|_| None).collect(),
                    section: self,
                    alone: false,
                    draws: false,
                };
            }
            Shown::Page(_) => ("", true),
            Shown::All => ("", false),
            Shown::Results(query) => (query.as_str(), false),
        };
        let words = words(query);
        let found = self.found(&words);
        Matched {
            draws: found.iter().any(Option::is_some) || self.notes_hold(&words),
            section: self,
            found,
            alone,
        }
    }

    /// The section as `v_flex().id(id).test_support()` with heading, matching rows and notes,
    /// or `None` when neither a row nor the notes match.
    pub fn filtered(self, query: &str) -> Option<AnyElement> {
        self.matched(&Shown::Results(query.to_owned())).drawn()
    }

    // The section with its `found` rows, and the line about the page under its title when it
    // shows `alone`.
    fn draw(self, found: Vec<Option<Vec<Cover>>>, alone: bool) -> AnyElement {
        let heading = ui::form_heading(format!("{}-heading", self.id), self.title);
        let about = self.about.filter(|_| alone).map(|text| {
            ui::form_note(SharedString::from(format!("{}-about", self.id)), text).flush()
        });
        let landing = self.landing;
        let (listed, wrap) = self.list.map_or((0, None), |(n, wrap)| (n, Some(wrap)));
        let mut rows = self.rows.into_iter().zip(found);
        // The listed rows the search keeps go to the wrap with their notes; none kept, no block.
        let kept: Vec<_> = rows
            .by_ref()
            .take(listed)
            .filter_map(|(row, covers)| {
                let id = row.id.clone();
                let mut parts = row.drawn(covers?, landing.as_ref());
                let el = match parts.len() {
                    1 => parts.remove(0),
                    _ => v_flex().gap(SPACE_2).children(parts).into_any_element(),
                };
                Some((id, el))
            })
            .collect();
        let block = wrap.filter(|_| !kept.is_empty()).map(|wrap| wrap(kept));
        // A hairline parts each row from what is above it, but not the first from the title. The
        // wrapped rows have none, since their block marks one of them itself.
        let mut first = block.is_none();
        let rest: Vec<_> = rows
            .filter_map(|(row, covers)| {
                let covers = covers?;
                let id = SharedString::from(format!("{}-rule", row.id));
                let rule = (!std::mem::take(&mut first)).then(|| ui::hairline(id));
                let rule = rule.map(IntoElement::into_any_element);
                Some(rule.into_iter().chain(row.drawn(covers, landing.as_ref())))
            })
            .flatten()
            .collect();
        let notes = self
            .notes
            .into_iter()
            .map(|(id, text)| ui::form_note(id, text).flush());
        v_flex()
            .id(self.id)
            .test_support()
            .gap(SPACE_2)
            .child(v_flex().gap(SPACE_1).child(heading).children(about))
            .children(block)
            .children(rest)
            .children(notes)
            .into_any_element()
    }
}

/// A section with the rows that a [`Shown`] leaves of it.
pub struct Matched {
    section: PrefsSection,
    // For each row, the covers to name under it, or `None` when it is left out.
    found: Vec<Option<Vec<Cover>>>,
    alone: bool,
    draws: bool,
}

impl Matched {
    /// How many rows are left.
    pub fn hits(&self) -> usize {
        self.found.iter().flatten().count()
    }

    /// Whether the row with id `row` is left.
    pub fn holds(&self, row: &str) -> bool {
        let mut rows = self.section.rows.iter().zip(&self.found);
        rows.any(|(r, found)| found.is_some() && r.id == row)
    }

    /// The section's element, or `None` when neither a row nor a note is left.
    pub fn drawn(self) -> Option<AnyElement> {
        (self.draws).then(|| self.section.draw(self.found, self.alone))
    }
}
