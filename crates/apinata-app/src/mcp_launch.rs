//! The consent question shown before a stdio MCP item starts a local program: the command
//! line as rows shown whole, the choices, and the approvals remembered for a collection.

use std::path::Path;

use apinata_core::{
    LaunchConsent, McpLaunch, McpTarget, ScriptTrust, is_hidden_char, is_variation_selector,
};

use crate::confirm::{Ask, Choice};

/// The id of the choice that runs and remembers the command line.
pub const ALWAYS: &str = "mcp-launch-always";
/// The id of the choice that runs the command line this once.
pub const ONCE: &str = "mcp-launch-once";
/// The id of the choice that does not run it.
pub const CANCEL: &str = "mcp-launch-cancel";

/// One part of the command line: what it is, its value, and where the value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRow {
    /// What the part is, such as "Program" or "Env PATH".
    pub label: String,
    /// The part's value, shown whole.
    pub value: String,
    /// Where the value came from, when it read variables.
    pub note: Option<String>,
    /// A warning shown under the row, set when its hidden value makes the program load or run code.
    pub warning: Option<String>,
}

impl LaunchRow {
    /// A row of `label`, `value` and `note`, taken as given.
    pub fn new(label: &str, value: &str, note: Option<&str>) -> LaunchRow {
        LaunchRow {
            label: label.to_owned(),
            value: value.to_owned(),
            note: note.map(str::to_owned),
            warning: None,
        }
    }
}

/// The warning under an env row whose hidden value makes the program load or run code.
pub const CODE_WARNING: &str =
    "This value is hidden and makes the program load or run code from it";

/// Whether any of `rows` carries a warning.
pub fn warned(rows: &[LaunchRow]) -> bool {
    rows.iter().any(|r| r.warning.is_some())
}

/// Leads a summary that names one env name.
pub const SUMMARY_ONE: &str = "A hidden value makes the program load or run code: ";
/// Leads a summary that names several.
pub const SUMMARY_MANY: &str = "Hidden values make the program load or run code: ";

/// One line naming the env rows of `rows` that warn, or None when none warns.
pub fn warning_summary(rows: &[&LaunchRow]) -> Option<String> {
    // Names are cut by chars so a multibyte name never splits; repeats across groups count once.
    let mut names: Vec<String> = Vec::new();
    for row in rows.iter().filter(|r| r.warning.is_some()) {
        let name = row.label.strip_prefix("Env ").unwrap_or(&row.label);
        let cut = if name.chars().nth(40).is_some() {
            format!("{}…", name.chars().take(40).collect::<String>())
        } else {
            name.to_owned()
        };
        if !names.contains(&cut) {
            names.push(cut);
        }
    }
    if names.is_empty() {
        return None;
    }
    let lead = if names.len() == 1 {
        SUMMARY_ONE
    } else {
        SUMMARY_MANY
    };
    let mut text = format!("{lead}{}", names[..names.len().min(3)].join(", "));
    if names.len() > 3 {
        text.push_str(&format!(", and {} more", names.len() - 3));
    }
    Some(text)
}

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAnswer {
    /// Run it and remember the approval.
    Always,
    /// Run it this once.
    Once,
    /// Do not run it.
    Cancel,
}

/// `text` on one line and uncut: a backslash doubled, \n, \r, \t as their escapes; other
/// hidden characters and variation selectors as U+FFFD.
pub fn launch_text(text: &str) -> String {
    // Doubling the backslash first keeps a typed "\n" apart from an escaped line break.
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if is_hidden_char(c) || is_variation_selector(c) => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Program, "Argument {n}" per arg, "Working directory", then "Env {NAME}" per env row in
/// `launch.env()` order; labels and values pass `launch_text`; a secret row shows `****`
/// and notes "secret, from {{a}}, {{b}}", a plain row with variables "from {{a}}", others none.
pub fn launch_rows(launch: &McpLaunch) -> Vec<LaunchRow> {
    let row = |label: &str, value: &str, note: Option<String>| LaunchRow {
        label: launch_text(label),
        value: launch_text(value),
        note,
        warning: None,
    };
    let mut rows = vec![row("Program", launch.program(), None)];
    for (ix, arg) in launch.args().iter().enumerate() {
        rows.push(row(&format!("Argument {}", ix + 1), arg, None));
    }
    let cwd = launch.cwd().display().to_string();
    rows.push(row("Working directory", &cwd, None));
    for var in launch.env() {
        // The note names each variable the value read, so a secret's source is visible
        // beside the value it supplied.
        let from = var
            .variables
            .iter()
            .map(|v| format!("{{{{{}}}}}", launch_text(v)))
            .collect::<Vec<_>>()
            .join(", ");
        let note = match (var.secret, from.is_empty()) {
            (true, true) => Some("secret".to_owned()),
            (true, false) => Some(format!("secret, from {from}")),
            (false, false) => Some(format!("from {from}")),
            (false, true) => None,
        };
        // The question can be on a shared screen, so a secret never shows, as in the CLI.
        let value = if var.secret { "****" } else { &var.value };
        let mut env_row = row(&format!("Env {}", var.name), value, note);
        // Core judges the name and the masking, so every shell warns on the same rows.
        env_row.warning = var.hides_code().then(|| CODE_WARNING.to_owned());
        rows.push(env_row);
    }
    rows
}

/// The question's explanation under its title.
const DETAIL: &str = "This MCP request starts the program below on your computer, with your \
    user's access. Approve it only if you trust where this collection came from. Approval \
    covers exactly this command line. The files it reads, and which program PATH finds, can \
    still change.";

/// The question about `rows`; Always is offered only when `always`, and a warned row styles
/// the allows as danger. Don't run is last, default and cancel.
pub fn launch_ask(always: bool, rows: &[LaunchRow]) -> Ask {
    let danger = warned(rows);
    let choice = |id: &'static str, label: &'static str, allow: bool| Choice {
        id,
        label: label.into(),
        danger: allow && danger,
    };
    let mut choices = Vec::new();
    if always {
        choices.push(choice(ALWAYS, "Always allow", true));
    }
    choices.push(choice(ONCE, "Allow once", true));
    choices.push(choice(CANCEL, "Don't run", false));
    let last = choices.len() - 1;
    Ask {
        title: "Run this local command?".into(),
        detail: Some(DETAIL.into()),
        choices,
        default: last,
        cancel: last,
    }
}

/// The answer chosen index `index` of `ask` means; anything unknown is Cancel.
pub fn answer_of(ask: &Ask, index: usize) -> LaunchAnswer {
    match ask.choices.get(index).map(|c| c.id) {
        Some(ALWAYS) => LaunchAnswer::Always,
        Some(ONCE) => LaunchAnswer::Once,
        _ => LaunchAnswer::Cancel,
    }
}

/// The recorded consent for `target` under `root`, or `None` (no path, unreadable file, or
/// not recorded).
pub fn approved(trust: Option<&Path>, root: &Path, target: &McpTarget) -> Option<LaunchConsent> {
    ScriptTrust::load(trust?).ok()?.launch_consent(root, target)
}

/// Records `target` for `root` under the trust file's lock and returns its consent; an
/// unreadable or unwritable file is an error and is left as it was.
pub fn remember(trust: &Path, root: &Path, target: &McpTarget) -> Result<LaunchConsent, String> {
    ScriptTrust::update(trust, |t| t.approve_launch(root, target))
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    ScriptTrust::load(trust)
        .map_err(|e| e.to_string())?
        .launch_consent(root, target)
        .ok_or_else(|| "the approval was written but could not be read back".to_owned())
}
