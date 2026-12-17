//! The Preferences pickers for the interface and editor font families: the installed font
//! list, listed once per process, and what each picker shows for the saved choice.

use std::rc::Rc;

use gpui_kit::component::select::{SearchableVec, SelectState};
use gpui_kit::{App, Global, SharedString, Task};

use crate::settings::Settings;
use crate::theme;

/// A searchable list of font families whose first entry is the theme's default.
pub type FontSelect = SelectState<SearchableVec<SharedString>>;

/// The installed families, kept once listed: listing scans every font on the machine.
struct FontNames(Rc<[SharedString]>);

impl Global for FontNames {}

/// Which of the two font choices a picker edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontRole {
    /// The interface text.
    Ui,
    /// The code editors and the response body.
    Editor,
}

impl FontRole {
    /// The picker's element id.
    pub fn id(self) -> &'static str {
        match self {
            FontRole::Ui => "ui-font-family",
            FontRole::Editor => "editor-font-family",
        }
    }

    /// The row's label.
    pub fn label(self) -> &'static str {
        match self {
            FontRole::Ui => "Interface font",
            FontRole::Editor => "Editor font",
        }
    }

    /// The id of the picker's reset button.
    pub fn reset_id(self) -> &'static str {
        match self {
            FontRole::Ui => "ui-font-family-reset",
            FontRole::Editor => "editor-font-family-reset",
        }
    }

    /// The id of the note under the picker.
    pub fn hint_id(self) -> &'static str {
        match self {
            FontRole::Ui => "ui-font-family-hint",
            FontRole::Editor => "editor-font-family-hint",
        }
    }

    /// The saved family, `None` for the theme's.
    pub fn saved(self, settings: &Settings) -> Option<&str> {
        match self {
            FontRole::Ui => settings.ui_font.as_deref(),
            FontRole::Editor => settings.editor_font.as_deref(),
        }
    }

    /// Stores `family` as the choice; `None` follows the theme.
    pub fn store(self, settings: &mut Settings, family: Option<String>) {
        match self {
            FontRole::Ui => settings.ui_font = family,
            FontRole::Editor => settings.editor_font = family,
        }
    }

    /// The active theme's own family for this role.
    pub fn theme_family(self, cx: &App) -> SharedString {
        let (ui, mono) = theme::theme_families(cx);
        match self {
            FontRole::Ui => ui,
            FontRole::Editor => mono,
        }
    }
}

/// The picker's first entry, which stands for the theme's `family`.
pub fn default_label(family: &str) -> SharedString {
    format!("Default ({family})").into()
}

/// The note under a picker whose saved family is not installed, naming the one drawn instead.
pub fn missing_hint(role: FontRole, settings: &Settings, cx: &App) -> Option<SharedString> {
    let default = role.theme_family(cx);
    let saved = role.saved(settings)?;
    let drawn = theme::effective_family(Some(saved), &default, |f| theme::family_installed(f, cx));
    (drawn.as_ref() != saved).then(|| format!("Not installed; using {drawn}").into())
}

/// The installed families if already listed in this process.
pub fn listed(cx: &App) -> Option<Rc<[SharedString]>> {
    cx.try_global::<FontNames>().map(|n| Rc::clone(&n.0))
}

/// Lists the installed families off the UI thread, hidden ones (a leading dot) left out.
pub fn list(cx: &App) -> Task<Vec<SharedString>> {
    let text_system = std::sync::Arc::clone(cx.text_system());
    cx.background_executor().spawn(async move {
        let names = text_system.all_font_names();
        names
            .into_iter()
            .filter(|n| !n.is_empty() && !n.starts_with('.'))
            .map(SharedString::from)
            .collect()
    })
}

/// Keeps `names` as the process's font list and returns it shared.
pub fn keep(names: Vec<SharedString>, cx: &mut App) -> Rc<[SharedString]> {
    let names: Rc<[SharedString]> = names.into();
    cx.set_global(FontNames(Rc::clone(&names)));
    names
}
