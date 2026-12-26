//! Where the entries of a mapping stand in a YAML text, so one of them can be changed in place.

use crate::prepass::spaced;
use saphyr_parser::{Event, Parser, ScalarStyle, Span};
use std::ops::Range;

/// The entries of one mapping, in the order of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entries {
    /// Whether the mapping is written in braces.
    pub flow: bool,
    /// Each key with its place.
    pub list: Vec<Entry>,
}

/// One key of a mapping. Positions are byte offsets into the text it was found in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    /// The key as it reads, without quotes.
    pub key: String,
    /// Where the key starts, at its quote if it has one.
    pub start: usize,
    /// The scalar value with its quotes; `None` for an empty one, an alias, a list or a mapping.
    pub value: Option<Range<usize>>,
}

/// The entries of the mapping under `key` at the root of `text`. `None` when there is no such
/// mapping, when one of its keys is not a scalar, or when the text cannot be read that far.
pub fn entries_of(text: &str, key: &str) -> Option<Entries> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mark = text.len() - body.len();
    let spaced = spaced(body);
    // The parser counts characters, so each of its positions is looked up as a byte of `text`.
    let bytes: Vec<usize> = body.char_indices().map(|(at, _)| at + mark).collect();
    let byte = |chars: usize| bytes.get(chars).copied().unwrap_or(text.len());

    let mut events = Parser::new_from_str(&spaced).map_while(Result::ok);
    let start = byte(find_mapping(&mut events, key)?.start.index());
    let flow = text.get(start..)?.starts_with('{');
    let mut list = Vec::new();
    loop {
        let (key, start) = match events.next()? {
            (Event::MappingEnd, _) => return Some(Entries { flow, list }),
            (Event::Scalar(key, ..), span) => (key.into_owned(), byte(span.start.index())),
            _ => return None,
        };
        let (value, span) = events.next()?;
        let value = match value {
            // The parser gives an absent value the place of whatever comes next.
            Event::Scalar(value, style, ..) if value.is_empty() && style == ScalarStyle::Plain => {
                None
            }
            Event::Scalar(..) => Some(byte(span.start.index())..byte(span.end.index())),
            other => {
                skip_rest(&other, &mut events)?;
                None
            }
        };
        list.push(Entry { key, start, value });
    }
}

/// Read up to and including the start of the mapping under `key` at the root.
fn find_mapping<'t>(
    events: &mut impl Iterator<Item = (Event<'t>, Span)>,
    key: &str,
) -> Option<Span> {
    let root = events.find(|(event, _)| {
        !matches!(
            event,
            Event::Nothing | Event::StreamStart | Event::DocumentStart(_)
        )
    })?;
    if !matches!(root.0, Event::MappingStart(..)) {
        return None;
    }
    loop {
        let (name, _) = events.next()?;
        if matches!(name, Event::MappingEnd) {
            return None;
        }
        let found = matches!(&name, Event::Scalar(name, ..) if name == key);
        skip_rest(&name, events)?;
        let (value, span) = events.next()?;
        if found {
            return matches!(value, Event::MappingStart(..)).then_some(span);
        }
        skip_rest(&value, events)?;
    }
}

/// Read the rest of the node that `first` starts. Open containers are counted, since recursion
/// would let a deeply nested text exhaust the stack.
fn skip_rest<'t>(
    first: &Event<'t>,
    events: &mut impl Iterator<Item = (Event<'t>, Span)>,
) -> Option<()> {
    let mut open = 0usize;
    let mut step = |event: &Event<'t>| {
        match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => open += 1,
            Event::MappingEnd | Event::SequenceEnd => open = open.saturating_sub(1),
            _ => {}
        }
        open
    };
    let mut left = step(first);
    while left > 0 {
        left = step(&events.next()?.0);
    }
    Some(())
}
