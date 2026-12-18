//! The cookie jar dialog: lists the shared executor's cookies grouped by domain, adds and
//! edits one through an inline form, and deletes one cookie, or after asking, one domain or
//! all of them. Each change is saved in the background; nothing is editable until the saved
//! jar has loaded.

use crate::hidden_tokens::{self, HiddenTokens as _};
use crate::ui::SolidRing as _;
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use apinata_core::{CookieError, CookieInfo, CookieJar, Persistence, SameSite};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, Entity, Focusable, Pixels, Point, Result, ScrollHandle, SharedString, Subscription,
    Task, TestSupportExt, Window, div, px,
};
use jiff::tz::{AmbiguousOffset, TimeZone};

use crate::executor::{JarChanged, jar_changed, save_cookies, shared};
use crate::import_report::failure_text;
use crate::kv_grid::{ActionShow, action_slot};
use crate::response_pane::NAME_MASK;
use crate::style::{
    JAR_EXPIRY_WIDTH, JAR_NAME_WIDTH, JAR_PATH_WIDTH, SCROLLBAR_GUTTER, SHORT_FORM_LABEL_WIDTH,
    SPACE_2, SPACE_3, TEXT_SMALL,
};
use crate::ui::{self, LockButton as _};

// The (domain, path, name) a cookie is stored under; the jar lists in this order.
fn identity(c: &CookieInfo) -> (&str, &str, &str) {
    (&c.domain, &c.path, &c.name)
}

// The form's SameSite row: one segment per choice, opened on the cookie's own.
fn same_site_row(current: Option<SameSite>, cx: &mut Context<CookieJarView>) -> impl IntoElement {
    let selected = SAME_SITE_CHOICES
        .iter()
        .position(|(_, s)| *s == current)
        .unwrap_or(0);
    let this = cx.entity();
    let labels = SAME_SITE_CHOICES.map(|(label, _)| label);
    let control = ui::segmented("jar-form-same-site", labels, selected, move |ix, _, cx| {
        this.update(cx, |v, cx| {
            if let (Some(f), Some((_, s))) = (v.form.as_mut(), SAME_SITE_CHOICES.get(*ix)) {
                f.same_site = *s;
            }
            cx.notify();
        })
    });
    ui::form_row("jar-form-same-site-row", "Same site", control).label_width(SHORT_FORM_LABEL_WIDTH)
}

/// How often the dialog relists while the saved jar is still loading.
const LOAD_POLL: Duration = Duration::from_millis(250);

/// `Ok(None)` for blank text, else the instant `text` names as local `YYYY-MM-DD HH:MM` or
/// RFC 3339; `Err` with a message for the user when unparseable or not after `now`.
pub fn parse_expires(text: &str, now: SystemTime) -> Result<Option<SystemTime>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let at = local_minutes(text)
        .or_else(|| {
            text.parse::<jiff::Timestamp>()
                .ok()
                .and_then(|at| SystemTime::try_from(at).ok())
        })
        .ok_or_else(|| format!("Enter a date and time like {EXPIRES_EXAMPLE}"))?;
    if at <= now {
        return Err("Expires must be in the future".into());
    }
    Ok(Some(at))
}

// The Secure and HttpOnly flags go by the names developers search for, with the plain words as
// tooltips; the dialog's rows and form and the response pane's Jar view all use them.
/// The Secure flag's label.
pub const SECURE_LABEL: &str = "Secure";
/// The HttpOnly flag's label.
pub const HTTP_ONLY_LABEL: &str = "HttpOnly";
/// What the Secure flag means, in plain words.
pub const SECURE_TIP: &str = "HTTPS only: sent over secure connections only";
/// What the HttpOnly flag means, in plain words.
pub const HTTP_ONLY_TIP: &str = "No script access: page scripts cannot read it";

// The form's SameSite choices, in the order the segmented control shows them.
const SAME_SITE_CHOICES: [(&str, Option<SameSite>); 4] = [
    ("Not set", None),
    ("Lax", Some(SameSite::Lax)),
    ("Strict", Some(SameSite::Strict)),
    ("None", Some(SameSite::None)),
];

// The local date and time the Expires field shows as its example.
const EXPIRES_EXAMPLE: &str = "2027-01-01 12:00";

// The instant a local `YYYY-MM-DD HH:MM` names. A time in a DST gap has none; a time in the
// repeated hour takes its first occurrence, so the expiry never lands later than the one typed.
fn local_minutes(text: &str) -> Option<SystemTime> {
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", text).ok()?;
    let at = TimeZone::system().to_ambiguous_timestamp(civil);
    if matches!(at.offset(), AmbiguousOffset::Gap { .. }) {
        return None;
    }
    at.earlier()
        .ok()
        .and_then(|at| SystemTime::try_from(at).ok())
}

// A saved expiry as the form shows it: the short local form a person types when that reads
// back as the same instant, else local RFC 3339 with seconds, so an untouched field saves it.
fn expires_text(at: SystemTime) -> String {
    let local = crate::last_response::local(at);
    let short = local.strftime("%Y-%m-%d %H:%M").to_string();
    if local_minutes(&short) == Some(at) {
        short
    } else {
        local.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
    }
}

/// One text field of the add/edit form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieField {
    /// The host, a leading dot making the cookie domain-wide.
    Domain,
    /// The path, starting with "/".
    Path,
    /// The cookie name.
    Name,
    /// The value, kept untrimmed.
    Value,
    /// The expiry text `parse_expires` reads.
    Expires,
}

/// The open add/edit form: its inputs, flags, and the cookie it edits, if any.
struct CookieForm {
    editing: Option<CookieInfo>,
    domain: Entity<InputState>,
    path: Entity<InputState>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    expires: Entity<InputState>,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
    error: Option<String>,
    // Each refused field's input id and its message, drawn under that field; every refused
    // field is marked, not only the first.
    field_errors: Vec<(&'static str, String)>,
    // Refusals no field owns, drawn above the buttons.
    loose_errors: Vec<String>,
    // What the fields and flags held when the form opened, to tell an edit from a glance.
    opened: FormState,
    // Enter in any field saves, as the Save button does.
    _enter: Vec<Subscription>,
    // Keeps each field's hidden characters drawn as tokens.
    _hidden: [Subscription; 5],
}

// The form's fields, flags and SameSite, compared to tell an edit from a glance.
type FormState = (Vec<String>, bool, bool, Option<SameSite>);

impl CookieForm {
    fn state(&self, cx: &App) -> FormState {
        let fields = [
            &self.domain,
            &self.path,
            &self.name,
            &self.value,
            &self.expires,
        ];
        let text = fields.map(|f| f.read(cx).value().to_string());
        (text.into(), self.secure, self.http_only, self.same_site)
    }
}

// The form input a core refusal names, when it names one of them.
fn field_id(field: &str) -> Option<&'static str> {
    Some(match field {
        "domain" => "jar-form-domain",
        "path" => "jar-form-path",
        "name" => "jar-form-name",
        "value" => "jar-form-value",
        "expires" => "jar-form-expires",
        _ => return None,
    })
}

/// True when `query` is empty or a case-insensitive substring of `domain`; no trimming.
pub fn domain_matches(domain: &str, query: &str) -> bool {
    domain.to_lowercase().contains(&query.to_lowercase())
}

/// When a cookie expires, relative to `now`: "Session" for one that ends with the session,
/// "Expired", or "N min|h|d left".
pub fn expiry_label(expires: Option<SystemTime>, now: SystemTime) -> String {
    let Some(at) = expires else {
        return "Session".into();
    };
    let secs = match at.duration_since(now) {
        Ok(left) if !left.is_zero() => left.as_secs(),
        _ => return "Expired".into(),
    };
    // Each unit is floored, but anything still live shows at least one minute.
    match secs {
        s if s < 3600 => format!("{} min left", (s / 60).max(1)),
        s if s < 86_400 => format!("{} h left", s / 3600),
        s => format!("{} d left", s / 86_400),
    }
}

// "1 cookie" or "N cookies".
fn cookie_count(n: usize) -> String {
    if n == 1 {
        "1 cookie".into()
    } else {
        format!("{n} cookies")
    }
}

/// A just-deleted cookie, drawn in its old slot with an Undo until the next change.
struct DeletedCookie {
    cookie: CookieInfo,
    // Why an Undo left it out, once one has; the Undo button is gone then.
    note: Option<&'static str>,
}

/// The dialog body: a snapshot of the shared jar, relisted after every action.
pub struct CookieJarView {
    cookies: Vec<CookieInfo>,
    available: bool,
    persistence: Option<Persistence>,
    form: Option<CookieForm>,
    load_poll: Option<Task<()>>,
    search: Entity<InputState>,
    query: String,
    /// Cookies whose value is shown, keyed (domain, path, name) so it survives relisting.
    revealed: BTreeSet<(String, String, String)>,
    // The last single delete holds its row's place, so the list never shifts under the
    // pointer and a second click lands on nothing.
    deleted: Option<DeletedCookie>,
    /// Scrolls the list under the fixed Add and search, or the form standing in for it.
    scroll: ScrollHandle,
    // Where the list was scrolled when the form opened; the short form caps the shared
    // offset, so closing the form puts it back.
    list_offset: Point<Pixels>,
    _subscriptions: Vec<Subscription>,
}

impl CookieJarView {
    /// Lists the shared jar, with an empty domain search.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search by domain"));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, input, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    this.query = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            // A send or another view changing the jar relists it here too.
            cx.observe_global::<JarChanged>(|this, cx| this.refresh(cx)),
        ];
        let mut view = CookieJarView {
            cookies: Vec::new(),
            available: false,
            persistence: None,
            form: None,
            load_poll: None,
            search,
            query: String::new(),
            revealed: BTreeSet::new(),
            deleted: None,
            scroll: ScrollHandle::new(),
            list_offset: Point::default(),
            _subscriptions: subscriptions,
        };
        view.refresh(cx);
        view
    }

    /// True when an executor exists and its jar is not `NotLoaded`.
    pub fn editable(&self) -> bool {
        self.available && !matches!(self.persistence, None | Some(Persistence::NotLoaded))
    }

    /// "Loading saved cookies", "Cookies are saved encrypted." or
    /// "Cookies are kept for this session only: <reason>"; empty without an executor.
    pub fn footer(&self) -> String {
        match &self.persistence {
            None => String::new(),
            Some(Persistence::NotLoaded) => "Loading saved cookies".into(),
            Some(Persistence::Encrypted) => "Cookies are saved encrypted.".into(),
            Some(Persistence::MemoryOnly { reason }) => {
                format!("Cookies are kept for this session only: {reason}")
            }
            Some(_) => String::new(),
        }
    }

    /// Opens the form empty (path "/"), or on the listed cookie at `ix` with domain, path and
    /// name locked. A no-op while not `editable`.
    pub fn open_form(&mut self, edit: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.deleted = None;
        let editing = match edit {
            Some(ix) => match self.cookies.get(ix) {
                Some(c) => Some(c.clone()),
                None => return,
            },
            None => None,
        };
        let text = |c: Option<&CookieInfo>, f: fn(&CookieInfo) -> String, default: &str| {
            c.map(f).unwrap_or_else(|| default.to_owned())
        };
        let c = editing.as_ref();
        let mut input =
            |value: String| cx.new(|cx| InputState::new(window, cx).default_value(value));
        let expires = c.and_then(|c| c.expires).map(expires_text);
        let domain = input(text(c, |c| c.domain.clone(), ""));
        let path = input(text(c, |c| c.path.clone(), "/"));
        let name = input(text(c, |c| c.name.clone(), ""));
        let value = input(text(c, |c| c.value.clone(), ""));
        let expires = input(expires.unwrap_or_default());
        // The form takes focus at its first editable field; an edit locks Domain, Path and Name.
        let first = if c.is_some() { &value } else { &domain };
        first.read(cx).focus_handle(cx).focus(window, cx);
        let enter = [&domain, &path, &name, &value, &expires]
            .into_iter()
            .map(|field| {
                cx.subscribe_in(field, window, |this, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::PressEnter { .. }) {
                        this.submit_form(window, cx);
                    }
                })
            })
            .collect();
        let hidden =
            [&domain, &path, &name, &value, &expires].map(|field| hidden_tokens::watch(field, cx));
        let mut form = CookieForm {
            opened: Default::default(),
            domain,
            path,
            name,
            value,
            expires,
            secure: c.is_some_and(|c| c.secure),
            http_only: c.is_some_and(|c| c.http_only),
            same_site: c.and_then(|c| c.same_site),
            error: None,
            field_errors: Vec::new(),
            loose_errors: Vec::new(),
            _enter: enter,
            _hidden: hidden,
            editing,
        };
        form.opened = form.state(cx);
        if self.form.is_none() {
            self.list_offset = self.scroll.offset();
        }
        self.form = Some(form);
        cx.notify();
    }

    /// Whether the open form holds anything typed or toggled since it opened.
    pub fn form_edited(&self, cx: &App) -> bool {
        self.form.as_ref().is_some_and(|f| f.state(cx) != f.opened)
    }

    /// The form's input for `field`, `None` while the form is closed.
    pub fn form_input(&self, field: CookieField) -> Option<Entity<InputState>> {
        let form = self.form.as_ref()?;
        Some(
            match field {
                CookieField::Domain => &form.domain,
                CookieField::Path => &form.path,
                CookieField::Name => &form.name,
                CookieField::Value => &form.value,
                CookieField::Expires => &form.expires,
            }
            .clone(),
        )
    }

    /// The form's SameSite choice, `None` while the form is closed.
    pub fn form_same_site(&self) -> Option<Option<SameSite>> {
        self.form.as_ref().map(|f| f.same_site)
    }

    /// The form's last refusal, `None` while it is closed or has none.
    pub fn form_error(&self) -> Option<&str> {
        self.form.as_ref()?.error.as_deref()
    }

    /// The dialog's title: "Add cookie" or "Edit cookie" while the form is open, else "Cookies".
    pub fn title(&self) -> &'static str {
        match &self.form {
            None => "Cookies",
            Some(f) if f.editing.is_some() => "Edit cookie",
            Some(_) => "Add cookie",
        }
    }

    /// Validates and inserts; on success closes the form, relists, saves in the background
    /// and moves focus to the search field, so Escape still reaches the dialog.
    pub fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.editable() {
            return false;
        }
        let (Some(form), Some(exec)) = (self.form.as_mut(), shared(cx)) else {
            return false;
        };
        let read = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let value = read(&form.value);
        // Every problem is collected so each bad field is marked at once: the form's own
        // expiry check and then the jar's field checks. An empty value is a valid cookie.
        let mut problems: Vec<(Option<&'static str>, String)> = Vec::new();
        let expires = match parse_expires(&read(&form.expires), SystemTime::now()) {
            Ok(expires) => expires,
            Err(e) => {
                problems.push((Some("jar-form-expires"), e));
                None
            }
        };
        // An edit keeps the listed identity and host_only; a new cookie takes them from the
        // typed fields, a leading dot making it domain-wide.
        let mut c = form.editing.clone().unwrap_or_else(|| {
            let mut c = CookieInfo::new(read(&form.domain).trim(), read(&form.name).trim(), "");
            c.path = read(&form.path).trim().to_owned();
            c
        });
        c.value = value;
        c.expires = expires;
        c.secure = form.secure;
        c.http_only = form.http_only;
        c.same_site = form.same_site;
        for e in CookieJar::check(&c) {
            let field = match &e {
                CookieError::Invalid { field, .. } => field_id(field),
                _ => None,
            };
            // The expiry check above already spoke for its field. A blank field asks for
            // what is missing rather than quoting the rule it broke.
            let message = match field {
                Some("jar-form-domain") if c.domain.is_empty() => "Enter a domain".to_owned(),
                Some("jar-form-name") if c.name.is_empty() => "Enter a name".to_owned(),
                _ => e.to_string(),
            };
            if !problems.iter().any(|(f, _)| f.is_some() && *f == field) {
                problems.push((field, message));
            }
        }
        if problems.is_empty()
            && let Err(e) = exec.cookies().insert(c)
        {
            let field = match &e {
                CookieError::Invalid { field, .. } => field_id(field),
                _ => None,
            };
            problems.push((field, e.to_string()));
        }
        if !problems.is_empty() {
            // Core's messages start lowercase; each line is an alert of its own.
            let problems: Vec<_> = problems
                .into_iter()
                .map(|(f, m)| (f, failure_text(&m)))
                .collect();
            let messages: Vec<_> = problems.iter().map(|(_, m)| m.as_str()).collect();
            form.error = Some(messages.join("\n"));
            form.field_errors = problems
                .iter()
                .filter_map(|(f, m)| f.map(|f| (f, m.clone())))
                .collect();
            form.loose_errors = problems
                .into_iter()
                .filter_map(|(f, m)| f.is_none().then_some(m))
                .collect();
            cx.notify();
            return false;
        }
        self.close_form();
        self.search.read(cx).focus_handle(cx).focus(window, cx);
        self.changed(cx);
        true
    }

    /// Closes the form without inserting anything.
    pub fn cancel_form(&mut self, cx: &mut Context<Self>) {
        self.close_form();
        cx.notify();
    }

    // Drops the form and returns the list to where it was scrolled when the form opened.
    fn close_form(&mut self) {
        if self.form.take().is_some() {
            self.scroll.set_offset(self.list_offset);
        }
    }

    /// The listed cookies, in the jar's domain, path and name order.
    pub fn cookies(&self) -> &[CookieInfo] {
        &self.cookies
    }

    /// Puts `query` in the domain search, listing only the domains that contain it.
    pub fn search_for(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |s, cx| s.set_value(query.to_owned(), window, cx));
        self.query = query.to_owned();
        cx.notify();
    }

    /// Indices into `cookies()` whose domain matches the search, in list order.
    pub fn shown(&self) -> Vec<usize> {
        (0..self.cookies.len())
            .filter(|&ix| domain_matches(&self.cookies[ix].domain, &self.query))
            .collect()
    }

    /// Deletes the listed cookie at `ix` from the jar, leaving an Undo in its place that
    /// names it but never shows its value. A no-op while not `editable`.
    pub fn delete(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        if let (Some(c), Some(exec)) = (self.cookies.get(ix).cloned(), shared(cx))
            && exec.cookies().delete(&c.domain, &c.path, &c.name)
        {
            // A restored cookie comes back masked.
            self.revealed
                .remove(&(c.domain.clone(), c.path.clone(), c.name.clone()));
            self.deleted = Some(DeletedCookie {
                cookie: c,
                note: None,
            });
        }
        self.changed(cx);
    }

    /// Puts the last deleted cookie back. When it has expired since, or a newer cookie took
    /// its domain, path and name, it stays out and its slot says why.
    pub fn undo_delete(&mut self, cx: &mut Context<Self>) {
        let (Some(d), Some(exec)) = (self.deleted.as_mut(), shared(cx)) else {
            return;
        };
        if exec.cookies().restore(&d.cookie) {
            self.deleted = None;
            self.changed(cx);
            return;
        }
        let expired = d.cookie.expires.is_some_and(|at| at <= SystemTime::now());
        d.note = Some(if expired {
            "has expired, so it was not restored"
        } else {
            "was set again meanwhile, so the newer one was kept"
        });
        cx.notify();
    }

    /// Deletes every cookie stored under `domain`. A no-op while not `editable`.
    pub fn delete_domain(&mut self, domain: &str, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        if let Some(exec) = shared(cx) {
            exec.cookies().delete_domain(domain);
        }
        self.deleted = None;
        self.changed(cx);
    }

    /// Deletes every cookie. A no-op while not `editable`.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        if let Some(exec) = shared(cx) {
            exec.cookies().clear();
        }
        self.deleted = None;
        self.changed(cx);
    }

    /// Deletes every cookie whose domain the search shows; with no search, clears the
    /// jar. A no-op while not `editable`.
    pub fn clear_shown(&mut self, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            return self.clear(cx);
        }
        if !self.editable() {
            return;
        }
        let mut domains: Vec<String> = self
            .shown()
            .into_iter()
            .map(|ix| self.cookies[ix].domain.clone())
            .collect();
        domains.dedup();
        if let Some(exec) = shared(cx) {
            for domain in &domains {
                exec.cookies().delete_domain(domain);
            }
        }
        self.deleted = None;
        self.changed(cx);
    }

    /// Asks before deleting every cookie under `domain`, naming it and how many go.
    pub fn ask_delete_domain(
        &mut self,
        domain: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let n = self.cookies.iter().filter(|c| c.domain == domain).count();
        let title = format!("Delete {} for {domain}?", cookie_count(n));
        self.confirm_then(title, move |v, cx| v.delete_domain(&domain, cx), window, cx);
    }

    /// Asks before [`Self::clear_shown`], naming how many go and, under a search, the search.
    pub fn ask_clear_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = match (self.query.as_str(), self.cookies.len()) {
            ("", 1) => "Delete 1 cookie?".to_owned(),
            ("", n) => format!("Delete all {n} cookies?"),
            (query, _) => {
                let n = self.shown().len();
                format!("Delete {} matching \"{query}\"?", cookie_count(n))
            }
        };
        self.confirm_then(title, |v, cx| v.clear_shown(cx), window, cx);
    }

    // The delete prompt over the jar; only its Delete answer runs `then`. A no-op while not
    // `editable`, so a locked jar never asks.
    fn confirm_then(
        &mut self,
        title: String,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.editable() {
            return;
        }
        let answer = crate::confirm::ask(crate::confirm::delete_ask(title, None), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.recv().await == Ok(1) {
                this.update(cx, then).ok();
            }
        })
        .detach();
    }

    /// Relists the jar and its persistence; while it loads, keeps one poll relisting it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let exec = shared(cx);
        self.available = exec.is_some();
        self.persistence = exec.as_ref().map(|e| e.cookies().persistence());
        self.cookies = exec.map(|e| e.cookies().list()).unwrap_or_default();
        // A cookie that came back by any route needs no Undo slot.
        let back = |d: &DeletedCookie| {
            let k = identity(&d.cookie);
            self.cookies.iter().any(|c| identity(c) == k)
        };
        if self.deleted.as_ref().is_some_and(back) {
            self.deleted = None;
        }
        if self.persistence != Some(Persistence::NotLoaded) {
            self.load_poll = None;
        } else if self.load_poll.is_none() {
            self.load_poll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOAD_POLL).await;
                    // Once loading ends, refresh drops this task's handle and the loop exits.
                    let loading = this.update(cx, |v, cx| {
                        v.refresh(cx);
                        v.persistence == Some(Persistence::NotLoaded)
                    });
                    if !matches!(loading, Ok(true)) {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    // After an edit: relist, then write the jar off the UI thread.
    fn changed(&mut self, cx: &mut Context<Self>) {
        jar_changed(cx);
        self.refresh(cx);
        if let Some(exec) = shared(cx) {
            cx.background_spawn(async move { save_cookies(exec.cookies()) })
                .detach();
        }
    }

    // The deleted cookie's slot: its name and path, never its value, with Undo where its
    // value sat, so a second click on the old Delete hits nothing.
    fn deleted_row(&self, d: &DeletedCookie, cx: &mut Context<Self>) -> Div {
        let name = d.cookie.name.clone();
        let status = d.note.unwrap_or("deleted");
        let label: SharedString = match d.note {
            None => format!("Deleted cookie \"{name}\""),
            Some(note) => format!("Cookie \"{name}\" {note}"),
        }
        .into();
        let muted = cx.theme().muted_foreground;
        h_flex().gap_2().child(
            v_flex()
                .id("jar-deleted")
                .test_support()
                .aria_label(label)
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(JAR_NAME_WIDTH).flex_none().truncate().child(name))
                        .child(div().min_w_0().truncate().text_color(muted).child(status))
                        .when(d.note.is_none(), |line| {
                            line.child(
                                Button::new("jar-undo-delete")
                                    .solid_ring(cx)
                                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                                    .label("Undo")
                                    .on_click(cx.listener(|this, _, _, cx| this.undo_delete(cx))),
                            )
                        }),
                )
                .child(
                    div()
                        .text_color(muted)
                        .truncate()
                        .child(format!("Path {}", d.cookie.path)),
                ),
        )
    }

    fn cookie_row(
        &self,
        ix: usize,
        c: &CookieInfo,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Div {
        // Each flag's words, and for Secure and HttpOnly the id and plain-words tooltip.
        type Flag = (String, Option<(&'static str, &'static str)>);
        let mut flags: Vec<Flag> = [
            (
                c.secure,
                SECURE_LABEL,
                Some(("jar-flag-secure", SECURE_TIP)),
            ),
            (
                c.http_only,
                HTTP_ONLY_LABEL,
                Some(("jar-flag-http-only", HTTP_ONLY_TIP)),
            ),
            (c.host_only, "This host only", None),
        ]
        .into_iter()
        .filter(|(on, ..)| *on)
        .map(|(_, label, tip)| (label.to_owned(), tip))
        .collect();
        // A cookie that set no SameSite shows nothing, rather than guessing a browser default.
        flags.extend(
            c.same_site
                .map(|s| (format!("Same site: {}", s.as_str()), None)),
        );
        // The value stays masked until its eye is clicked; the edit form shows the real one.
        let key = (c.domain.clone(), c.path.clone(), c.name.clone());
        let revealed = self.revealed.contains(&key);
        let shown: SharedString = if c.value.is_empty() {
            SharedString::default()
        } else if revealed {
            c.value.clone().into()
        } else {
            NAME_MASK.into()
        };
        let eye = (!c.value.is_empty()).then(|| {
            let (id, icon, words) = if revealed {
                ("jar-hide", IconName::EyeOff, "Hide value")
            } else {
                ("jar-reveal", IconName::Eye, "Show value")
            };
            // Each jar button takes Enter as its own press, not the dialog's Confirm.
            let button = ui::swap_icon_button(("jar-eye", ix), (id, ix), icon, words, cx)
                .key_context(ui::DIALOG_FOOTER_CONTEXT)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.revealed.remove(&key) {
                        this.revealed.insert(key.clone());
                    }
                    cx.notify();
                }));
            action_slot(button, ActionShow::Always)
        });
        // The second line's values carry their meaning in words, so "/" reads as a path.
        let path: SharedString = format!("Path {}", c.path).into();
        let expiry: SharedString = expiry_label(c.expires, now).into();
        // Fixed widths for the name, path and expiry keep each row's value and flags at the
        // same x as every other row's, whatever the text; long text is cut short.
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_2()
            .child(
                v_flex()
                    .id(("jar-cookie", ix))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(JAR_NAME_WIDTH)
                                    .flex_none()
                                    .truncate()
                                    .child(c.name.clone()),
                            )
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .id(("jar-value", ix))
                                            .test_support()
                                            .aria_label(shown.clone())
                                            .min_w_0()
                                            .truncate()
                                            .child(shown),
                                    )
                                    .children(eye),
                            ),
                    )
                    // Wrapped flags grow downwards; path and expiry stay on their first line.
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .text_color(muted)
                            .child(
                                div()
                                    .id(("jar-path", ix))
                                    .test_support()
                                    .w(JAR_PATH_WIDTH)
                                    .flex_none()
                                    .truncate()
                                    .aria_label(path.clone())
                                    .child(path),
                            )
                            .child(
                                div()
                                    .id(("jar-expiry", ix))
                                    .test_support()
                                    .w(JAR_EXPIRY_WIDTH)
                                    .flex_none()
                                    .aria_label(expiry.clone())
                                    .child(expiry),
                            )
                            .child({
                                let words: Vec<&str> = flags.iter().map(|f| f.0.as_str()).collect();
                                let words: SharedString = words.join(", ").into();
                                let last = flags.len().saturating_sub(1);
                                h_flex()
                                    .id(("jar-flags", ix))
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .flex_wrap()
                                    .gap_x_1()
                                    .aria_label(words)
                                    .children(flags.into_iter().enumerate().map(
                                        |(i, (word, tip))| {
                                            let text =
                                                if i < last { format!("{word},") } else { word };
                                            match tip {
                                                Some((id, tip)) => div()
                                                    .id((id, ix))
                                                    .test_support()
                                                    .tooltip(ui::text_tooltip("jar-flag-tip", tip))
                                                    .child(text)
                                                    .into_any_element(),
                                                None => div().child(text).into_any_element(),
                                            }
                                        },
                                    ))
                            }),
                    ),
            )
            .child(
                Button::new(("jar-edit", ix))
                    .solid_ring(cx)
                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                    .label("Edit")
                    .lock(!self.editable(), cx)
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_form(Some(ix), window, cx)
                        }),
                    ),
            )
            .child(
                Button::new(("jar-delete", ix))
                    .solid_ring(cx)
                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                    .label("Delete")
                    .lock(!self.editable(), cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.delete(ix, cx))),
            )
    }

    fn form_view(
        &self,
        form: &CookieForm,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // An edit keeps the cookie's identity, so its domain, path and name are locked. The
        // element sets the state's read-only flag on each render.
        let locked = form.editing.is_some();
        let danger = cx.theme().danger;
        // A refused field's message sits right under its input, in the control column.
        let field = |id: &'static str, label: &'static str, input: &Entity<InputState>, lock| {
            let error = form
                .field_errors
                .iter()
                .find(|(f, _)| *f == id)
                .map(|(_, m)| SharedString::from(m.clone()));
            let control = ui::invalid_input(
                ui::lock_input(Input::new(input), input, lock, window, cx)
                    .hidden_tokens()
                    .id(id)
                    .w_full()
                    .bg(ui::field_fill(lock, cx)),
                div().w_full(),
                input,
                error.is_some(),
                (
                    SharedString::from(format!("{id}-danger-ring")).into(),
                    SharedString::from(format!("{id}-invalid-icon")).into(),
                ),
                window,
                cx,
            );
            ui::form_row(
                format!("{id}-row"),
                label,
                v_flex()
                    .w_full()
                    .child(control)
                    .when_some(error, |c, error| {
                        c.child(
                            div()
                                .id(SharedString::from(format!("{id}-error")))
                                .test_support()
                                .aria_label(error.clone())
                                .text_size(TEXT_SMALL)
                                .text_color(danger)
                                .child(error),
                        )
                    }),
            )
            .label_width(SHORT_FORM_LABEL_WIDTH)
        };
        let hint: SharedString = format!(
            "Leave Expires blank for a session cookie, or enter a local date and time like \
             {EXPIRES_EXAMPLE} (UTC{}).",
            jiff::ZonedDateTime::now().strftime("%:z")
        )
        .into();
        v_flex()
            .id("jar-form")
            .test_support()
            .gap(SPACE_2)
            .child(field("jar-form-domain", "Domain", &form.domain, locked))
            .child(field("jar-form-path", "Path", &form.path, locked))
            .child(field("jar-form-name", "Name", &form.name, locked))
            .child(field("jar-form-value", "Value", &form.value, false))
            .child(field("jar-form-expires", "Expires", &form.expires, false))
            .child(
                div()
                    .id("jar-form-expires-hint")
                    .test_support()
                    .aria_label(hint.clone())
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
            .child(same_site_row(form.same_site, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        ui::checkbox("jar-form-secure", form.secure)
                            .label(SECURE_LABEL)
                            .tooltip(SECURE_TIP)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                if let Some(f) = this.form.as_mut() {
                                    f.secure = *on;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::checkbox("jar-form-http-only", form.http_only)
                            .label(HTTP_ONLY_LABEL)
                            .tooltip(HTTP_ONLY_TIP)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                if let Some(f) = this.form.as_mut() {
                                    f.http_only = *on;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(!form.loose_errors.is_empty(), |el| {
                el.child(
                    v_flex()
                        .id("jar-form-error")
                        .test_support()
                        .text_color(danger)
                        .children(
                            form.loose_errors
                                .iter()
                                .map(|line| div().child(line.clone())),
                        ),
                )
            })
            .child(
                h_flex()
                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("jar-form-cancel")
                            .solid_ring(cx)
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_form(cx))),
                    )
                    .child(
                        Button::new("jar-form-save")
                            .solid_ring(cx)
                            .label("Save")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_form(window, cx);
                            })),
                    ),
            )
    }
}

impl Render for CookieJarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex().id("cookie-jar").gap_2().test_support();
        if !self.available {
            return root.child(
                div()
                    .id("jar-unavailable")
                    .test_support()
                    .child("No request executor is available."),
            );
        }
        // The body fits the room above the status bar, so a full jar never lifts the dialog
        // over the title bar; Add and the search stay put while the list scrolls under them.
        let root = root.max_h(crate::dialog_frame::titled_body_room(window).max(px(0.)));
        // While a cookie is added or edited, the dialog shows only the form, so Save and
        // Cancel end the dialog instead of sitting above the list.
        if let Some(form) = &self.form {
            let form = self.form_view(form, window, cx);
            return root.child(self.scrolled(form));
        }
        let root = root
            .child(
                h_flex().child(
                    Button::new("jar-add")
                        .solid_ring(cx)
                        .key_context(ui::DIALOG_FOOTER_CONTEXT)
                        .label("Add cookie")
                        .lock(!self.editable(), cx)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                        ),
                ),
            )
            .child(
                div().pr(SCROLLBAR_GUTTER).child(ui::padded_input(
                    Input::new(&self.search)
                        .id("jar-search")
                        .w_full()
                        .bg(ui::field_fill(false, cx)),
                    &self.search,
                )),
            );
        let mut list = v_flex().gap_2();
        let shown = self.shown();
        // The deleted cookie keeps its sorted slot while the search would show its domain.
        let deleted =
            (self.deleted.as_ref()).filter(|d| domain_matches(&d.cookie.domain, &self.query));
        if self.cookies.is_empty() && deleted.is_none() {
            // The empty note stands apart from the search above and the footer below.
            list = list.child(
                div()
                    .id("jar-empty")
                    .test_support()
                    .my(SPACE_3)
                    .text_color(cx.theme().muted_foreground)
                    .child("No cookies."),
            );
        } else {
            if shown.is_empty() && deleted.is_none() {
                list = list.child(
                    div()
                        .id("jar-no-match")
                        .test_support()
                        .child("No cookies match."),
                );
            }
            let now = SystemTime::now();
            // Rows arrive sorted by domain, so each domain heading starts where the domain
            // changes from the previous shown row; rows keep their index into the full list.
            let mut domains = 0usize;
            let mut previous: Option<&str> = None;
            let any_shown = !shown.is_empty();
            let slot = deleted.map(|d| {
                let k = identity(&d.cookie);
                shown
                    .iter()
                    .position(|&ix| identity(&self.cookies[ix]) > k)
                    .unwrap_or(shown.len())
            });
            let mut rows: Vec<Option<usize>> = shown.into_iter().map(Some).collect();
            if let Some(at) = slot {
                rows.insert(at, None);
            }
            for row in rows {
                let c = match row {
                    Some(ix) => &self.cookies[ix],
                    None => match deleted {
                        Some(d) => &d.cookie,
                        None => continue,
                    },
                };
                if previous != Some(c.domain.as_str()) {
                    let domain = c.domain.clone();
                    list = list.child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .id(("jar-domain", domains))
                                    .test_support()
                                    .flex_1()
                                    .child(domain.clone()),
                            )
                            .child(
                                Button::new(("jar-domain-delete", domains))
                                    .solid_ring(cx)
                                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                                    .label("Delete domain")
                                    .lock(!self.editable(), cx)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ask_delete_domain(domain.clone(), window, cx)
                                    })),
                            ),
                    );
                    domains += 1;
                }
                previous = Some(c.domain.as_str());
                let el = match (row, deleted) {
                    (Some(ix), _) => self.cookie_row(ix, c, now, cx),
                    (None, Some(d)) => self.deleted_row(d, cx),
                    (None, None) => continue,
                };
                list = list.child(el);
            }
            // Under a search the button only reaches what the list shows, so hidden
            // domains survive; with nothing shown there is nothing to offer.
            if any_shown {
                let label = if self.query.is_empty() {
                    "Clear all"
                } else {
                    "Clear shown"
                };
                list = list.child(
                    Button::new("jar-clear")
                        .solid_ring(cx)
                        .key_context(ui::DIALOG_FOOTER_CONTEXT)
                        .label(label)
                        .lock(!self.editable(), cx)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.ask_clear_shown(window, cx)),
                        ),
                );
            }
        }
        let list = list.child(
            div()
                .id("jar-footer")
                .test_support()
                .text_color(cx.theme().muted_foreground)
                .child(self.footer()),
        );
        root.child(self.scrolled(list))
    }
}

impl CookieJarView {
    // The list or form in a box that takes what room the body has left and scrolls itself,
    // its bar in a gutter clear of the row buttons.
    fn scrolled(&self, content: impl IntoElement) -> Div {
        v_flex()
            .relative()
            .min_h_0()
            .child(
                div()
                    .id("cookie-jar-scroll")
                    .test_support()
                    .min_h_0()
                    .pr(SCROLLBAR_GUTTER)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .vertical_scrollbar(&self.scroll)
    }
}

/// The dialog search that lists every cookie `domains` holds, the domains of the cookies
/// sent to `host`; `host` itself when there are none.
pub fn host_search(host: &str, domains: &[&str]) -> String {
    // Each domain sent to the host is a suffix of it, so the shortest is in every other one.
    domains
        .iter()
        .map(|d| d.trim_start_matches('.'))
        .min_by_key(|d| d.len())
        .unwrap_or(host)
        .to_owned()
}

/// Opens the "Cookies" dialog over `window`, listing the shared jar, and returns its body.
pub fn open_cookie_jar(window: &mut Window, cx: &mut App) -> Entity<CookieJarView> {
    let view = cx.new(|cx| CookieJarView::new(window, cx));
    let guard = crate::dialog_guard::guarded(form_guard(&view), window, cx);
    let body = view.clone();
    let opened = guard.clone();
    crate::ui::open_dialog(window, cx, move |d, window, cx| {
        // Enter never closes the jar: a form field saves its cookie, and nothing else is lost.
        let title = body.read(cx).title();
        ui::with_close(
            guard.apply(crate::dialog_frame::place(d, window)),
            div()
                .id("jar-title")
                .test_support()
                .aria_label(title)
                .child(title),
        )
        .on_ok(|_, _, _| false)
        .child(body.clone())
    });
    opened.opened(window, cx);
    view
}

// Closing with a typed form asks first: Save submits it (a refusal keeps the jar open with
// the marked fields), Don't save drops it.
fn form_guard(view: &Entity<CookieJarView>) -> crate::dialog_guard::Guard {
    use crate::dialog_guard::{Guard, settled};
    let (dirty, save, discard) = (view.downgrade(), view.downgrade(), view.downgrade());
    Guard::new(
        move |cx| dirty.upgrade().is_some_and(|v| v.read(cx).form_edited(cx)),
        |_| "Save this cookie?".into(),
        move |window, cx| {
            let saved = save
                .upgrade()
                .is_some_and(|v| v.update(cx, |v, cx| v.submit_form(window, cx)));
            settled(if saved { Ok(()) } else { Err("refused".into()) })
        },
        move |_, cx| {
            if let Some(v) = discard.upgrade() {
                v.update(cx, |v, cx| v.cancel_form(cx));
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::{expires_text, local_minutes};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const TZ_CHILD: &str = "APINATA_COOKIE_JAR_TZ_CHILD";
    const THIS_TEST: &str = "cookie_jar::tests::expiry_text_follows_the_zone_across_dst";

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn in_berlin() {
        // The skipped spring hour names no instant; the repeated autumn hour reads as its
        // summer-time instant, so the standard-time one keeps its offset in the text.
        assert_eq!(local_minutes("2030-03-31 02:30"), None);
        assert_eq!(local_minutes("2030-10-27 02:30"), Some(at(1_919_291_400)));
        assert_eq!(expires_text(at(1_919_291_400)), "2030-10-27 02:30");
        assert_eq!(expires_text(at(1_919_295_000)), "2030-10-27T02:30:00+01:00");
        assert_eq!(expires_text(at(1_893_553_440)), "2030-01-02 04:04");
        assert_eq!(expires_text(at(1_893_553_445)), "2030-01-02T04:04:05+01:00");
        let fraction = at(1_893_553_445) + Duration::from_millis(500);
        assert_eq!(expires_text(fraction), "2030-01-02T04:04:05+01:00");
    }

    fn in_utc() {
        assert_eq!(expires_text(at(1_893_553_440)), "2030-01-02 03:04");
        assert_eq!(expires_text(at(1_893_553_445)), "2030-01-02T03:04:05+00:00");
    }

    // Each zone runs in a child process, so the shared test process keeps its own.
    #[test]
    fn expiry_text_follows_the_zone_across_dst() {
        match std::env::var(TZ_CHILD).as_deref() {
            Ok("Europe/Berlin") => return in_berlin(),
            Ok("UTC") => return in_utc(),
            _ => {}
        }
        for zone in ["Europe/Berlin", "UTC"] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", THIS_TEST, "--test-threads=1"])
                .env(TZ_CHILD, zone)
                .env("TZ", zone)
                .output()
                .expect("the test binary re-runs");
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{zone}: {out}"
            );
        }
    }
}
