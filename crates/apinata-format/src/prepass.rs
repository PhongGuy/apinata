//! A streaming pass over YAML events that bounds nesting and event count before the loader
//! builds anything, so a hostile document is refused in linear time and bounded memory.
//! An alias counts as every event of the node it names, so nested aliases cannot expand
//! quadratically past the budget.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser};

/// The deepest container nesting the pre-pass accepts, matching the YAML loader's own limit.
pub const MAX_NESTING: usize = 128;

/// Why the pre-pass refused a document.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// More events than the budget allows.
    TooManyEvents,
    /// Nesting too deep or a syntax error, at a byte offset into the text given.
    At {
        /// Byte offset into the text given.
        offset: usize,
        /// What the parser or the nesting check reported.
        message: String,
    },
}

/// `text` with a space for each tab after `:`, which saphyr-parser rejects and libyaml accepts as
/// a separator. The length stays, so every offset is valid for the caller's text.
pub(crate) fn spaced(text: &str) -> String {
    text.replace(":\t", ": ")
}

/// Stream `text`'s YAML events without building anything; refuse nesting past MAX_NESTING,
/// more than `max_events` events once aliases are expanded, or a syntax error.
pub fn prepass(text: &str, max_events: u64) -> Result<(), Refusal> {
    let text = &spaced(text);
    // saphyr-parser marks positions in chars; errors are rare, so converting on demand is enough.
    let at = |chars: usize, message: String| Refusal::At {
        offset: text
            .char_indices()
            .nth(chars)
            .map_or(text.len(), |(byte, _)| byte),
        message,
    };
    let mut events = 0u64;
    // Expanded size of each finished anchored node, and for each open container the anchor it
    // defines (0 for none) with the event count when it started.
    let mut sizes: HashMap<usize, u64> = HashMap::new();
    let mut open: Vec<(usize, u64)> = Vec::new();
    for item in Parser::new_from_str(text) {
        let (event, span) = item.map_err(|e| at(e.marker().index(), e.info().to_owned()))?;
        let before = events;
        events = events.saturating_add(match event {
            Event::Alias(id) => sizes.get(&id).copied().unwrap_or(1),
            _ => 1,
        });
        if events > max_events {
            return Err(Refusal::TooManyEvents);
        }
        match event {
            Event::Scalar(_, _, id, _) if id != 0 => {
                sizes.insert(id, 1);
            }
            Event::SequenceStart(id, _) | Event::MappingStart(id, _) => {
                open.push((id, before));
                if open.len() > MAX_NESTING {
                    return Err(at(
                        span.start.index(),
                        format!("nesting deeper than {MAX_NESTING}"),
                    ));
                }
            }
            Event::SequenceEnd | Event::MappingEnd => {
                if let Some((id, start)) = open.pop()
                    && id != 0
                {
                    sizes.insert(id, events - start);
                }
            }
            _ => {}
        }
    }
    Ok(())
}
