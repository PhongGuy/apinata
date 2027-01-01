//! The preferences dialog: edits the user's settings in place. Theme, orientation, zoom and
//! the response font size apply at once; the network settings apply from the next send. The
//! global proxy password goes to the secret store, never to the settings file.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::PushToast as _;
use crate::ui::SolidRing as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::select::{SearchableVec, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, Theme, ThemeMode, ThemeStyled as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClickEvent, Div, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    PathPromptOptions, Pixels, Result, Role, ScrollHandle, SharedString, Subscription,
    TestSupportExt, Window, actions, div, linear_color_stop, linear_gradient, point, px, relative,
};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use apinata_core::SecretStore;

use crate::app::{AppState, VolatileSecrets};
use crate::dialog_frame;
use crate::executor::{parse_pac, proxy_password_key};
use crate::focus_mode;
use crate::font_prefs::{self, FontRole, FontSelect};
use crate::keyboard_prefs::KeyboardPrefs;
use crate::keymap::{ResetZoom, ZoomIn, ZoomOut};
use crate::persisted::Persisted;
use crate::prefs_section::{Cover, Landing, PrefsSection, RowText, Shown};
use crate::settings::{
    Density, EditorKeymap, HttpVersionPref, LinuxTitleBar, Orientation, ProxyMode, ProxyPrefs,
    REQUEST_TIMEOUT_SECS, RunScripts, SCRIPT_TIMEOUT_SECS, Settings, ThemeChoice,
};
use crate::style::{
    FOCUS_RING_ROOM, FORM_INPUT_WIDTH, PREFS_DIALOG_CHROME, PREFS_DIALOG_HEIGHT,
    PREFS_DIALOG_WIDTH, PREFS_NAV_ICON, PREFS_NAV_ROW_HEIGHT, PREFS_NAV_WIDTH,
    PREFS_ONE_COLUMN_BELOW, PREFS_SEARCH_HINT_ROOM, PREFS_SHORT_ROOM, SCROLL_FADE_HEIGHT,
    SCROLLBAR_GUTTER, SELECT_MAX_WIDTH, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, TEXT_SMALL,
    TEXT_TITLE, TEXT_UI, at_zoom, resolve,
};
use crate::theme;
use crate::ui;
use crate::updates::{Updates, UpdatesEvent, report_text};
use crate::zoom::{self, ZoomStep, ZoomTarget};

actions!(
    apinata,
    [
        /// Opens the preferences dialog.
        OpenPreferences,
        /// Focuses the Preferences search box.
        FocusPreferencesSearch,
        /// Empties the Preferences search box, or closes the dialog when it is already empty.
        ClearPreferencesSearch
    ]
);

/// The key context on the dialog body, so its keys reach it past the kit's dialog host.
pub const KEY_CONTEXT: &str = "Preferences";

const MB: u64 = 1024 * 1024;
/// The page the dialog opens at.
const FIRST_PAGE: &str = "prefs-general";
/// The theme choices with the names the app shows for them.
pub(crate) const THEMES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::System, "System"),
    (ThemeChoice::Light, "Light"),
    (ThemeChoice::Dark, "Dark"),
];
const TITLE_BARS: [(LinuxTitleBar, &str); 2] = [
    (LinuxTitleBar::Client, "Integrated"),
    (LinuxTitleBar::System, "System"),
];
const RUN_SCRIPTS: [(RunScripts, &str); 2] = [
    (RunScripts::Ask, "Ask for each collection"),
    (RunScripts::Never, "Never"),
];
const PROXY_MODES: [(ProxyMode, &str); 4] = [
    (ProxyMode::Off, "Off"),
    (ProxyMode::System, "System"),
    (ProxyMode::Manual, "Manual"),
    (ProxyMode::Pac, "PAC"),
];
const HTTP_VERSIONS: [(HttpVersionPref, &str); 3] = [
    (HttpVersionPref::Http1Only, "HTTP/1.1"),
    (HttpVersionPref::Auto, "Auto"),
    (HttpVersionPref::Http2PriorKnowledge, "HTTP/2"),
];
const HTTP_VERSION_HINT: &str = "Keep HTTP/1.1 unless a server needs HTTP/2. Auto switches to \
    HTTP/2 when a secure (https) server supports it. HTTP/2 uses it for every request, even \
    without https, and fails on servers that do not support it.";
const STRIP_NAMES_NOTE: &str = "Show the icon strip to change this";
const DENSITY_NOTE: &str = "Row height in the sidebar, tabs and tables";
const PROXY_PROTOCOLS: [&str; 4] = ["http", "https", "socks4", "socks5"];

// The names of a control's choices, as the search reads them.
fn choice_names<T>(table: &[(T, &'static str)]) -> Rc<[SharedString]> {
    table.iter().map(|(_, name)| (*name).into()).collect()
}

/// A proxy setting that only one proxy mode shows: its row and the line that stands in for the
/// row in the other modes both read it.
#[derive(Clone, Copy)]
struct ProxySetting {
    id: &'static str,
    // What the line calls it.
    name: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    // The name of the button beside its field.
    button: Option<&'static str>,
    mode: ProxyMode,
}

const PROXY_PROTOCOL: ProxySetting = ProxySetting {
    choices: &PROXY_PROTOCOLS,
    ..manual("pref-proxy-protocol", "Protocol", "Protocol")
};
const PROXY_HOST: ProxySetting = manual("pref-proxy-host", "Host", "Host");
const PROXY_PORT: ProxySetting = manual("pref-proxy-port", "Port", "Port");
const PROXY_USERNAME: ProxySetting = manual("pref-proxy-username", "Username", "Username");
const PROXY_PASSWORD: ProxySetting = ProxySetting {
    button: Some("Forget"),
    ..manual("pref-proxy-password", "Password", "Password")
};
const PROXY_BYPASS: ProxySetting = manual(
    "pref-proxy-bypass",
    "Bypass",
    "Bypass (comma separated hosts)",
);
const PROXY_PAC: ProxySetting = ProxySetting {
    button: Some("Refetch"),
    mode: ProxyMode::Pac,
    ..manual("pref-proxy-pac", "PAC file", "PAC file (URL or path)")
};
const PROXY_SETTINGS: [ProxySetting; 7] = [
    PROXY_PROTOCOL,
    PROXY_HOST,
    PROXY_PORT,
    PROXY_USERNAME,
    PROXY_PASSWORD,
    PROXY_BYPASS,
    PROXY_PAC,
];

// A setting of the Manual mode without choices or a button.
const fn manual(id: &'static str, name: &'static str, label: &'static str) -> ProxySetting {
    ProxySetting {
        id,
        name,
        label,
        choices: &[],
        button: None,
        mode: ProxyMode::Manual,
    }
}

impl ProxySetting {
    fn text(self) -> RowText {
        let choices = self.choices.iter().copied().map(SharedString::from);
        RowText::new(self.label)
            .options(choices.collect::<Rc<[_]>>())
            .keywords(self.button)
    }

    // Its row says "proxy" too, since its label does not. The cover must not, or that word
    // alone would list every hidden setting.
    fn row_text(self) -> RowText {
        self.text().keywords(["proxy"])
    }

    fn cover(self) -> Cover {
        Cover {
            id: self.id,
            name: self.name,
            text: self.text(),
            when: match self.mode {
                ProxyMode::Pac => "Proxy is PAC",
                _ => "Proxy is Manual",
            },
        }
    }
}

const EDITOR_KEYMAPS: [(EditorKeymap, &str); 4] = [
    (EditorKeymap::Default, "Default"),
    (EditorKeymap::Vim, "Vim"),
    (EditorKeymap::Emacs, "Emacs"),
    (EditorKeymap::Sublime, "Sublime"),
];
const DENSITIES: [(Density, &str); 3] = [
    (Density::Compact, "Compact"),
    (Density::Default, "Default"),
    (Density::Comfortable, "Comfortable"),
];
const ORIENTATIONS: [(Orientation, &str); 2] = [
    (Orientation::Vertical, "Stacked"),
    (Orientation::Horizontal, "Side by side"),
];

// The proxy inputs; the password one starts blank since the store is never read here.
struct ProxyInputs {
    host: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    bypass: Entity<InputState>,
    pac: Entity<InputState>,
}

// A text field that commits on Enter, blur and dialog close; `id` is its input's element id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    Zoom,
    EditorFont,
    ResponseFont,
    BodyCap,
    HistoryLimit,
    ScriptTimeout,
    RequestTimeout,
    Host,
    Port,
    Username,
    Bypass,
    PacSource,
    CaFile,
}

const FIELDS: [Field; 13] = [
    Field::Zoom,
    Field::EditorFont,
    Field::ResponseFont,
    Field::BodyCap,
    Field::HistoryLimit,
    Field::ScriptTimeout,
    Field::RequestTimeout,
    Field::Host,
    Field::Port,
    Field::Username,
    Field::Bypass,
    Field::PacSource,
    Field::CaFile,
];

impl Field {
    fn id(self) -> &'static str {
        match self {
            Field::Zoom => "zoom",
            Field::EditorFont => "editor-font-size",
            Field::ResponseFont => "response-font-size",
            Field::BodyCap => "body-cap",
            Field::HistoryLimit => "history-limit",
            Field::ScriptTimeout => "script-timeout",
            Field::RequestTimeout => "request-timeout",
            Field::Host => "global-proxy-host",
            Field::Port => "global-proxy-port",
            Field::Username => "global-proxy-username",
            Field::Bypass => "global-proxy-bypass",
            Field::PacSource => "global-proxy-pac",
            Field::CaFile => "ca-file",
        }
    }

    // The unit drawn beside the field, for the fields that measure something.
    fn unit(self) -> Option<&'static str> {
        match self {
            Field::BodyCap => Some("MB"),
            Field::ScriptTimeout | Field::RequestTimeout => Some("s"),
            _ => None,
        }
    }

    // The short name a close warning gives the field.
    fn label(self) -> &'static str {
        match self {
            Field::Zoom => "Zoom",
            Field::EditorFont => "Editor font size",
            Field::ResponseFont => "Response font size",
            Field::BodyCap => "Largest response to keep",
            Field::HistoryLimit => "Responses kept per request",
            Field::ScriptTimeout => "Script time limit",
            Field::RequestTimeout => "Request timeout",
            Field::Host => "Host",
            Field::Port => "Port",
            Field::Username => "Username",
            Field::Bypass => "Bypass",
            Field::PacSource => "PAC file",
            Field::CaFile => "CA certificate file",
        }
    }
}

// How many frames may scroll to a revealed row. The first can still lay the rows out for
// another width, and they correct themselves in the next one.
const LANDING_FRAMES: u8 = 3;

// The row a link opened Preferences at, while its page is open.
struct Revealed {
    row: SharedString,
    // Held while the row is tinted; it ends the tint at the next key.
    tint: Option<Subscription>,
    // The frames left to scroll to the row; none once it has landed.
    frames: u8,
    // Where the last render's frame painted the row. Each render makes its own, so what an
    // older frame reports is told apart.
    spot: Rc<Cell<Option<Bounds<Pixels>>>>,
}

// Where the single column stands, told by a section rather than by an offset, which means
// another row once the rows are laid out anew.
struct Place {
    section: SharedString,
    // How far the view's top is into the section, as a share of the section's height; negative
    // when the section starts lower, as a share of the view's.
    into: f32,
    // The offset that put the column there. Any other offset is a scroll by hand.
    offset: Pixels,
}

// How many frames it takes to lay the rows out anew: they learn that they stack from the first.
const RESTACK_FRAMES: u8 = 2;

// The single column's rows are being laid out anew, and it goes back to its place after each
// frame until that is done.
struct Restack {
    frames: u8,
    // The text field that had the focus in view, which stays in view.
    field: Option<Entity<InputState>>,
}

/// The dialog body over the app's settings.
pub struct PreferencesView {
    settings: Entity<Persisted<Settings>>,
    body_cap: Entity<InputState>,
    history_limit: Entity<InputState>,
    script_timeout: Entity<InputState>,
    request_timeout: Entity<InputState>,
    zoom: Entity<InputState>,
    editor_font: Entity<InputState>,
    response_font: Entity<InputState>,
    search: Entity<InputState>,
    // The interface and editor font pickers, filled once the installed list is known.
    ui_font: Entity<FontSelect>,
    editor_family: Entity<FontSelect>,
    font_names: Option<Rc<[SharedString]>>,
    // Per picker, the default entry its items were last built with.
    font_defaults: [SharedString; 2],
    proxy: ProxyInputs,
    ca_file: Entity<InputState>,
    secrets: Option<Arc<dyn SecretStore>>,
    keyboard: Entity<KeyboardPrefs>,
    // Set by a reset click, which does not take focus: the next refill covers focused inputs too.
    refill_focused: bool,
    updates: Option<Entity<Updates>>,
    // A failure outside any one field, such as the keychain refusing the password.
    error: Option<String>,
    // Each field whose typed text was refused, with the reason; its text stays as typed.
    errors: Vec<(Field, String)>,
    // Per field in `FIELDS` order, the text last shown or committed. A field still showing
    // it is unedited, so a blur or close leaves its setting alone.
    shown: [String; FIELDS.len()],
    // The result of the dialog's last button, shown in the dialog since toasts sit beneath it.
    status: Option<SharedString>,
    // The rows' scroll position, shared by the column, its always-shown bar and the fade.
    scroll: ScrollHandle,
    // The id of the open page, which a search leaves as it is. The list sets it, and in the
    // single column the scrolling does.
    page: SharedString,
    restack: Option<Restack>,
    // The window's width and rem size at the last render; a change lays the rows out anew.
    laid_for: Option<(Pixels, Pixels)>,
    // What the last render drew, or `None` before the first.
    drawn: Option<Shown>,
    // The ids of the sections the last render showed, in order: the scroll column's children.
    shown_sections: Vec<SharedString>,
    // The ids of every page, in the list's order.
    pages: Vec<SharedString>,
    // Where the single column was last put. Its section stays current until the rows move, since
    // a short section at the end may not fill the view.
    place: Option<Place>,
    // The window's shell, whose open collections the AI agents section links to.
    shell: Option<gpui_kit::WeakEntity<crate::shell::Shell>>,
    focus: FocusHandle,
    // The page list is one Tab stop, and its arrow keys open pages.
    nav: FocusHandle,
    nav_scroll: ScrollHandle,
    // The page the list last drew as open, whose entry it scrolled to.
    listed: Option<SharedString>,
    revealed: Option<Revealed>,
    // Takes the focus on the revealed row. It is no Tab stop, so Tab goes on to the control.
    row_focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl PreferencesView {
    /// A body showing `settings`, whose inputs commit on Enter, blur and close.
    pub fn new(
        settings: Entity<Persisted<Settings>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = settings.read(cx).get().clone();
        let cap = current
            .max_body_bytes
            .map(|b| b.div_ceil(MB).to_string())
            .unwrap_or_default();
        // Both limits that can be lifted say so the same way: an empty field is no limit.
        let body_cap =
            crate::hidden_tokens::input(window, cx, |s| s.default_value(cap).placeholder(NO_LIMIT));
        let history_limit = crate::hidden_tokens::input(window, cx, |s| {
            s.default_value(current.history_limit.to_string())
        });
        let script_timeout = crate::hidden_tokens::input(window, cx, |s| {
            s.default_value(current.script_timeout_secs.to_string())
        });
        let timeout = current.request_timeout_secs;
        let timeout = if timeout == 0 {
            String::new()
        } else {
            timeout.to_string()
        };
        let request_timeout = crate::hidden_tokens::input(window, cx, |s| {
            s.default_value(timeout).placeholder(NO_LIMIT)
        });
        let (zoom_text, editor_text, response_text) = shown_sizes(&current);
        let zoom = crate::hidden_tokens::input(window, cx, |s| s.default_value(zoom_text));
        let editor_font = crate::hidden_tokens::input(window, cx, |s| s.default_value(editor_text));
        let response_font =
            crate::hidden_tokens::input(window, cx, |s| s.default_value(response_text));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let ui_font = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        let editor_family = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        // The list is scanned once per process, off the UI thread, the first time this opens.
        let font_names = font_prefs::listed(cx);
        if font_names.is_none() {
            let listing = font_prefs::list(cx);
            cx.spawn_in(window, async move |this, cx| {
                let names = listing.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.font_names = Some(font_prefs::keep(names, cx));
                    this.sync_fonts(window, cx);
                    // The search reads the names too, and may be hiding both pickers.
                    cx.notify();
                });
            })
            .detach();
        } else {
            cx.defer_in(window, |this, window, cx| this.sync_fonts(window, cx));
        }
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut text_input = |text: &str| {
            let text = text.to_string();
            crate::hidden_tokens::input(window, cx, |s| s.default_value(text))
        };
        let proxy = ProxyInputs {
            host: text_input(&current.proxy.host),
            port: text_input(&current.proxy.port),
            username: text_input(&current.proxy.username),
            password,
            bypass: text_input(&current.proxy.bypass),
            pac: {
                let text = current.proxy.pac_source.clone();
                crate::hidden_tokens::input(window, cx, |s| {
                    s.placeholder(PAC_PLACEHOLDER).default_value(text)
                })
            },
        };
        let ca_file = {
            let shown = current.ca_file.as_ref().map(|p| p.display().to_string());
            crate::hidden_tokens::input(window, cx, |s| s.default_value(shown.unwrap_or_default()))
        };
        let scroll = ScrollHandle::new();
        let keyboard = cx.new(|cx| KeyboardPrefs::new(cx).scrolled_by(scroll.clone()));
        let updates = cx.try_global::<AppState>().map(|s| s.updates.clone());
        let secrets = cx.try_global::<AppState>().map(|s| Arc::clone(&s.secrets));
        let mut subs = vec![
            cx.observe(&keyboard, |_, _, cx| cx.notify()),
            // A key or scroll zoom changes the zoom while the dialog is open; refill each
            // input the user is not typing in, or every input after a reset.
            cx.observe_in(&settings, window, |this, settings, window, cx| {
                let (zoom_text, editor_text, response_text) = shown_sizes(settings.read(cx).get());
                let all = std::mem::take(&mut this.refill_focused);
                for (field, text) in [
                    (Field::Zoom, zoom_text),
                    (Field::EditorFont, editor_text),
                    (Field::ResponseFont, response_text),
                ] {
                    let state = this.state(field).clone();
                    let refused = this.error_of(field).is_some();
                    if all || !(refused || state.read(cx).focus_handle(cx).is_focused(window)) {
                        state.update(cx, |s, cx| s.set_value(text.clone(), window, cx));
                        this.shown[field as usize] = text;
                    }
                }
                this.sync_fonts(window, cx);
                cx.notify();
            }),
            // A mode or theme change can change the default each picker offers first.
            cx.observe_global_in::<Theme>(window, |this, window, cx| this.sync_fonts(window, cx)),
            // A new search can hide a field that was typed in, so what it holds is kept first.
            cx.subscribe_in(&search, window, |this, _, e: &InputEvent, window, cx| {
                if matches!(e, InputEvent::Change) {
                    this.commit_all(window, cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&proxy.password, window, |this, _, e, window, cx| {
                if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_password(window, cx);
                }
            }),
        ];
        for (field, state) in [
            (Field::Zoom, &zoom),
            (Field::EditorFont, &editor_font),
            (Field::ResponseFont, &response_font),
            (Field::BodyCap, &body_cap),
            (Field::HistoryLimit, &history_limit),
            (Field::ScriptTimeout, &script_timeout),
            (Field::RequestTimeout, &request_timeout),
            (Field::Host, &proxy.host),
            (Field::Port, &proxy.port),
            (Field::Username, &proxy.username),
            (Field::Bypass, &proxy.bypass),
            (Field::PacSource, &proxy.pac),
            (Field::CaFile, &ca_file),
        ] {
            subs.push(
                cx.subscribe(state, move |this, _, e: &InputEvent, cx| match e {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.commit_field(field, true, cx)
                    }
                    // A shown error follows the typing; the value is stored only at Enter or blur.
                    InputEvent::Change if this.error_of(field).is_some() => {
                        this.commit_field(field, false, cx)
                    }
                    _ => {}
                }),
            );
        }
        for (role, state) in [(FontRole::Ui, &ui_font), (FontRole::Editor, &editor_family)] {
            subs.push(cx.subscribe(
                state,
                move |this, _, e: &SelectEvent<SearchableVec<SharedString>>, cx| {
                    let SelectEvent::Confirm(picked) = e;
                    // The first entry stands for the theme's family, which is stored as no name.
                    let default = font_prefs::default_label(&role.theme_family(cx));
                    let family = picked.as_ref().filter(|p| **p != default);
                    let family = family.map(|p| p.to_string());
                    if role.saved(this.settings.read(cx).get()) != family.as_deref() {
                        this.edit(|s| role.store(s, family), cx);
                    }
                },
            ));
        }
        // The disabled note follows the checker, which a test or `main` may set later.
        if let Some(updates) = &updates {
            subs.push(cx.observe(updates, |_, _, cx| cx.notify()));
            subs.push(cx.subscribe(updates, |this, _, e: &UpdatesEvent, cx| {
                let UpdatesEvent::Reported(report) = e;
                this.status = Some(report_text(report).into());
                cx.notify();
            }));
        }
        let shown = FIELDS.map(|f| {
            let state = match f {
                Field::Zoom => &zoom,
                Field::EditorFont => &editor_font,
                Field::ResponseFont => &response_font,
                Field::BodyCap => &body_cap,
                Field::HistoryLimit => &history_limit,
                Field::ScriptTimeout => &script_timeout,
                Field::RequestTimeout => &request_timeout,
                Field::Host => &proxy.host,
                Field::Port => &proxy.port,
                Field::Username => &proxy.username,
                Field::Bypass => &proxy.bypass,
                Field::PacSource => &proxy.pac,
                Field::CaFile => &ca_file,
            };
            state.read(cx).value().to_string()
        });
        PreferencesView {
            settings,
            body_cap,
            history_limit,
            script_timeout,
            request_timeout,
            zoom,
            editor_font,
            response_font,
            search,
            ui_font,
            editor_family,
            font_names,
            font_defaults: Default::default(),
            proxy,
            ca_file,
            secrets,
            keyboard,
            shown,
            refill_focused: false,
            updates,
            error: None,
            errors: Vec::new(),
            status: None,
            scroll,
            page: FIRST_PAGE.into(),
            restack: None,
            laid_for: None,
            drawn: None,
            shown_sections: Vec::new(),
            pages: Vec::new(),
            place: None,
            shell: None,
            focus: cx.focus_handle(),
            nav: cx.focus_handle().tab_stop(true),
            nav_scroll: ScrollHandle::new(),
            listed: None,
            revealed: None,
            row_focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// The interface and the editor font pickers.
    pub fn font_selects(&self) -> (&Entity<FontSelect>, &Entity<FontSelect>) {
        (&self.ui_font, &self.editor_family)
    }

    // Rebuilds each font picker whose default entry changed and moves its selection to the
    // saved family. A saved family that is not installed is in no entry, so none is selected.
    fn sync_fonts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(names) = self.font_names.clone() else {
            return;
        };
        let settings = self.settings.read(cx).get().clone();
        let pickers = [
            (FontRole::Ui, self.ui_font.clone()),
            (FontRole::Editor, self.editor_family.clone()),
        ];
        for (ix, (role, state)) in pickers.into_iter().enumerate() {
            let default = font_prefs::default_label(&role.theme_family(cx));
            let rebuild = self.font_defaults[ix] != default;
            let want = role
                .saved(&settings)
                .map_or(default.clone(), SharedString::from);
            state.update(cx, |s, cx| {
                if rebuild {
                    let items = std::iter::once(default.clone()).chain(names.iter().cloned());
                    s.set_items(SearchableVec::new(items.collect::<Vec<_>>()), window, cx);
                }
                if s.selected_value() != Some(&want) {
                    s.set_selected_value(&want, window, cx);
                }
            });
            self.font_defaults[ix] = default;
        }
    }

    // What the search reads of a font row: the entries its picker offers, never the saved
    // family, which may not be among them.
    fn font_text(&self, role: FontRole, cx: &App) -> RowText {
        RowText::new(role.label())
            .options(self.font_names.clone().unwrap_or_default())
            .keywords([font_prefs::default_label(&role.theme_family(cx))])
    }

    // A font picker with its reset button, and the note when the saved family is missing.
    fn font_row(&self, role: FontRole, current: &Settings, cx: &mut Context<Self>) -> Div {
        let default = font_prefs::default_label(&role.theme_family(cx));
        let shown = role.saved(current).map_or(default, SharedString::from);
        let state = match role {
            FontRole::Ui => &self.ui_font,
            FontRole::Editor => &self.editor_family,
        };
        let select = ui::select_field(state)
            .id(role.id())
            .accessibility_label(role.label())
            .placeholder(shown)
            .search_placeholder("Search fonts")
            .small()
            .w(SELECT_MAX_WIDTH);
        let reset = cx.listener(move |this, _, _, cx| this.edit(|s| role.store(s, None), cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .items_start()
            .gap(SPACE_1)
            .child(with_reset(select, role.reset_id(), reset, cx))
            .when_some(font_prefs::missing_hint(role, current, cx), |el, hint| {
                el.child(
                    div()
                        .id(role.hint_id())
                        .test_support()
                        .aria_label(hint.clone())
                        .text_size(TEXT_SMALL)
                        .text_color(cx.theme().muted_foreground)
                        .child(hint),
                )
            })
    }

    /// The global proxy password's box. It never shows the stored password.
    pub fn proxy_password(&self) -> &Entity<InputState> {
        &self.proxy.password
    }

    /// The search box's state; its text filters the sections.
    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    // Puts `query` in the search box. Text set by code reports no change, so everything typed
    // is committed here, as typing in the box does.
    fn set_query(&mut self, query: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_all(window, cx);
        self.search
            .update(cx, |s, cx| s.set_value(query, window, cx));
        cx.notify();
    }

    // Opens page `page` at its top and ends a search; in the single column it scrolls there.
    fn show_page(&mut self, page: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.revealed = None;
        self.set_query("", window, cx);
        let ix = self.shown_sections.iter().position(|id| *id == page);
        self.page = page;
        match ix {
            Some(ix) if self.drawn == Some(Shown::All) => self.jump_to(ix),
            _ => self.scroll_to_top(),
        }
    }

    /// Shows, tints and focuses row `row`; false, with General open, when no row answers to it.
    pub fn reveal(&mut self, row: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // What was typed can decide which rows there are, so it is saved first.
        self.commit_all(window, cx);
        let found = (self.sections(window, cx).iter())
            .find_map(|section| Some((section.id().clone(), section.lands(row)?)));
        let Some((page, row)) = found else {
            self.show_page(FIRST_PAGE.into(), window, cx);
            return false;
        };
        self.show_page(page, window, cx);
        let view = cx.entity().downgrade();
        let tint = cx.intercept_keystrokes(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| this.end_tint(cx));
        });
        self.revealed = Some(Revealed {
            row,
            tint: Some(tint),
            frames: LANDING_FRAMES,
            spot: Rc::default(),
        });
        true
    }

    // The next key or mouse press ends the tint and still does what it does.
    fn end_tint(&mut self, cx: &mut Context<Self>) {
        if self
            .revealed
            .as_mut()
            .is_some_and(|r| r.tint.take().is_some())
        {
            cx.notify();
        }
    }

    // Whether a revealed row still waits for a frame to be scrolled to.
    fn landing_waits(&self) -> bool {
        self.revealed.as_ref().is_some_and(|r| r.frames > 0)
    }

    // After the frame that reports to `spot`: scrolls to the revealed row and gives it the
    // focus, or gives it to the search when that frame did not draw the row.
    fn land(
        &mut self,
        spot: &Rc<Cell<Option<Bounds<Pixels>>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waiting = |r: &&mut Revealed| r.frames > 0 && Rc::ptr_eq(&r.spot, spot);
        let Some(revealed) = self.revealed.as_mut().filter(waiting) else {
            return;
        };
        let first = revealed.frames == LANDING_FRAMES;
        revealed.frames -= 1;
        let search = self.search.read(cx).focus_handle(cx);
        // A dialog on top keeps the keys, and a closing one gives them back itself.
        let elsewhere = window.focused(cx).is_none_or(|now| {
            now.is_rendered(window)
                && !self.focus.contains(&now, window)
                && !now.contains(&search, window)
        });
        let target = match spot.get() {
            Some(row) => {
                scroll_into_view(&self.scroll, row.top(), row.bottom(), window);
                if self.drawn == Some(Shown::All) {
                    self.place = self.place_now();
                }
                // A search being typed keeps the keys too.
                let typing = !self.search.read(cx).value().is_empty();
                (first && !typing).then(|| self.row_focus.clone())
            }
            None => {
                self.revealed = None;
                Some(search)
            }
        };
        if let Some(target) = target.filter(|_| !elsewhere) {
            target.focus(window, cx);
        }
        cx.notify();
    }

    // Up, Down, Home and End in the list open a page, counted from the open one.
    fn step_page(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() || !self.nav.is_focused(window) {
            return;
        }
        let Some(at) = self.pages.iter().position(|id| *id == self.page) else {
            return;
        };
        let last = self.pages.len() - 1;
        let to = match event.keystroke.key.as_str() {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(last),
            "home" => 0,
            "end" => last,
            _ => return,
        };
        cx.stop_propagation();
        // After a click the keys take over here without moving the focus, which is all the
        // app-wide check sees.
        focus_mode::set(focus_mode::Modality::Keyboard, cx);
        self.nav_scroll.scroll_to_item(to);
        self.show_page(self.pages[to].clone(), window, cx);
    }

    // The list of pages, one entry each, also during a search.
    fn page_list(
        &self,
        entries: Vec<PageEntry>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (active, hover, radius) = (theme.list_active, theme.list_hover, theme.radius);
        let muted = theme.muted_foreground;
        let edge = crate::sidebar::selection_edge_color(true, cx);
        let entries: Vec<_> = entries
            .into_iter()
            .map(|entry| {
                let id = format!("prefs-nav-{}", entry.id.trim_start_matches("prefs-"));
                let part = |what: &str| SharedString::from(format!("{id}-{what}"));
                let name = entry.name();
                let page = entry.id.clone();
                h_flex()
                    .id(SharedString::from(id.clone()))
                    .test_support()
                    .role(Role::ListBoxOption)
                    .aria_label(name)
                    .aria_selected(entry.open)
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(PREFS_NAV_ROW_HEIGHT)
                    .px(SPACE_2)
                    .gap(SPACE_2)
                    .rounded(radius)
                    .map(|el| match entry.open {
                        true => el.bg(active).child(
                            div()
                                .id(part("edge"))
                                .test_support()
                                .absolute()
                                .inset_0()
                                .rounded(radius)
                                .border_l_2()
                                .border_color(edge),
                        ),
                        false => el.hover(move |el| el.bg(hover)),
                    })
                    .child(
                        div()
                            .id(part("icon"))
                            .test_support()
                            .flex_none()
                            .child(Icon::new(page_icon(&entry.id)).size(PREFS_NAV_ICON)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .child(entry.title.clone())
                            .test_text(entry.title.clone()),
                    )
                    .when_some(entry.hits.filter(|hits| hits.rows > 0), |el, hits| {
                        el.child(
                            div()
                                .id(part("count"))
                                .test_support()
                                .flex_none()
                                .ml_auto()
                                .text_size(TEXT_SMALL)
                                .text_color(muted)
                                .child(hits.rows.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.nav.focus(window, cx);
                        this.show_page(page.clone(), window, cx);
                    }))
            })
            .collect();
        // The ring paints outside its box and must not scroll, so it lies over the list, around
        // the entries in view. Without the keyboard the open entry's look is enough.
        let ringed = self.nav.is_focused(window) && focus_mode::is_keyboard(cx);
        let ring = ringed.then(|| {
            div()
                .id("prefs-nav-ring")
                .test_support()
                .absolute()
                .top_0()
                .left(FOCUS_RING_ROOM)
                .right(SPACE_4)
                .bottom_0()
                .rounded(radius)
                .focus_ring_style(window, cx)
        });
        // Enter ends a search on the open page; without one it is the dialog's.
        let on_enter = cx.listener(|this, _: &Confirm, window, cx| {
            if !this.nav.is_focused(window) || this.search.read(cx).value().is_empty() {
                cx.propagate();
                return;
            }
            cx.stop_propagation();
            this.show_page(this.page.clone(), window, cx);
        });
        // The list is as tall as its entries, or as the search leaves room for, and scrolls
        // then. The room around it, not in it, takes the ring clear of an entry cut by the edge.
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .py(FOCUS_RING_ROOM)
            .child(
                v_flex()
                    .relative()
                    .min_h_0()
                    .w_full()
                    .child(
                        v_flex()
                            .id("prefs-nav")
                            .test_support()
                            .track_focus(&self.nav)
                            .key_context(ui::DIALOG_LIST_CONTEXT)
                            .role(Role::ListBox)
                            .aria_label("Preferences pages")
                            .on_key_down(cx.listener(Self::step_page))
                            .on_action(on_enter)
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.nav_scroll)
                            .pl(FOCUS_RING_ROOM)
                            .pr(SPACE_4)
                            .gap(SPACE_1)
                            .children(entries),
                    )
                    .children(ring),
            )
    }

    fn scroll_to_top(&mut self) {
        self.place = None;
        self.scroll
            .set_offset(point(self.scroll.offset().x, px(0.)));
    }

    // In the single column the section at the top is the open page, which a wide window then
    // shows. While the rows are laid out anew the offset is that of another layout.
    fn follow_scroll(&mut self) -> Option<SharedString> {
        let current = self.current_section();
        if let Some(id) = &current
            && self.drawn == Some(Shown::All)
            && self.restack.is_none()
            && !self.landing_waits()
        {
            self.page = id.clone();
        }
        current
    }

    // The open page's place in the single column as last painted.
    fn place_now(&self) -> Option<Place> {
        let ix = self.shown_sections.iter().position(|id| *id == self.page)?;
        let (section, view) = (self.scroll.bounds_for_item(ix)?, self.scroll.bounds());
        let offset = self.scroll.offset().y;
        let above = view.top() - offset - section.top();
        let whole = match above < px(0.) {
            true => view.size.height,
            false => section.size.height,
        };
        Some(Place {
            section: self.page.clone(),
            into: above / whole.max(px(1.)),
            offset,
        })
    }

    // Whether the column was scrolled since it was put in its place. A layout with less to
    // scroll moves it to its own end, which nobody did.
    fn moved_by_hand(&self) -> bool {
        let (now, end) = (self.scroll.offset().y, -self.scroll.max_offset().y);
        self.place.as_ref().is_none_or(|place| {
            now != place.offset && (place.offset > end || (now - end).abs() > px(1.))
        })
    }

    // The text field with the focus, if any of it is in view.
    fn field_in_view(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let view = self.scroll.bounds();
        (FIELDS.into_iter().map(|field| self.state(field)))
            .chain([&self.proxy.password])
            .find(|input| {
                let input = input.read(cx);
                input.focus_handle(cx).is_focused(window) && input.input_bounds().intersects(&view)
            })
            .cloned()
    }

    // The single column starts to be laid out anew. `opened` when it was not drawn before: it
    // then goes to the open page's top. Otherwise it keeps the place it has, read from the
    // layout still standing, unless it is on its way to one already.
    fn start_restack(&mut self, opened: bool, window: &Window, cx: &App) {
        if self.moved_by_hand() {
            self.restack = None;
        }
        let on_the_way = self.restack.take();
        let field = match on_the_way {
            Some(restack) if !opened => restack.field,
            _ => self.field_in_view(window, cx),
        };
        if opened {
            self.place = Some(Place {
                section: self.page.clone(),
                into: 0.,
                offset: self.scroll.offset().y,
            });
        } else {
            self.follow_scroll();
            if self.moved_by_hand() {
                self.place = self.place_now();
            }
        }
        // A reveal still waiting needs as many frames to find its row's final place.
        if let Some(revealed) = self.revealed.as_mut().filter(|r| r.frames > 0) {
            revealed.frames = revealed.frames.max(RESTACK_FRAMES);
        }
        self.restack = Some(Restack { frames: 0, field });
    }

    // After a frame that laid the rows out anew: puts the column back in its place, with the
    // field being typed in still in view. A scroll by hand ends that, and a waiting reveal
    // scrolls by itself. Returns whether the column may have moved.
    fn keep_place(&mut self, window: &Window, cx: &App) -> bool {
        let Some(restack) = &self.restack else {
            return false;
        };
        let (field, done) = (restack.field.clone(), restack.frames >= RESTACK_FRAMES);
        if self.moved_by_hand() {
            self.restack = None;
            return true;
        }
        if done {
            self.restack = None;
        }
        if self.landing_waits() {
            return true;
        }
        let Some(place) = &self.place else {
            return true;
        };
        let (section, into) = (place.section.clone(), place.into);
        let ix = self.shown_sections.iter().position(|id| *id == section);
        if let Some(ix) = ix {
            let painted = self.scroll.offset().y;
            self.put(ix, into);
            let focused = |input: &Entity<InputState>| {
                (input.read(cx).focus_handle(cx).is_focused(window))
                    .then(|| input.read(cx).input_bounds())
            };
            if let Some(at) = field.as_ref().and_then(focused) {
                let by = self.scroll.offset().y - painted;
                // The bounds are the text's; the field's frame reaches past them.
                let frame = resolve(SPACE_2, window);
                let (top, end) = (at.top() + by - frame, at.bottom() + by + frame);
                scroll_into_view(&self.scroll, top, end, window);
                let offset = self.scroll.offset().y;
                self.place = Some(Place {
                    section,
                    into,
                    offset,
                });
            }
        }
        true
    }

    // What to draw: the search's results, else the open page, or every page without the list.
    fn shown(&self, with_nav: bool, cx: &App) -> Shown {
        let query = self.search.read(cx).value();
        if !query.trim().is_empty() {
            Shown::Results(query.to_string())
        } else if with_nav {
            Shown::Page(self.page.clone())
        } else {
            Shown::All
        }
    }

    // After the frame that draws something else, gives the keys to the search if the control
    // that had them is gone. By then a repair may have moved the focus to another control in
    // here or to the dialog; a dialog on top keeps it.
    fn rescue_focus(&self, window: &Window, cx: &mut Context<Self>) {
        let Some(held) = window.focused(cx) else {
            return;
        };
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let (Some(view), Some(now)) = (view.upgrade(), window.focused(cx)) else {
                return;
            };
            if held.is_rendered(window) {
                return;
            }
            let this = view.read(cx);
            let search = this.search.read(cx).focus_handle(cx);
            if now == held || this.focus.contains(&now, window) || now.contains(&search, window) {
                search.focus(window, cx);
            }
        });
    }

    /// The Keyboard section's entity.
    pub fn keyboard(&self) -> &Entity<KeyboardPrefs> {
        &self.keyboard
    }

    /// The result of the last Clear or Check now in this dialog, or `None` before either.
    pub fn status(&self) -> Option<SharedString> {
        self.status.clone()
    }

    /// The texts the zoom and response font size inputs show.
    pub fn field_texts(&self, cx: &App) -> (String, String) {
        let text = |state: &Entity<InputState>| state.read(cx).value().to_string();
        (text(&self.zoom), text(&self.response_font))
    }

    /// The text of the input with element id `id`, or `None` for an id that is no field.
    pub fn input_text(&self, id: &str, cx: &App) -> Option<String> {
        let field = FIELDS.into_iter().find(|f| f.id() == id)?;
        Some(self.state(field).read(cx).value().to_string())
    }

    /// The warnings closing the dialog shows, one "Not saved: <label>: <reason>" per refused
    /// field.
    pub fn unsaved(&self) -> Vec<String> {
        self.errors
            .iter()
            .map(|(field, reason)| format!("Not saved: {}: {reason}", field.label()))
            .collect()
    }

    fn state(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::Zoom => &self.zoom,
            Field::EditorFont => &self.editor_font,
            Field::ResponseFont => &self.response_font,
            Field::BodyCap => &self.body_cap,
            Field::HistoryLimit => &self.history_limit,
            Field::ScriptTimeout => &self.script_timeout,
            Field::RequestTimeout => &self.request_timeout,
            Field::Host => &self.proxy.host,
            Field::Port => &self.proxy.port,
            Field::Username => &self.proxy.username,
            Field::Bypass => &self.proxy.bypass,
            Field::PacSource => &self.proxy.pac,
            Field::CaFile => &self.ca_file,
        }
    }

    fn error_of(&self, field: Field) -> Option<&str> {
        self.errors
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, e)| e.as_str())
    }

    // Parses the field's text and, with `store`, stores it, unless it still shows what was last
    // shown or committed: rounded or stale text must not overwrite the setting behind it.
    // Without `store` only the field's error is updated.
    fn commit_field(&mut self, field: Field, store: bool, cx: &mut Context<Self>) {
        let text = self.state(field).read(cx).value().to_string();
        if text == self.shown[field as usize] {
            self.errors.retain(|(f, _)| *f != field);
            cx.notify();
            return;
        }
        let trimmed = |t: &str| t.trim().to_string();
        match field {
            Field::Zoom => self.commit(store, field, parse_zoom(&text), |s, v| s.zoom = v, cx),
            Field::EditorFont => {
                let parsed = parse_font_size(&text, "editor");
                self.commit(store, field, parsed, |s, v| s.editor_font_offset = v, cx);
            }
            Field::ResponseFont => {
                let parsed = parse_font_size(&text, "response");
                self.commit(store, field, parsed, |s, v| s.response_font_offset = v, cx);
            }
            Field::BodyCap => self.commit(
                store,
                field,
                parse_body_cap(&text),
                |s, v| s.max_body_bytes = v,
                cx,
            ),
            Field::HistoryLimit => {
                let parsed = parse_history_limit(&text);
                self.commit(store, field, parsed, |s, v| s.history_limit = v, cx)
            }
            Field::ScriptTimeout => {
                let parsed = parse_script_timeout(&text);
                self.commit(store, field, parsed, |s, v| s.script_timeout_secs = v, cx)
            }
            Field::RequestTimeout => {
                let parsed = parse_request_timeout(&text);
                self.commit(store, field, parsed, |s, v| s.request_timeout_secs = v, cx)
            }
            Field::Host => self.commit(
                store,
                field,
                Ok(trimmed(&text)),
                |s, v| s.proxy.host = v,
                cx,
            ),
            Field::Port => self.commit(
                store,
                field,
                parse_proxy_port(&text),
                |s, v| s.proxy.port = v,
                cx,
            ),
            Field::Username => self.commit(
                store,
                field,
                Ok(trimmed(&text)),
                |s, v| s.proxy.username = v,
                cx,
            ),
            Field::Bypass => self.commit(
                store,
                field,
                Ok(trimmed(&text)),
                |s, v| s.proxy.bypass = v,
                cx,
            ),
            // Blank clears the source; other text is kept trimmed only if it parses without
            // credentials, so a password in a PAC URL never reaches settings.json.
            Field::PacSource => {
                let text = text.trim();
                let parsed = if text.is_empty() {
                    Ok(String::new())
                } else {
                    parse_pac(text).map(|_| text.to_owned())
                };
                self.commit(store, field, parsed, |s, v| s.proxy.pac_source = v, cx)
            }
            // Blank clears the CA file; any other text is stored as the path typed.
            Field::CaFile => {
                let text = text.trim();
                let path = (!text.is_empty()).then(|| PathBuf::from(text));
                self.commit(store, field, Ok(path), |s, v| s.ca_file = v, cx)
            }
        }
        if store && self.error_of(field).is_none() {
            self.shown[field as usize] = text;
        }
    }

    // Commits every field and a typed password, as closing the dialog does.
    fn commit_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in FIELDS {
            self.commit_field(field, true, cx);
        }
        self.commit_password(window, cx);
    }

    // A typed password goes to the store and leaves the input; a blank one does nothing.
    fn commit_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.proxy.password.read(cx).value().to_string();
        if !text.is_empty() {
            self.proxy
                .password
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.store_password(Some(text), cx);
        }
    }

    // Stores a valid value when it changes anything and clears the field's error; a refused
    // one leaves the settings alone and records why.
    fn commit<T>(
        &mut self,
        store: bool,
        field: Field,
        parsed: Result<T, String>,
        set: impl FnOnce(&mut Settings, T),
        cx: &mut Context<Self>,
    ) {
        self.errors.retain(|(f, _)| *f != field);
        match parsed {
            Ok(_) if !store => {}
            Ok(value) => {
                let current = self.settings.read(cx).get();
                let mut next = current.clone();
                set(&mut next, value);
                let changed = next != *current;
                if changed {
                    self.edit(|s| *s = next, cx);
                }
            }
            Err(message) => self.errors.push((field, message)),
        }
        cx.notify();
    }

    // Stores a reset value, clears the field's error and refills both size inputs.
    fn reset<T>(
        &mut self,
        field: Field,
        value: T,
        set: impl FnOnce(&mut Settings, T),
        cx: &mut Context<Self>,
    ) {
        self.refill_focused = true;
        self.errors.retain(|(f, _)| *f != field);
        self.edit(|s| set(s, value), cx);
        cx.notify();
    }

    fn edit(&self, f: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        self.settings.update(cx, |p, cx| p.update(cx, f));
    }

    // The field's input at the form width with its unit beside it, and its refusal under it
    // when it has one.
    fn field(&self, field: Field, window: &Window, cx: &App) -> Div {
        let framed = self.framed(field, window, cx);
        let control = match field.unit() {
            Some(unit) => {
                let id = SharedString::from(format!("{}-unit", field.id()));
                ui::with_unit(framed, id, unit, cx)
            }
            None => framed,
        };
        self.with_error(field, control, cx)
    }

    // The field's input at the form width, marked while it is focused and refused.
    fn framed(&self, field: Field, window: &Window, cx: &App) -> Div {
        let id = field.id();
        ui::invalid_input(
            Input::new(self.state(field))
                .hidden_tokens()
                .id(id)
                .w(FORM_INPUT_WIDTH)
                .bg(ui::field_fill(false, cx)),
            div().w(FORM_INPUT_WIDTH).flex_none(),
            self.state(field),
            self.error_of(field).is_some(),
            (
                SharedString::from(format!("{id}-danger-ring")).into(),
                SharedString::from(format!("{id}-invalid-icon")).into(),
            ),
            window,
            cx,
        )
    }

    fn with_error(&self, field: Field, control: impl IntoElement, cx: &App) -> Div {
        // The column takes the row's remaining width, so a long reason wraps inside the dialog.
        v_flex()
            .flex_1()
            .min_w_0()
            .gap(SPACE_1)
            .child(control)
            .when_some(self.error_of(field), |el, error| {
                el.child(ui::field_error(
                    SharedString::from(format!("{}-error", field.id())),
                    error.to_string(),
                    cx,
                ))
            })
    }

    // Saves the global proxy password, or forgets it for `None`. The keychain can block, so
    // the call runs off the UI thread and only a failure comes back, as the dialog's error.
    fn store_password(&mut self, password: Option<String>, cx: &mut Context<Self>) {
        let Some(store) = self.secrets.clone() else {
            return;
        };
        let saving = Arc::clone(&store);
        let task = cx.background_spawn(async move {
            let key = proxy_password_key();
            match password {
                Some(p) => saving.set(&key, &p),
                None => saving.delete(&key),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                // A saved password reaches the next send through a proxy that names a user.
                let now = this.settings.read(cx).get().clone();
                if result.is_ok() && crate::executor::wants_password(&now) {
                    crate::executor::rebuild(now, store, cx);
                }
                this.error = result
                    .err()
                    .map(|e| format!("The proxy password was not saved: {e}"));
                cx.notify();
            });
        })
        .detach();
    }

    // Asks for one file and makes it the CA file; a cancelled prompt does nothing.
    fn choose_ca_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = crate::file_dialog::picked_one(reply, "choose a CA file", cx).await
            else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let text = path.display().to_string();
                this.ca_file
                    .update(cx, |s, cx| s.set_value(text, window, cx));
                this.commit_field(Field::CaFile, true, cx);
            });
        })
        .detach();
    }

    // The PAC source input with its Refetch button, and the hint under them. Refetch drops
    // the process-wide PAC cache, so even an unchanged PAC source is fetched again.
    fn pac_row(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        // Each Preferences button takes Enter as its press; the inputs beside them keep theirs.
        let refetch = Button::new("global-proxy-pac-refetch")
            .solid_ring(cx)
            .key_context(ui::DIALOG_FOOTER_CONTEXT)
            .label("Refetch")
            .on_click(cx.listener(|this, _, _, cx| {
                apinata_core::clear_pac_cache();
                this.status =
                    Some("The PAC file will be fetched again on the next request.".into());
                cx.notify();
            }));
        let input = self.framed(Field::PacSource, window, cx);
        let control = h_flex().gap(SPACE_1).child(input).child(refetch);
        self.with_error(Field::PacSource, control, cx)
    }

    // The global proxy rows: the mode always, then the PAC source under PAC or the manual
    // proxy's fields under Manual. The mode's row answers for the settings its mode hides.
    fn proxy_rows(
        &self,
        section: PrefsSection,
        current: &ProxyPrefs,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> PrefsSection {
        let view = cx.entity();
        let mode = ui::segmented(
            "global-proxy-mode",
            PROXY_MODES.map(|(_, label)| label),
            PROXY_MODES
                .iter()
                .position(|(m, _)| *m == current.mode)
                .unwrap_or_default(),
            {
                let view = view.clone();
                move |ix: &usize, _: &mut Window, cx: &mut App| {
                    if let Some(&(m, _)) = PROXY_MODES.get(*ix) {
                        view.update(cx, |this, cx| this.edit(|s| s.proxy.mode = m, cx));
                    }
                }
            },
        );
        let hidden = PROXY_SETTINGS
            .into_iter()
            .filter(|setting| setting.mode != current.mode)
            .map(ProxySetting::cover);
        let text = RowText::new("Proxy")
            .options(choice_names(&PROXY_MODES))
            .covers(hidden);
        let section = section.row("pref-proxy-mode", text, mode);
        // The System help shows only in System; the section's own note follows the rows.
        match current.mode {
            ProxyMode::Off => return section,
            ProxyMode::System => return section.row_note("prefs-proxy-note", PROXY_NOTE),
            ProxyMode::Pac => {
                let control = self.pac_row(window, cx);
                return section
                    .row(PROXY_PAC.id, PROXY_PAC.row_text(), control)
                    .row_note("prefs-proxy-pac-hint", PAC_HINT);
            }
            ProxyMode::Manual => {}
        }
        let protocol = ui::segmented(
            "global-proxy-protocol",
            PROXY_PROTOCOLS,
            PROXY_PROTOCOLS
                .iter()
                .position(|p| *p == current.protocol)
                .unwrap_or_default(),
            move |ix: &usize, _: &mut Window, cx: &mut App| {
                if let Some(&p) = PROXY_PROTOCOLS.get(*ix) {
                    view.update(cx, |this, cx| {
                        this.edit(|s| s.proxy.protocol = p.into(), cx)
                    });
                }
            },
        );
        // The column may shrink to the row's control, so its keychain note wraps.
        let password = v_flex()
            .min_w_0()
            .gap(SPACE_1)
            .child(
                h_flex()
                    .gap(SPACE_1)
                    .child(ui::padded_input(
                        Input::new(&self.proxy.password)
                            .id("global-proxy-password")
                            .w(FORM_INPUT_WIDTH)
                            .bg(ui::field_fill(false, cx)),
                        &self.proxy.password,
                    ))
                    .child(
                        Button::new("global-proxy-password-forget")
                            .solid_ring(cx)
                            .key_context(ui::DIALOG_FOOTER_CONTEXT)
                            .label("Forget")
                            .on_click(cx.listener(|this, _, window, cx| {
                                ui::forget_undo(&this.proxy.password, window, cx);
                                this.store_password(None, cx)
                            })),
                    ),
            )
            .when(cx.has_global::<VolatileSecrets>(), |el| {
                let note = ui::form_note(
                    "global-proxy-password-volatile",
                    "Keychain unavailable: the password is not remembered after quit",
                );
                el.child(note.flush())
            });
        section
            .row(PROXY_PROTOCOL.id, PROXY_PROTOCOL.row_text(), protocol)
            .row(
                PROXY_HOST.id,
                PROXY_HOST.row_text(),
                self.field(Field::Host, window, cx),
            )
            .row(
                PROXY_PORT.id,
                PROXY_PORT.row_text(),
                self.field(Field::Port, window, cx),
            )
            .row(
                PROXY_USERNAME.id,
                PROXY_USERNAME.row_text(),
                self.field(Field::Username, window, cx),
            )
            .row(PROXY_PASSWORD.id, PROXY_PASSWORD.row_text(), password)
            .row(
                PROXY_BYPASS.id,
                PROXY_BYPASS.row_text(),
                self.field(Field::Bypass, window, cx),
            )
    }
}

/// The note under the Proxy control on what System mode reads.
pub const PROXY_NOTE: &str = "System uses the proxy environment variables (and the system \
     settings on macOS and Windows); a PAC file set in the system settings is not used. Choose \
     PAC to use one.";

/// The PAC file input's example while it is empty.
pub const PAC_PLACEHOLDER: &str = "URL or file path";

/// The note under the PAC file input on what PAC mode leaves out.
pub const PAC_HINT: &str = "The bypass list and proxy login do not apply to PAC. Requests that \
     cannot use the PAC file connect directly and show a warning.";

/// A proxy port as typed: blank, or ASCII digits naming 1 to 65535, stored without
/// leading zeros. A sign, which `u16` parsing would accept, is refused.
pub fn parse_proxy_port(text: &str) -> Result<String, String> {
    let text = text.trim();
    let port = text
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse::<u16>().ok())
        .flatten()
        .filter(|&n| n > 0);
    if text.is_empty() {
        Ok(String::new())
    } else if let Some(n) = port {
        Ok(n.to_string())
    } else {
        Err(format!(
            "The proxy port must be blank or a whole number from 1 to 65535, not {text:?}"
        ))
    }
}

/// What an empty limit field shows: it lifts the limit.
const NO_LIMIT: &str = "No limit";

// Blank means no cap; otherwise a positive whole number of MB.
fn parse_body_cap(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
        .and_then(|n| n.checked_mul(MB))
        .map(Some)
        .ok_or_else(|| format!("The body cap must be a positive whole number of MB, not {text:?}"))
}

/// A whole number from 0 to 100.
pub fn parse_history_limit(text: &str) -> Result<u32, String> {
    let text = text.trim();
    text.parse::<u32>()
        .ok()
        .filter(|&n| n <= 100)
        .ok_or_else(|| {
            format!("The history limit must be a whole number from 0 to 100, not {text:?}")
        })
}

/// A whole number of seconds within [`SCRIPT_TIMEOUT_SECS`].
pub fn parse_script_timeout(text: &str) -> Result<u32, String> {
    let text = text.trim();
    let (low, high) = (SCRIPT_TIMEOUT_SECS.start(), SCRIPT_TIMEOUT_SECS.end());
    text.parse::<u32>()
        .ok()
        .filter(|n| SCRIPT_TIMEOUT_SECS.contains(n))
        .ok_or_else(|| {
            format!(
                "The script time limit must be whole seconds from {low} to {high}, not {text:?}"
            )
        })
}

/// A whole number of seconds within [`REQUEST_TIMEOUT_SECS`]; blank is 0, no limit.
pub fn parse_request_timeout(text: &str) -> Result<u32, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    let (low, high) = (REQUEST_TIMEOUT_SECS.start(), REQUEST_TIMEOUT_SECS.end());
    text.parse::<u32>()
        .ok()
        .filter(|n| REQUEST_TIMEOUT_SECS.contains(n))
        .ok_or_else(|| {
            format!("The request timeout must be whole seconds from {low} to {high}, not {text:?}")
        })
}

// The size inputs' texts: the zoom in whole percent, the editors and the response body in
// whole px. A font size shows the setting, its size at 100% zoom, so the zoom never moves it.
fn shown_sizes(settings: &Settings) -> (String, String, String) {
    let zoom = (settings.zoom * 100.0).round();
    let at_one = |offset| f32::from(zoom::response_font_size(base_mono(), offset)).round();
    (
        zoom.to_string(),
        at_one(settings.editor_font_offset).to_string(),
        at_one(settings.response_font_offset).to_string(),
    )
}

// The mono size at 100% zoom, which a font size setting is measured from.
fn base_mono() -> f32 {
    zoom::mono_font_size(1.0).into()
}

// Whole percent from 50 to 200, with or without a trailing `%`.
fn parse_zoom(text: &str) -> Result<f32, String> {
    let text = text.trim();
    let digits = text.strip_suffix('%').unwrap_or(text).trim();
    digits
        .parse::<u32>()
        .ok()
        .filter(|n| (50..=200).contains(n))
        .map(|n| n as f32 / 100.0)
        .ok_or_else(|| format!("The zoom must be a whole percent from 50 to 200, not {text:?}"))
}

// Whole px from 8 to 32, stored as the offset from the rounded mono size at 100% zoom. `what`
// names the field in the refusal.
fn parse_font_size(text: &str, what: &str) -> Result<f32, String> {
    let text = text.trim();
    text.parse::<u32>()
        .ok()
        .filter(|n| (8..=32).contains(n))
        .map(|n| n as f32 - base_mono().round())
        .ok_or_else(|| {
            format!("The {what} font size must be a whole px from 8 to 32, not {text:?}")
        })
}

// An input with a reset button beside it; the wrapper carries the id a click targets. The
// press lives on the button, outside the input, so Enter on it resets.
fn with_reset(
    input: impl IntoElement,
    reset_id: &'static str,
    on_reset: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    h_flex().gap(SPACE_1).child(input).child(
        div().id(reset_id).test_support().child(
            ui::icon_button(
                SharedString::from(format!("{reset_id}-button")),
                IconName::Undo2,
                "Reset",
                None,
                cx,
            )
            .key_context(ui::DIALOG_FOOTER_CONTEXT)
            .on_click(on_reset),
        ),
    )
}

/// The Network section's one note on when its settings apply.
pub const NETWORK_NOTE: &str = "Network and cookie settings apply from the next send.";

impl Focusable for PreferencesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PreferencesView {
    // The dialog's sections in display order, each with its rows, controls and notes.
    fn sections(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<PrefsSection> {
        let current = self.settings.read(cx).get().clone();
        let view = cx.entity();
        // Each segmented group shows its table's labels; a click maps the index back
        // through the same table, so the order on screen is the order of the choices.
        let edit = |f: fn(&mut Settings, usize)| {
            let view = view.clone();
            move |ix: &usize, _: &mut Window, cx: &mut App| {
                let ix = *ix;
                view.update(cx, |this, cx| this.edit(|s| f(s, ix), cx));
            }
        };
        let theme = ui::segmented(
            "theme",
            THEMES.map(|(_, label)| label),
            THEMES
                .iter()
                .position(|(c, _)| *c == current.theme)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(c, _)) = THEMES.get(ix) {
                    s.theme = c;
                }
            }),
        );
        // Each theme select comes with the names it offers, for the search. A select shows the
        // saved name only if it is offered for the mode, else the default.
        let theme_select =
            |id: &'static str, name: &'static str, mode: ThemeMode, saved: &Option<String>| {
                let names = theme::choices(mode, cx);
                let selected = saved
                    .as_deref()
                    .and_then(|n| names.iter().position(|c| c.as_ref() == n))
                    .unwrap_or(0);
                let current = names[selected].clone();
                let view = view.clone();
                let picks = names.clone();
                let options = names.clone();
                let select = ui::select(
                    id,
                    name,
                    current,
                    names,
                    selected,
                    move |ix, _, cx| {
                        // The first entry is the bundled default, which is stored as no name.
                        let name = (ix > 0).then(|| picks[ix].to_string());
                        view.update(cx, |this, cx| {
                            this.edit(
                                |s| match mode {
                                    ThemeMode::Light => s.light_theme = name,
                                    ThemeMode::Dark => s.dark_theme = name,
                                },
                                cx,
                            )
                        });
                    },
                    cx,
                );
                (options, select)
            };
        let (light_names, light_theme) = theme_select(
            "light-theme",
            "Light theme",
            ThemeMode::Light,
            &current.light_theme,
        );
        let (dark_names, dark_theme) = theme_select(
            "dark-theme",
            "Dark theme",
            ThemeMode::Dark,
            &current.dark_theme,
        );
        let orientation = ui::segmented(
            "orientation",
            ORIENTATIONS.map(|(_, label)| label),
            ORIENTATIONS
                .iter()
                .position(|(o, _)| *o == current.response_orientation)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(o, _)) = ORIENTATIONS.get(ix) {
                    s.response_orientation = o;
                }
            }),
        );
        let title_bar = ui::segmented(
            "title-bar-mode",
            TITLE_BARS.map(|(_, label)| label),
            TITLE_BARS
                .iter()
                .position(|(c, _)| *c == current.linux_title_bar)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(c, _)) = TITLE_BARS.get(ix) {
                    s.linux_title_bar = c;
                }
            }),
        );
        let editor_keymap = ui::segmented(
            "editor-keymap",
            EDITOR_KEYMAPS.map(|(_, label)| label),
            EDITOR_KEYMAPS
                .iter()
                .position(|(k, _)| *k == current.editor_keymap)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(k, _)) = EDITOR_KEYMAPS.get(ix) {
                    s.editor_keymap = k;
                }
            }),
        );
        let density = ui::segmented(
            "density",
            DENSITIES.map(|(_, label)| label),
            DENSITIES
                .iter()
                .position(|(d, _)| *d == current.density)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(d, _)) = DENSITIES.get(ix) {
                    s.density = d;
                }
            }),
        );
        let updates_enabled = self.updates.as_ref().is_some_and(|u| u.read(cx).enabled());

        let mut appearance = PrefsSection::new("prefs-appearance", "Appearance")
            .about("Theme, layout, zoom, density and the icon strip.")
            .row(
                "pref-theme",
                RowText::new("Theme").options(choice_names(&THEMES)),
                theme,
            )
            .row(
                "pref-light-theme",
                RowText::new("Light theme").options(light_names),
                light_theme,
            )
            .row(
                "pref-dark-theme",
                RowText::new("Dark theme").options(dark_names),
                dark_theme,
            )
            .row(
                "pref-ui-font-family",
                self.font_text(FontRole::Ui, cx)
                    .keywords(["font", "typeface", "family"]),
                self.font_row(FontRole::Ui, &current, cx),
            )
            .row(
                "pref-orientation",
                RowText::new("Response layout").options(choice_names(&ORIENTATIONS)),
                orientation,
            );
        // Only Linux lets the app choose who draws the title bar.
        if cfg!(target_os = "linux") {
            appearance = appearance.row(
                "pref-title-bar",
                RowText::new("Title bar").options(choice_names(&TITLE_BARS)),
                title_bar,
            );
        }
        let appearance = appearance
            .row(
                "pref-zoom",
                "Zoom (%)",
                self.with_error(
                    Field::Zoom,
                    with_reset(
                        self.framed(Field::Zoom, window, cx),
                        "zoom-reset",
                        cx.listener(|this, _, _, cx| {
                            this.reset(Field::Zoom, 1.0, |s, v| s.zoom = v, cx)
                        }),
                        cx,
                    ),
                    cx,
                ),
            )
            .row(
                "pref-density",
                RowText::new("Density").options(choice_names(&DENSITIES)),
                density,
            )
            .row_note("prefs-density-note", DENSITY_NOTE)
            .row(
                "pref-icon-strip",
                "Show the icon strip",
                ui::checkbox("show-icon-strip", current.show_icon_strip).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.show_icon_strip = on, cx)
                    },
                )),
            )
            .row(
                "pref-strip-names",
                RowText::new("Show names in the icon strip").keywords(["labels"]),
                ui::checkbox("strip-names", current.show_strip_names)
                    .disabled(!current.show_icon_strip)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.show_strip_names = on, cx)
                    })),
            );
        let appearance = match current.show_icon_strip {
            true => appearance,
            false => appearance.row_note("prefs-strip-names-note", STRIP_NAMES_NOTE),
        };
        let editor = PrefsSection::new("prefs-editor", "Editor")
            .about("Fonts, wrapping, line numbers and keys in code editors.")
            .row(
                "pref-editor-font-family",
                self.font_text(FontRole::Editor, cx).keywords([
                    "font",
                    "typeface",
                    "family",
                    "monospace",
                ]),
                self.font_row(FontRole::Editor, &current, cx),
            )
            .row(
                "pref-editor-font",
                "Editor font size",
                self.with_error(
                    Field::EditorFont,
                    with_reset(
                        self.framed(Field::EditorFont, window, cx),
                        "editor-font-reset",
                        cx.listener(|this, _, _, cx| {
                            this.reset(Field::EditorFont, 0.0, |s, v| s.editor_font_offset = v, cx)
                        }),
                        cx,
                    ),
                    cx,
                ),
            )
            .row(
                "pref-response-font",
                "Response font size",
                self.with_error(
                    Field::ResponseFont,
                    with_reset(
                        self.framed(Field::ResponseFont, window, cx),
                        "response-font-reset",
                        cx.listener(|this, _, _, cx| {
                            let field = Field::ResponseFont;
                            this.reset(field, 0.0, |s, v| s.response_font_offset = v, cx)
                        }),
                        cx,
                    ),
                    cx,
                ),
            )
            .row(
                "pref-wrap-editors",
                "Wrap long lines in editors",
                ui::checkbox("wrap-editors", current.wrap_editors).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.wrap_editors = on, cx)
                    },
                )),
            )
            .row(
                "pref-line-numbers",
                "Show line numbers",
                ui::checkbox("line-numbers", current.line_numbers).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.line_numbers = on, cx)
                    },
                )),
            )
            .row(
                "pref-editor-keymap",
                RowText::new("Editor key map").options(choice_names(&EDITOR_KEYMAPS)),
                editor_keymap,
            );
        let run_scripts = ui::segmented(
            "run-scripts",
            RUN_SCRIPTS.map(|(_, label)| label),
            RUN_SCRIPTS
                .iter()
                .position(|(c, _)| *c == current.run_scripts)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(c, _)) = RUN_SCRIPTS.get(ix) {
                    s.run_scripts = c;
                }
            }),
        );
        let http_version = ui::segmented(
            "http-version",
            HTTP_VERSIONS.map(|(_, label)| label),
            HTTP_VERSIONS
                .iter()
                .position(|(v, _)| *v == current.http_version)
                .unwrap_or_default(),
            edit(|s, ix| {
                if let Some(&(v, _)) = HTTP_VERSIONS.get(ix) {
                    s.http_version = v;
                }
            }),
        );
        let network = PrefsSection::new("prefs-network", "Network")
            .about("Certificates, limits, proxy and cookies.")
            .row(
                "pref-verify-tls",
                "Verify TLS certificates",
                ui::checkbox("verify-tls", !current.insecure).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let insecure = !*on;
                        this.edit(|s| s.insecure = insecure, cx)
                    },
                )),
            )
            .row(
                "pref-body-cap",
                RowText::new("Largest response to keep").keywords([
                    "body cap",
                    "size limit",
                    "no limit",
                    "MB",
                ]),
                self.field(Field::BodyCap, window, cx),
            )
            .row(
                "pref-request-timeout",
                RowText::new("Request timeout")
                    .keywords(["request", "timeout", "limit", "no limit", "seconds"]),
                self.field(Field::RequestTimeout, window, cx),
            )
            .row(
                "pref-http-version",
                RowText::new("HTTP version").options(choice_names(&HTTP_VERSIONS)),
                http_version,
            )
            .row_note("prefs-http-version-hint", HTTP_VERSION_HINT);
        let network = self
            .proxy_rows(network, &current.proxy, window, cx)
            .row(
                "pref-ca-file",
                RowText::new("CA certificate file (blank for none)").keywords(["Choose"]),
                self.with_error(
                    Field::CaFile,
                    h_flex()
                        .gap(SPACE_1)
                        .child(self.framed(Field::CaFile, window, cx))
                        .child(
                            Button::new("ca-file-choose")
                                .solid_ring(cx)
                                .label("Choose")
                                .key_context(ui::DIALOG_FOOTER_CONTEXT)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.choose_ca_file(window, cx)
                                })),
                        ),
                    cx,
                ),
            )
            .row(
                "pref-keep-default-cas",
                "Also trust the default certificate authorities",
                ui::checkbox("keep-default-cas", current.keep_default_cas).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.keep_default_cas = on, cx)
                    },
                )),
            )
            // The cookie switches reach the live executor directly; the settings above rebuild it.
            .row(
                "pref-store-cookies",
                "Store cookies automatically",
                ui::checkbox("store-cookies", current.store_cookies).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.store_cookies = on, cx);
                        if let Some(exec) = crate::executor::shared(cx) {
                            exec.set_store_cookies(on);
                        }
                    },
                )),
            )
            .row(
                "pref-send-cookies",
                "Send cookies automatically",
                ui::checkbox("send-cookies", current.send_cookies).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.send_cookies = on, cx);
                        if let Some(exec) = crate::executor::shared(cx) {
                            exec.set_send_cookies(on);
                        }
                    },
                )),
            )
            .note("prefs-network-note", NETWORK_NOTE);
        let scripts = PrefsSection::new("prefs-scripts", "Scripts")
            .about("Whether scripts run, and for how long.")
            .row(
                "pref-run-scripts",
                RowText::new("Run scripts").options(choice_names(&RUN_SCRIPTS)),
                run_scripts,
            )
            .row(
                "pref-script-timeout",
                RowText::new("Script time limit")
                    .keywords(["script", "timeout", "limit", "seconds"]),
                self.field(Field::ScriptTimeout, window, cx),
            )
            .note("prefs-scripts-note", "Script settings apply at once.");
        // A build with no update source has nothing to tick or press, so the section is the one
        // line saying so; the stored preference waits for a build that can honour it.
        let updates =
            PrefsSection::new("prefs-updates", "Updates").about("How new versions are found.");
        let updates = if updates_enabled {
            updates
                .row(
                    "pref-auto-check",
                    "Check automatically",
                    ui::checkbox("check-updates", current.check_for_updates).on_click(cx.listener(
                        |this, on: &bool, _, cx| {
                            let on = *on;
                            this.edit(|s| s.check_for_updates = on, cx)
                        },
                    )),
                )
                .row(
                    "pref-check-now",
                    RowText::new("Manual check").keywords(["Check now"]),
                    Button::new("check-updates-now")
                        .solid_ring(cx)
                        .key_context(ui::DIALOG_FOOTER_CONTEXT)
                        .label("Check now")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(updates) = &this.updates {
                                updates.update(cx, |u, cx| u.check_now(cx));
                            }
                        })),
                )
        } else {
            updates.row(
                "pref-updates-unavailable",
                RowText::new("Check for updates")
                    .help(crate::updates::NOT_CONFIGURED)
                    .keywords(["check automatically", "check now"]),
                div()
                    .w_full()
                    .whitespace_normal()
                    .id("updates-disabled")
                    .test_support()
                    .aria_label(crate::updates::NOT_CONFIGURED)
                    .text_size(TEXT_SMALL)
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::updates::NOT_CONFIGURED),
            )
        };
        // Pressing Clear is the ask, so there is no confirm dialog.
        let history = PrefsSection::new("prefs-history", "History")
            .about("Which responses are kept.")
            .row(
                "pref-remember-responses",
                "Remember last responses",
                ui::checkbox("remember-responses", current.remember_responses).on_click(
                    cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.remember_responses = on, cx)
                    }),
                ),
            )
            .row(
                "pref-history-limit",
                "Responses kept per request (0 keeps the latest only)",
                self.field(Field::HistoryLimit, window, cx),
            )
            .row(
                "pref-clear-responses",
                RowText::new("Saved responses").keywords(["Clear saved responses"]),
                Button::new("clear-responses")
                    .solid_ring(cx)
                    .key_context(ui::DIALOG_FOOTER_CONTEXT)
                    .label("Clear saved responses")
                    .on_click(cx.listener(|this, _, window, cx| {
                        const CLEARED: &str = "Saved responses cleared";
                        crate::last_response::clear_all(cx);
                        window.push_toast(ui::info_toast(CLEARED), cx);
                        this.status = Some(CLEARED.into());
                        cx.notify();
                    })),
            );
        let general = PrefsSection::new("prefs-general", "General")
            .about("Saving and tabs.")
            .row(
                "pref-autosave",
                "Save changes automatically",
                ui::checkbox("autosave", current.autosave).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.autosave = on, cx)
                    },
                )),
            )
            .row(
                "pref-preview-tabs",
                "Single clicks open preview tabs",
                ui::checkbox("preview-tabs", current.preview_tabs).on_click(cx.listener(
                    |this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit(|s| s.preview_tabs = on, cx)
                    },
                )),
            );
        let mcp = crate::mcp_prefs::section(self.shell.as_ref(), cx);
        let keyboard = self.keyboard.update(cx, |k, cx| k.section(window, cx));
        vec![
            general, appearance, editor, network, scripts, history, mcp, keyboard, updates,
        ]
    }

    /// The shown section filling the rows' viewport: the first one that shows at least half of
    /// itself or half the viewport, so a thin band of the section above does not count. The
    /// offset is the one this frame paints; the sections keep the last frame's layout.
    fn current_section(&self) -> Option<SharedString> {
        let offset = self.scroll.offset().y;
        if let Some(place) = &self.place
            && place.offset == offset
            && self.shown_sections.contains(&place.section)
        {
            return Some(place.section.clone());
        }
        let view = self.scroll.bounds();
        let (top, height) = (view.top() - offset, view.size.height);
        let filling = (0..self.shown_sections.len()).find(|&ix| {
            self.scroll.bounds_for_item(ix).is_some_and(|b| {
                let shown = b.bottom().min(top + height) - b.top().max(top);
                shown >= b.size.height.min(height) / 2.
            })
        });
        let ix = filling.unwrap_or_else(|| self.scroll.top_item());
        self.shown_sections.get(ix).cloned()
    }

    /// Puts section `ix`'s top at the top of the single column now, rather than at the next
    /// layout, and keeps it the open page until the rows move.
    fn jump_to(&mut self, ix: usize) {
        self.put(ix, 0.);
    }

    // Scrolls the single column to `into` section `ix`, see [`Place`].
    fn put(&mut self, ix: usize, into: f32) {
        let (Some(item), Some(section)) = (
            self.scroll.bounds_for_item(ix),
            self.shown_sections.get(ix).cloned(),
        ) else {
            return self.scroll.scroll_to_top_of_item(ix);
        };
        let (view, max) = (self.scroll.bounds(), self.scroll.max_offset().y);
        let whole = match into < 0. {
            true => view.size.height,
            false => item.size.height,
        };
        let offset = (view.top() - item.top() - whole * into).clamp(-max, px(0.));
        self.scroll
            .set_offset(point(self.scroll.offset().x, offset));
        self.place = Some(Place {
            section,
            into,
            offset,
        });
    }

    /// Whether rows sit below the visible ones, with 1 px of tolerance for rounding at the end.
    fn more_below(&self) -> bool {
        let (offset, max) = (-self.scroll.offset().y, self.scroll.max_offset().y);
        max > px(1.) && offset < max - px(1.)
    }
}

impl Render for PreferencesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A narrow window leaves the room to the rows: the list hides, and every page stands in
        // one column instead. The open page stays in view either way.
        let with_nav = shows_list(window);
        let what = self.shown(with_nav, cx);
        let laid_for = (window.viewport_size().width, window.rem_size());
        let relaid = self.laid_for.replace(laid_for) != Some(laid_for);
        if relaid && what == Shown::All && self.drawn == Some(Shown::All) {
            self.start_restack(false, window, cx);
        }
        if let Some(before) = self.drawn.replace(what.clone())
            && before != what
        {
            // A reveal gives the focus to its row, or to the search, by itself.
            if !self.landing_waits() {
                self.rescue_focus(window, cx);
            }
            match (before, &what) {
                (_, Shown::All) => self.start_restack(true, window, cx),
                // Further typing thins out results that are being read, so they stay put.
                (Shown::Results(_), Shown::Results(_)) => {}
                _ => self.scroll_to_top(),
            }
        }
        match &mut self.restack {
            Some(restack) if what == Shown::All => restack.frames += 1,
            _ => self.restack = None,
        }
        // One pass yields both the rows and the list: what a section has to draw, if it has a
        // part in what is shown, and its entry. The hits are counted from the rows' own texts.
        let searching = matches!(what, Shown::Results(_));
        let mut entries = Vec::new();
        let mut shown = Vec::new();
        self.shown_sections.clear();
        self.pages.clear();
        let tint = cx.theme().list_active;
        let landing = self.revealed.as_mut().map(|revealed| {
            revealed.spot = Rc::default();
            Landing {
                row: revealed.row.clone(),
                focus: self.row_focus.clone(),
                tint: revealed.tint.is_some().then_some(tint),
                spot: Rc::clone(&revealed.spot),
            }
        });
        for section in self.sections(window, cx) {
            let (id, title) = (section.id().clone(), section.title().clone());
            let section = section.landing(landing.clone()).matched(&what);
            let rows = searching.then(|| section.hits());
            if id == "prefs-keyboard" {
                (self.keyboard).update(cx, |k, cx| k.end_unseen(|row| section.holds(row), cx));
            }
            let el = section.drawn();
            self.pages.push(id.clone());
            entries.push(PageEntry {
                open: matches!(&what, Shown::Page(page) if *page == id),
                hits: rows.map(|rows| Hits {
                    rows,
                    drawn: el.is_some(),
                }),
                id: id.clone(),
                title,
            });
            if let Some(el) = el {
                self.shown_sections.push(id);
                shown.push(el);
            }
        }
        // However the open page changed, the list has its entry in sight.
        let listed = with_nav.then(|| self.page.clone());
        if self.listed != listed {
            let ix = self.pages.iter().position(|id| Some(id) == listed.as_ref());
            if let Some(ix) = ix {
                self.nav_scroll.scroll_to_item(ix);
            }
            self.listed = listed;
        }
        let current = self.follow_scroll();
        // The root fills the dialog body, so its box keeps the body's height however few rows
        // the search leaves; the column inside scrolls with the kit's scrollbar.
        // A short room gives the rows the column's top padding and the empty status line, so a
        // heading clears the fade.
        let short = dialog_frame::window_room(window) < resolve(PREFS_SHORT_ROOM, window);
        // The search stands over the list, as wide as its entries.
        let nav = with_nav.then(|| {
            v_flex()
                .flex_none()
                .w(PREFS_NAV_WIDTH)
                .h_full()
                .gap(SPACE_2)
                .when(!short, |el| el.pt(SPACE_3))
                .child(
                    div()
                        .flex_none()
                        .pl(FOCUS_RING_ROOM)
                        .pr(SPACE_4)
                        .child(search_field(&self.search, None, cx)),
                )
                .child(self.page_list(entries, window, cx))
        });
        let column = v_flex()
            .gap(SPACE_4)
            .when(!short, |el| el.pt(SPACE_3))
            .when(shown.is_empty(), |el| {
                el.child(
                    div()
                        .id("prefs-no-match")
                        .test_support()
                        .child("No settings match"),
                )
            })
            .children(shown)
            .when_some(self.error.clone(), |el, error| {
                el.child(div().id("prefs-error").test_support().child(error))
            });
        // The status keeps its line even while empty, so a status appearing never shrinks the
        // scroll area and hides the row that was just clicked; a short room gives it to the rows.
        let status = div()
            .flex_none()
            .pt(SPACE_1)
            .text_size(TEXT_SMALL)
            .text_color(cx.theme().muted_foreground);
        let status = match self.status.clone() {
            Some(text) => status
                .id("prefs-status")
                .test_support()
                .child(text)
                .into_any_element(),
            None if short => div().into_any_element(),
            None => status.child("\u{a0}").into_any_element(),
        };
        let fade_height = scroll_fade_height(self.scroll.bounds().size.height, window);
        // The handle reports the last frame's extent and position, so a search or a jump is
        // seen one frame late, as is a resize or zoom: recheck after this frame and redraw only
        // if an answer changed. The check holds the view weakly so a closed dialog is not kept
        // alive by it.
        let more_below = self.more_below();
        let viewport = self.scroll.bounds().size.height;
        let view = cx.entity().downgrade();
        let spot = landing.map(|l| l.spot).filter(|_| self.landing_waits());
        window.on_next_frame(move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                let kept = this.keep_place(window, cx);
                if let Some(spot) = &spot {
                    this.land(spot, window, cx);
                }
                if kept
                    || this.more_below() != more_below
                    || this.follow_scroll() != current
                    || this.scroll.bounds().size.height != viewport
                {
                    cx.notify();
                }
            });
        });
        let background = cx.theme().background;
        // The scroll column reaches left of the rows by the keyboard list's gutter and pads it
        // back, so that list's ring and highlight draw beside the rows without being clipped.
        let gutter = crate::style::list_gutter(window);
        with_keys(v_flex().id("preferences").test_support(), &cx.entity())
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .text_size(TEXT_UI)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .children(nav)
                    .child(
                        div()
                            .id("preferences-rows")
                            .test_support()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                column
                                    .id("preferences-scroll")
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(-gutter)
                                    .right_0()
                                    .pl(gutter)
                                    // The list's gutter on the right too, so its ring
                                    // stops short of the scrollbar's track.
                                    .pr(SCROLLBAR_GUTTER + gutter)
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll),
                            )
                            .when(more_below, |el| {
                                el.child(
                                    div()
                                        .id("prefs-scroll-fade")
                                        .test_support()
                                        .absolute()
                                        .left_0()
                                        .right(SCROLLBAR_GUTTER)
                                        .bottom_0()
                                        .h(fade_height)
                                        .bg(linear_gradient(
                                            180.,
                                            linear_color_stop(background.opacity(0.), 0.),
                                            linear_color_stop(background, 1.),
                                        )),
                                )
                            })
                            .child(
                                div().absolute().inset_0().child(
                                    Scrollbar::vertical(&self.scroll)
                                        .mode(ScrollbarMode::Always)
                                        .viewport_from_layout(),
                                ),
                            ),
                    ),
            )
            .child(status)
    }
}

/// Scrolls the Preferences rows the least distance that brings `top` to `end`, as last painted,
/// into view above the bottom fade; `top` wins when both do not fit.
pub fn scroll_into_view(scroll: &ScrollHandle, top: Pixels, end: Pixels, window: &Window) {
    let (view, offset) = (scroll.bounds(), scroll.offset());
    let bottom = view.bottom() - scroll_fade_height(view.size.height, window);
    let by = if top < view.top() {
        view.top() - top
    } else if end > bottom {
        (bottom - end).max(view.top() - top)
    } else {
        return;
    };
    let y = (offset.y + by).clamp(-scroll.max_offset().y, px(0.));
    scroll.set_offset(point(offset.x, y));
}

/// How tall the fade over the bottom of the Preferences rows is in a `viewport` that tall:
/// never more than a quarter of it.
pub fn scroll_fade_height(viewport: Pixels, window: &Window) -> Pixels {
    resolve(SCROLL_FADE_HEIGHT, window).min(viewport / 4.)
}

/// What a search finds on one page: its matching rows, and whether the page draws anything.
#[derive(Clone, Copy)]
struct Hits {
    rows: usize,
    drawn: bool,
}

/// One entry of the page list; `hits` is set during a search.
struct PageEntry {
    id: SharedString,
    title: SharedString,
    open: bool,
    hits: Option<Hits>,
}

impl PageEntry {
    // What a screen reader says: the title, and during a search what it finds there.
    fn name(&self) -> SharedString {
        let title = &self.title;
        match self.hits {
            None => title.clone(),
            Some(Hits { rows: 1, .. }) => format!("{title}, 1 match").into(),
            Some(Hits { rows: 0, drawn }) if drawn => format!("{title}, found in its note").into(),
            Some(Hits { rows: 0, .. }) => format!("{title}, no matches").into(),
            Some(Hits { rows, .. }) => format!("{title}, {rows} matches").into(),
        }
    }
}

fn page_icon(page: &str) -> IconName {
    match page {
        "prefs-appearance" => IconName::Palette,
        "prefs-editor" => IconName::CodeXml,
        "prefs-network" => IconName::Network,
        "prefs-scripts" => IconName::SquareTerminal,
        "prefs-history" => IconName::RotateCcwClock,
        "prefs-mcp" => IconName::Bot,
        "prefs-keyboard" => IconName::Command,
        "prefs-updates" => IconName::RefreshCw,
        _ => IconName::Settings,
    }
}

// Whether `window` is wide enough for the page list, which then has the search over it.
fn shows_list(window: &Window) -> bool {
    window.viewport_size().width >= resolve(PREFS_ONE_COLUMN_BELOW, window)
}

// The search box, drawn over the list or beside the title. Its text and focus are the state's,
// so both survive the move from one place to the other.
fn search_field(
    search: &Entity<InputState>,
    hint: Option<Kbd>,
    cx: &App,
) -> impl IntoElement + use<> {
    ui::padded_input(
        Input::new(search)
            .id("prefs-search")
            .bg(ui::field_fill(false, cx))
            .when_some(hint, |input, kbd| {
                input.suffix(div().id("prefs-search-kbd").test_support().child(kbd))
            }),
        search,
    )
}

/// Puts the Preferences key context and its key actions on `el`, dispatching to `view`. Both
/// the body and the title row carry it, since the search box can sit in either.
fn with_keys<E: InteractiveElement>(el: E, view: &Entity<PreferencesView>) -> E {
    // Body zoom is unreachable from the dialog, so the zoom keys always act on the app.
    let app = ZoomTarget::App;
    let (focus, clear, pressed) = (view.clone(), view.clone(), view.clone());
    el.key_context(KEY_CONTEXT)
        .capture_any_mouse_down(move |_, _, cx| pressed.update(cx, |this, cx| this.end_tint(cx)))
        .on_action(move |_: &ZoomIn, _, cx| zoom::apply_step(app, ZoomStep::In, cx))
        .on_action(move |_: &ZoomOut, _, cx| zoom::apply_step(app, ZoomStep::Out, cx))
        .on_action(move |_: &ResetZoom, _, cx| zoom::apply_step(app, ZoomStep::Reset, cx))
        .on_action(move |_: &FocusPreferencesSearch, window, cx| {
            let search = focus.read(cx).search.clone();
            search.read(cx).focus_handle(cx).focus(window, cx);
        })
        // An empty search lets Escape fall through to the kit's Dialog binding, which closes.
        .on_action(move |_: &ClearPreferencesSearch, window, cx| {
            if clear.read(cx).search.read(cx).value().is_empty() {
                cx.propagate();
                return;
            }
            clear.update(cx, |this, cx| this.set_query("", window, cx));
        })
}

/// Opens the "Preferences" dialog over `window` and returns its body; does nothing and
/// returns `None` before `app::start` has set up the settings.
pub fn open(window: &mut Window, cx: &mut App) -> Option<Entity<PreferencesView>> {
    let state = cx.try_global::<AppState>()?;
    let settings = state.settings.clone();
    let shell = crate::mcp_prefs::shell_of(window, cx);
    let view = cx.new(|cx| {
        let mut view = PreferencesView::new(settings, window, cx);
        view.shell = shell;
        view
    });
    let dialog_view = view.clone();
    let search = view.read(cx).search.clone();
    // Enter commits the focused input; the dialog's own Enter confirm must not close it.
    crate::ui::open_dialog(window, cx, move |d, window, cx| {
        // The kit's title is body-sized, the same as a section heading, with a 1.25 relative
        // line height; ours outranks it in size and in line box.
        let title = div()
            .id("prefs-title")
            .test_support()
            .text_size(TEXT_TITLE)
            .line_height(relative(1.5))
            .font_weight(FontWeight::SEMIBOLD)
            .child("Preferences");
        // Without the list the search stands here. It names its focus chord inside the box, as
        // the sidebar filter does, unless the row is too narrow for both the hint and the placeholder.
        let (narrow, watch) =
            ui::narrower_than("prefs-title-row".into(), PREFS_SEARCH_HINT_ROOM, window, cx);
        let search_hint = (!narrow)
            .then(|| Kbd::binding_for_action(&FocusPreferencesSearch, Some(KEY_CONTEXT), window))
            .flatten();
        // The absolute close button sits over the title row's right end; the padding keeps
        // the search box clear of it.
        let title_row = with_keys(h_flex(), &dialog_view)
            .relative()
            .w_full()
            .justify_between()
            .gap(SPACE_4)
            .pr(SPACE_5)
            .child(title)
            .when(!shows_list(window), |row| {
                row.child(
                    div()
                        .w(FORM_INPUT_WIDTH)
                        .child(search_field(&search, search_hint, cx)),
                )
            })
            .child(watch);
        // A fixed height the search cannot shrink, cut to the room above the status bar.
        // Below 100% the kit's px chrome does not shrink, so it is added back to the zoomed
        // height, never past the 100% height.
        let room = dialog_frame::window_room(window);
        let (zoomed, full) = (
            resolve(PREFS_DIALOG_HEIGHT, window),
            at_zoom(PREFS_DIALOG_HEIGHT, 1.0),
        );
        let height = if zoomed >= full {
            zoomed
        } else {
            (zoomed + PREFS_DIALOG_CHROME).min(full)
        };
        ui::with_close(dialog_frame::place(d, window), title_row)
            .width(resolve(PREFS_DIALOG_WIDTH, window))
            .h(height.min(room))
            // As content rather than a child, the view fills the body instead of sitting in
            // the kit's scroll area at its natural height.
            .content({
                let view = dialog_view.clone();
                move |c, _, _| c.min_h_0().child(view.clone())
            })
            .on_ok(|_, _, _| false)
            // Escape, the close button and the backdrop all end here: what was typed but not
            // confirmed is committed, and each refused field is named in a warning.
            .on_close({
                let view = dialog_view.clone();
                move |_, window, cx| {
                    view.update(cx, |v, cx| v.commit_all(window, cx));
                    for warning in view.read(cx).unsaved() {
                        window.push_toast(crate::ui::warning_toast(warning), cx);
                    }
                }
            })
    });
    // `open_dialog` focused the kit's host above our view. The search takes the keys instead,
    // so typing finds a setting at once and the Preferences keys work from the start.
    let search = view.read(cx).search.read(cx).focus_handle(cx);
    window.focus(&search, cx);
    Some(view)
}

/// Opens Preferences at the setting with row id `row`; an unknown id opens General.
pub fn open_at(row: &str, window: &mut Window, cx: &mut App) -> Option<Entity<PreferencesView>> {
    let view = open(window, cx)?;
    let found = view.update(cx, |view, cx| view.reveal(row, window, cx));
    debug_assert!(found, "no Preferences row answers to {row}");
    Some(view)
}

/// A link under a form's note that opens Preferences at row `row`.
pub fn open_link(id: &'static str, row: &'static str, cx: &App) -> impl IntoElement + use<> {
    let button = Button::new(id)
        .solid_ring(cx)
        .link()
        .label("Open in Preferences")
        .on_click(move |_, window, cx| {
            open_at(row, window, cx);
        });
    ui::form_under(SharedString::from(format!("{id}-row")), button)
}
