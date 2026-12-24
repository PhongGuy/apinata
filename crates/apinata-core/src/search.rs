//! Text search over a collection's loaded requests and its folder and collection scripts.

use crate::collection::{Collection, Folder, Sibling};
use crate::edit::{BodySpec, MultipartValue, ParamKind};
use crate::item_path::ItemPath;
use crate::paging::{MAX_PAGE_LIMIT, PageError, effective_limit};
use crate::regex::{BoundedRegex, RegexPool, SubjectFuel, TooCostly};
use crate::request::RequestFile;
use crate::script::ScriptPhase;
use std::collections::HashMap;
use std::ops::Range;

/// The most hits one search returns.
pub const SEARCH_HIT_CAP: usize = 500;

/// Which part of a request a hit was found in. Authentication is deliberately absent: its
/// secret fields are never searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SearchField {
    /// The request's name.
    Name,
    /// The request's URL.
    Url,
    /// A path param's name or value; query params are part of the URL.
    PathParam,
    /// A header's name; disabled headers are searched too.
    HeaderName,
    /// A header's value; disabled headers are searched too.
    HeaderValue,
    /// Body text, form field names and values, or GraphQL query and variables.
    Body,
    /// A script phase's code.
    Script,
    /// The request's documentation text.
    Docs,
}

impl SearchField {
    /// The field's snake_case name, as the CLI and MCP print it.
    pub fn as_str(self) -> &'static str {
        match self {
            SearchField::Name => "name",
            SearchField::Url => "url",
            SearchField::PathParam => "path_param",
            SearchField::HeaderName => "header_name",
            SearchField::HeaderValue => "header_value",
            SearchField::Body => "body",
            SearchField::Script => "script",
            SearchField::Docs => "docs",
        }
    }
}

/// What kind of item a hit was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SearchItem {
    /// A request file.
    Request,
    /// A folder's `folder.yml` scripts.
    Folder,
    /// The collection's `opencollection.yml` scripts.
    Collection,
}

impl SearchItem {
    /// The item's lowercase name, as the CLI and MCP print it.
    pub fn as_str(self) -> &'static str {
        match self {
            SearchItem::Request => "request",
            SearchItem::Folder => "folder",
            SearchItem::Collection => "collection",
        }
    }
}

/// One match in one field of one request, folder or the collection.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchHit {
    /// What kind of item the match is in.
    pub item: SearchItem,
    /// The item's path in the collection; the root path for the collection.
    pub path: ItemPath,
    /// The item's display name: the request's, folder's or collection's.
    pub request_name: String,
    /// Where the match is.
    pub field: SearchField,
    /// The header, param or form field name, the script phase or the GraphQL part; `None` when
    /// the field has no such label.
    pub key: Option<String>,
    /// Which of the item's fields sharing this `field` and `key` this is, counting from 0 in
    /// walk order and counting every such field, matching or not.
    pub occurrence: usize,
    /// One line of the field's text around the first match.
    pub snippet: String,
    /// The matched text within `snippet`, as byte offsets on char boundaries.
    pub match_range: Range<usize>,
    /// The first match within the field's whole text, as byte offsets on char boundaries.
    pub field_range: Range<usize>,
}

/// The hits of one search over requests and folder and collection scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchResults {
    /// The hits in walk order (the collection, then the tree), then field order.
    pub hits: Vec<SearchHit>,
    /// More hits existed than [`SEARCH_HIT_CAP`].
    pub capped: bool,
}

/// One page of a search's hits over requests and folder and collection scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchPage {
    /// The page's hits, in walk order then field order.
    pub hits: Vec<SearchHit>,
    /// How many hits the whole collection holds, past [`SEARCH_HIT_CAP`] too.
    pub total: usize,
    /// Whether hits follow this page.
    pub has_more: bool,
    /// The page size used, after clamping.
    pub limit: usize,
    /// How many hits were skipped.
    pub offset: usize,
}

/// How a search compares text: the options turned into something that can find a first match.
pub(crate) enum Matcher {
    /// Case-insensitive literal; the needle is already folded.
    Folded(Vec<char>),
    /// Case-sensitive literal.
    Exact(String),
    Pattern(BoundedRegex),
}

impl Matcher {
    pub(crate) fn new(query: &str, options: &SearchOptions) -> Result<Self, SearchError> {
        if options.regex {
            return BoundedRegex::new(query, !options.case_sensitive)
                .map(Matcher::Pattern)
                .map_err(|e| SearchError::InvalidPattern(e.to_string()));
        }
        let query = query.trim();
        Ok(if options.case_sensitive {
            Matcher::Exact(query.to_owned())
        } else {
            Matcher::Folded(query.chars().flat_map(fold).collect())
        })
    }

    /// Nothing can match: a blank literal, or an empty pattern.
    pub(crate) fn is_blank(&self) -> bool {
        match self {
            Matcher::Folded(n) => n.is_empty(),
            Matcher::Exact(n) => n.is_empty(),
            Matcher::Pattern(_) => false,
        }
    }

    /// The non-overlapping literal matches in one pass; only the first when `first_only`.
    fn find_literal(&self, text: &str, first_only: bool) -> Vec<Range<usize>> {
        let limit = if first_only { 1 } else { usize::MAX };
        match self {
            Matcher::Folded(needle) => find_fold_all(text, needle, limit),
            Matcher::Exact(needle) if !needle.is_empty() => text
                .match_indices(needle.as_str())
                .map(|(i, m)| i..i + m.len())
                .take(limit)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The byte range of the first non-empty match; empty regex matches never count. `text` is
    /// one subject of `pool`.
    fn find(&self, text: &str, pool: &mut RegexPool) -> Result<Option<Range<usize>>, SearchError> {
        Ok(match self {
            Matcher::Folded(needle) => find_fold_all(text, needle, 1).pop(),
            Matcher::Exact(needle) => text
                .find(needle.as_str())
                .map(|i| i..i + needle.len())
                .filter(|r| !r.is_empty()),
            Matcher::Pattern(re) => {
                next_match(re, text, 0, &mut pool.subject(text.len()))?.map(|m| m.range())
            }
        })
    }
}

/// The first match at or after byte `start` that is not empty.
fn next_match(
    re: &BoundedRegex,
    text: &str,
    mut start: usize,
    fuel: &mut SubjectFuel<'_>,
) -> Result<Option<regress::Match>, TooCostly> {
    while let Some(m) = re.find_match_at(text, start, fuel)? {
        if !m.range().is_empty() {
            return Ok(Some(m));
        }
        // The search rounds a start inside a character up, so one byte on is one character on.
        start = m.end() + 1;
    }
    Ok(None)
}

impl Matcher {
    /// `text` with its non-empty matches replaced, and how many were; `None` when nothing
    /// matched. Regex replacements expand `$n`, `${n}`, `$&` and `$$`; literal ones are used
    /// as written. `first_only` stops after the first match. `text` is one subject of `pool`.
    pub(crate) fn replace(
        &self,
        text: &str,
        replacement: &str,
        first_only: bool,
        pool: &mut RegexPool,
    ) -> Result<Option<(String, usize)>, SearchError> {
        let mut spans: Vec<(Range<usize>, String)> = Vec::new();
        if let Matcher::Pattern(re) = self {
            let mut fuel = pool.subject(text.len());
            let mut start = 0;
            while let Some(m) = next_match(re, text, start, &mut fuel)? {
                start = m.end();
                spans.push((m.range(), expand(replacement, text, &m)));
                if first_only {
                    break;
                }
            }
        } else {
            for r in self.find_literal(text, first_only) {
                spans.push((r, replacement.to_owned()));
            }
        }
        if spans.is_empty() {
            return Ok(None);
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for (range, with) in &spans {
            out.push_str(&text[last..range.start]);
            out.push_str(with);
            last = range.end;
        }
        out.push_str(&text[last..]);
        Ok(Some((out, spans.len())))
    }
}

/// Expand `$1`..`$99`, `${n}`, `$&` and `$$` in `template` against one regex match. A group
/// that does not exist or did not take part expands to nothing; any other `$` stays literal.
fn expand(template: &str, text: &str, m: &regress::Match) -> String {
    let group = |n: usize| m.group(n).map_or("", |r| &text[r]);
    let groups = m.captures.len();
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let digits = rest.bytes().take(2).take_while(u8::is_ascii_digit).count();
        if let Some(tail) = rest.strip_prefix('$') {
            out.push('$');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('&') {
            out.push_str(group(0));
            rest = tail;
        } else if let Some((n, tail)) = braced(rest) {
            out.push_str(group(n));
            rest = tail;
        } else if digits == 2 && rest[..2].parse::<usize>().is_ok_and(|n| n <= groups) {
            out.push_str(group(rest[..2].parse().unwrap_or(0)));
            rest = &rest[2..];
        } else if digits > 0 {
            out.push_str(group(usize::from(rest.as_bytes()[0] - b'0')));
            rest = &rest[1..];
        } else {
            out.push('$');
        }
    }
    out.push_str(rest);
    out
}

/// A leading `{digits}` group reference and what follows it.
fn braced(s: &str) -> Option<(usize, &str)> {
    let inner = s.strip_prefix('{')?;
    let end = inner.find('}')?;
    let digits = &inner[..end];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((digits.parse().unwrap_or(usize::MAX), &inner[end + 1..]))
}

/// Options for [`Collection::search_with`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchOptions {
    /// Match letter case exactly; off by default.
    pub case_sensitive: bool,
    /// Treat the query as an ECMAScript regular expression; off by default.
    pub regex: bool,
    /// Hits to skip; read by [`Collection::search_page`] only.
    pub offset: usize,
    /// Page size for [`Collection::search_page`]; unset means [`MAX_PAGE_LIMIT`].
    pub limit: Option<usize>,
}

impl SearchOptions {
    /// Set how many hits a page skips.
    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Set the page size.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Set whether letter case must match.
    pub fn with_case_sensitive(mut self, on: bool) -> Self {
        self.case_sensitive = on;
        self
    }

    /// Set whether the query is a regular expression.
    pub fn with_regex(mut self, on: bool) -> Self {
        self.regex = on;
        self
    }
}

/// Why a search could not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SearchError {
    /// The regular expression did not compile or is too long; carries the reason.
    #[error("invalid regular expression: {0}")]
    InvalidPattern(String),
    /// A limit ended a regular expression search, so what else matches is unknown.
    #[error("the regular expression needs more work than the limit allows")]
    TooCostly,
    /// The page request was refused.
    #[error(transparent)]
    Page(#[from] PageError),
}

impl From<TooCostly> for SearchError {
    fn from(_: TooCostly) -> Self {
        SearchError::TooCostly
    }
}

/// The script phases a request file holds, in search order: each kind's phases come in run
/// order, so a gRPC item's hooks precede its tests and an MCP item's session hooks wrap the rest.
pub(crate) const SEARCHED_PHASES: [ScriptPhase; 7] = [
    ScriptPhase::BeforeConnect,
    ScriptPhase::PreRequest,
    ScriptPhase::PostResponse,
    ScriptPhase::BeforeCallStart,
    ScriptPhase::AfterCallEnd,
    ScriptPhase::Tests,
    ScriptPhase::AfterClose,
];

/// The script phases a `folder.yml` or `opencollection.yml` holds, in search order.
pub(crate) const CONFIG_PHASES: [ScriptPhase; 3] = [
    ScriptPhase::PreRequest,
    ScriptPhase::PostResponse,
    ScriptPhase::Tests,
];

/// Subjects in walk order: the collection (`ItemPath::root()`) first, then the tree as the
/// sidebar lists it, each folder before its own children (folders, then requests).
pub(crate) fn walk_order(c: &Collection) -> Vec<(SearchItem, ItemPath)> {
    fn walk(c: &Collection, folder: &Folder, out: &mut Vec<(SearchItem, ItemPath)>) {
        for item in folder.siblings() {
            match item {
                Sibling::Folder(f) => {
                    if let Some(path) = c.item_path(f.path()) {
                        out.push((SearchItem::Folder, path));
                    }
                    walk(c, f, out);
                }
                Sibling::Request(r) => {
                    if let Some(path) = c.item_path(r.path()) {
                        out.push((SearchItem::Request, path));
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = vec![(SearchItem::Collection, ItemPath::root())];
    walk(c, c.tree(), &mut out);
    out
}

/// Characters of context kept before and after a match in a snippet.
const BEFORE: usize = 40;
const AFTER: usize = 80;

/// Collects hits for one query; refuses the one past the cap and stops at a work limit.
struct Sink {
    matcher: Matcher,
    out: SearchResults,
    /// Fields seen so far in the current subject, per field and key, for `occurrence`.
    seen: HashMap<(SearchField, Option<String>), usize>,
    /// The hit positions to keep when paging; every hit is then counted and none stops the walk.
    window: Option<Range<usize>>,
    total: usize,
    pool: RegexPool,
    /// Why the walk stopped early; the hits so far are then not an answer.
    failed: Option<SearchError>,
}

/// The item being searched, so each hit carries its identity.
struct Subject<'a> {
    item: SearchItem,
    path: &'a ItemPath,
    name: &'a str,
}

impl Sink {
    /// Record a hit when `text` holds the query; false once the cap or a limit is reached.
    fn offer(
        &mut self,
        who: &Subject<'_>,
        field: SearchField,
        key: Option<&str>,
        text: &str,
    ) -> bool {
        let slot = self
            .seen
            .entry((field, key.map(str::to_owned)))
            .or_default();
        let occurrence = *slot;
        *slot += 1;
        let found = match self.matcher.find(text, &mut self.pool) {
            Ok(Some(found)) => found,
            Ok(None) => return true,
            Err(e) => {
                self.failed = Some(e);
                return false;
            }
        };
        if let Some(window) = &self.window {
            let index = self.total;
            self.total += 1;
            if !window.contains(&index) {
                return true;
            }
        } else if self.out.hits.len() >= SEARCH_HIT_CAP {
            self.out.capped = true;
            return false;
        }
        let field_range = found.clone();
        let (snippet, match_range) = snippet_around(text, found);
        self.out.hits.push(SearchHit {
            item: who.item,
            path: who.path.clone(),
            request_name: who.name.to_owned(),
            field,
            key: key.map(str::to_owned),
            occurrence,
            snippet,
            match_range,
            field_range,
        });
        true
    }

    fn request(&mut self, who: &Subject<'_>, r: &RequestFile) -> bool {
        use SearchField::*;
        let mut ok = self.offer(who, Name, None, r.name()) && self.offer(who, Url, None, r.url());
        for p in r.params().iter().filter(|p| p.kind == ParamKind::Path) {
            ok = ok
                && self.offer(who, PathParam, Some(&p.name), &p.name)
                && self.offer(who, PathParam, Some(&p.name), &p.value);
        }
        for h in r.headers() {
            ok = ok
                && self.offer(who, HeaderName, Some(&h.name), &h.name)
                && self.offer(who, HeaderValue, Some(&h.name), &h.value);
        }
        ok = ok && self.body(who, &r.body());
        for phase in SEARCHED_PHASES {
            ok = ok && self.offer(who, Script, Some(phase.as_str()), &r.script(phase));
        }
        ok && self.offer(who, Docs, None, &r.docs())
    }

    fn body(&mut self, who: &Subject<'_>, body: &BodySpec) -> bool {
        use SearchField::Body;
        match body {
            BodySpec::Json(t) | BodySpec::Xml(t) | BodySpec::Text(t) | BodySpec::Sparql(t) => {
                self.offer(who, Body, None, t)
            }
            BodySpec::FormUrlEncoded(fields) => fields.iter().all(|f| {
                self.offer(who, Body, Some(&f.name), &f.name)
                    && self.offer(who, Body, Some(&f.name), &f.value)
            }),
            BodySpec::Multipart(fields) => fields.iter().all(|f| {
                let text = match &f.value {
                    MultipartValue::Text(t) => t.as_str(),
                    _ => "",
                };
                self.offer(who, Body, Some(&f.name), &f.name)
                    && self.offer(who, Body, Some(&f.name), text)
            }),
            BodySpec::Graphql { query, variables } => {
                self.offer(who, Body, Some("query"), query)
                    && self.offer(who, Body, Some("variables"), variables)
            }
            _ => true,
        }
    }

    /// Search every subject in [`walk_order`]; false once the cap or a limit is hit. A folder
    /// without a loadable `folder.yml` has no scripts to search.
    fn walk(&mut self, c: &Collection) -> bool {
        for (item, path) in walk_order(c) {
            self.seen.clear();
            let ok = match item {
                SearchItem::Request => c.request(&path).is_none_or(|r| {
                    let who = Subject {
                        item,
                        path: &path,
                        name: r.name(),
                    };
                    self.request(&who, r)
                }),
                SearchItem::Folder => c.folder(&path).is_none_or(|f| {
                    f.file().is_none_or(|file| {
                        let who = Subject {
                            item,
                            path: &path,
                            name: f.name(),
                        };
                        self.scripts(&who, |phase| file.script(phase))
                    })
                }),
                SearchItem::Collection => {
                    let who = Subject {
                        item,
                        path: &path,
                        name: c.name(),
                    };
                    self.scripts(&who, |phase| c.file().script(phase))
                }
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// Offer a folder's or the collection's script phases.
    fn scripts(&mut self, who: &Subject<'_>, script: impl Fn(ScriptPhase) -> String) -> bool {
        CONFIG_PHASES.iter().all(|&phase| {
            self.offer(
                who,
                SearchField::Script,
                Some(phase.as_str()),
                &script(phase),
            )
        })
    }
}

/// The lowercase form of `c`, which may be several chars (or one for most text).
fn fold(c: char) -> impl Iterator<Item = char> {
    c.to_lowercase()
}

/// The byte ranges of up to `limit` non-overlapping case-insensitive occurrences of `needle`
/// (already folded) in `text`. Matching runs on folded chars, built once, and maps back to the
/// original char boundaries.
fn find_fold_all(text: &str, needle: &[char], limit: usize) -> Vec<Range<usize>> {
    let mut folded: Vec<(char, usize, usize)> = Vec::new();
    for (start, c) in text.char_indices() {
        let end = start + c.len_utf8();
        folded.extend(fold(c).map(|f| (f, start, end)));
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    if needle.is_empty() || folded.len() < needle.len() {
        return out;
    }
    let mut i = 0;
    while i + needle.len() <= folded.len() && out.len() < limit {
        let window = &folded[i..i + needle.len()];
        let start = window[0].1;
        // A fold that spans one original char could share it with the previous match.
        if window.iter().map(|f| f.0).eq(needle.iter().copied())
            && out.last().is_none_or(|r| r.end <= start)
        {
            out.push(start..window[needle.len() - 1].2);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// A single-line window of `text` around `found`, whitespace runs collapsed to one space, with
/// the match range translated into the window. Cut edges are marked with an ellipsis.
fn snippet_around(text: &str, found: Range<usize>) -> (String, Range<usize>) {
    let start = text[..found.start]
        .char_indices()
        .rev()
        .nth(BEFORE - 1)
        .map_or(0, |(i, _)| i);
    let end = text[found.end..]
        .char_indices()
        .nth(AFTER)
        .map_or(text.len(), |(i, _)| found.end + i);
    let mut out = String::new();
    if start > 0 {
        out.push('\u{2026}');
    }
    let (mut from, mut to) = (None, None);
    for (i, c) in text[start..end].char_indices().map(|(i, c)| (i + start, c)) {
        if i == found.start {
            from = Some(out.len());
        }
        if i == found.end {
            to = Some(out.len());
        }
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let from = from.unwrap_or(out.len());
    let to = to.unwrap_or(out.len()).max(from);
    if end < text.len() {
        out.push('\u{2026}');
    }
    (out, from..to)
}

impl Collection {
    /// Search the loaded requests and the folder and collection scripts for `query`,
    /// case-insensitively, in walk order (the collection, then the tree, each folder before its
    /// children) and then field order. It reads only text held in the files themselves:
    /// variables stay as `{{name}}` and secret values, `.env` and authentication are never
    /// consulted. Unsaved edits held in memory count. A blank query finds nothing.
    pub fn search(&self, query: &str) -> SearchResults {
        self.search_with(query, &SearchOptions::default())
            .unwrap_or_default()
    }

    /// [`search`](Self::search) with case and regex options. Fails only in regex mode, when
    /// `query` is not a valid pattern or needs more work than the limit allows. Regex matches of
    /// zero length are not hits.
    pub fn search_with(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchResults, SearchError> {
        let (found, _) = self.search_in(query, options, None, RegexPool::new())?;
        Ok(found)
    }

    /// The hits of one search, whose fields share `pool`. With a `window` it keeps the hits at
    /// those positions and counts them all; the count is 0 without one.
    fn search_in(
        &self,
        query: &str,
        options: &SearchOptions,
        window: Option<Range<usize>>,
        pool: RegexPool,
    ) -> Result<(SearchResults, usize), SearchError> {
        let mut sink = Sink {
            matcher: Matcher::new(query, options)?,
            out: SearchResults::default(),
            seen: HashMap::new(),
            window,
            total: 0,
            pool,
            failed: None,
        };
        if !sink.matcher.is_blank() {
            sink.walk(self);
        }
        match sink.failed {
            Some(e) => Err(e),
            None => Ok((sink.out, sink.total)),
        }
    }

    /// One page of the hits [`search_with`](Self::search_with) would find, from
    /// `options.offset`, at most `options.limit` (clamped to [`MAX_PAGE_LIMIT`]; unset means
    /// that maximum). The whole tree is walked so `total` counts past [`SEARCH_HIT_CAP`]. An
    /// offset past the end is an empty page; a zero limit is refused. A pattern over the work
    /// limit fails even when the page itself was already filled.
    pub fn search_page(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchPage, SearchError> {
        let limit = effective_limit(options.limit)?.unwrap_or(MAX_PAGE_LIMIT);
        let start = options.offset;
        let window = start..start.saturating_add(limit);
        let (found, total) = self.search_in(query, options, Some(window), RegexPool::new())?;
        Ok(SearchPage {
            hits: found.hits,
            total,
            has_more: start.saturating_add(limit) < total,
            limit,
            offset: start,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each name spends 491,478.
    #[test]
    fn the_fields_of_one_search_share_the_work_limit() {
        let dir = tempfile::TempDir::new().unwrap();
        let write = |file: &str, text: &str| std::fs::write(dir.path().join(file), text).unwrap();
        write(
            "opencollection.yml",
            "opencollection: 1.0.0\ninfo:\n  name: c\n",
        );
        for name in ["a", "b"] {
            let request = format!(
                "info:\n  name: {}!\n  type: http\nhttp:\n  method: GET\n  url: https://x.test/\n",
                "a".repeat(15)
            );
            write(&format!("{name}.yml"), &request);
        }
        let mut c = Collection::open(dir.path()).unwrap();
        let regex = SearchOptions::default().with_regex(true);
        let search = |c: &Collection, total| {
            let pool = RegexPool::with_total(total);
            c.search_in("(a+)+$", &regex, None, pool)
                .map(|(found, _)| found.hits.len())
        };
        assert!(matches!(search(&c, 1_100_000), Ok(0)));
        assert!(matches!(search(&c, 600_000), Err(SearchError::TooCostly)));
        let mut replace = |total| {
            let pool = RegexPool::with_total(total);
            c.replace_in("(a+)+$", "b", &regex, crate::ReplaceScope::all(), pool)
        };
        assert_eq!(replace(1_100_000).unwrap().replaced, 0);
        assert!(matches!(replace(600_000), Err(SearchError::TooCostly)));
    }
}
