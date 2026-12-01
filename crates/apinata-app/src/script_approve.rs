//! Approving and granting the script texts the app's own editors save: agent-driven sends
//! may run them, and granted collections run them with packages and files.

use std::path::Path;

use apinata_core::{ScriptTrust, script_code, script_hash};
use gpui_kit::App;

use crate::app::AppState;

/// A script text typed and saved in an editor, with the `script_code` its editor held when
/// its text was last replaced by a load (empty when it never was).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedScript {
    /// The editor's text as saved.
    pub text: String,
    /// The `script_code` of the text the editor's last replacing load brought.
    pub baseline: String,
}

impl SavedScript {
    /// A saved `text` edited from `baseline`.
    pub fn new(text: impl Into<String>, baseline: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            baseline: baseline.into(),
        }
    }
}

/// Approves, for the collection at `root`, every non-empty text in `scripts`, and grants
/// those [`record`] finds were edited from an empty or granted baseline, in the script trust
/// file `AppState`'s approvals name. Off the UI thread; does nothing without `AppState` or a
/// trust path, and never writes a file that failed to load. Never changes the decision.
pub fn approve_saved(root: &Path, scripts: Vec<SavedScript>, cx: &mut App) {
    let scripts: Vec<SavedScript> = scripts
        .into_iter()
        .filter(|s| !script_code(&s.text).is_empty())
        .collect();
    if scripts.is_empty() {
        return;
    }
    let Some(path) = cx
        .try_global::<AppState>()
        .and_then(|s| s.approvals.read(cx).script_trust().map(Path::to_path_buf))
    else {
        return;
    };
    let root = root.to_path_buf();
    cx.background_executor()
        .spawn(async move { record(&path, &root, &scripts) })
        .detach();
}

/// Records `scripts` for `root` in the trust file at `path`, under its lock so entries
/// written elsewhere survive. A text is granted when its baseline is empty, or the baseline's
/// or the text's own hash is granted at that moment; otherwise it is only approved, so an
/// edit to a text someone else wrote never vouches for that text's packages and files.
/// Empty texts are skipped and a store that fails to load is never overwritten.
pub fn record(path: &Path, root: &Path, scripts: &[SavedScript]) {
    let _ = ScriptTrust::update(path, |store| {
        let granted = store.granted(root);
        for s in scripts {
            let code = script_code(&s.text);
            if code.is_empty() {
                continue;
            }
            let hash = script_hash(code);
            let baseline = script_code(&s.baseline);
            let vouched = baseline.is_empty()
                || granted.contains(&script_hash(baseline))
                || granted.contains(&hash);
            if vouched {
                store.grant(root, [hash]);
            } else {
                store.approve(root, [hash]);
            }
        }
    });
}
