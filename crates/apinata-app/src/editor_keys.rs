//! The key maps of the code editors. [`EditorKeys`] follows the Preferences choice for one
//! editor: it feeds Vim's Normal mode from a keystroke interceptor, and for Emacs and
//! Sublime it only names a key context, so plain bindings in that context reach the editor's
//! own actions or the line actions here.

use std::ops::Range;

use gpui_kit::component::input::{
    Copy, Cut, Delete, DeleteToNextWordEnd, DeleteToPreviousWordStart, EditorState, Escape,
    MoveDown, MoveEnd, MoveHome, MoveLeft, MovePageDown, MovePageUp, MoveRight, MoveToNextWord,
    MoveToPreviousWord, MoveUp, Paste, Undo,
};
use gpui_kit::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable as _, InteractiveElement,
    KeyBinding, KeyContext, KeystrokeEvent, Subscription, WeakEntity, Window, actions,
};

use crate::settings::EditorKeymap;
use crate::text_edit::{self, TextEdit};
use crate::vim::{EnterNormal, KEY_CONTEXT as VIM_CONTEXT, VimMode, VimOp, VimState};

/// The key context around a code editor while the Emacs key map is on.
pub const EMACS_CONTEXT: &str = "EmacsEditor";

/// The key context around a code editor while the Sublime key map is on.
pub const SUBLIME_CONTEXT: &str = "SublimeEditor";

actions!(
    editor_keys,
    [
        /// Cuts from the caret to the line's end, or the newline at the end; kills in a row
        /// gather on the clipboard.
        KillLine,
        /// Copies the selected lines above themselves.
        DuplicateLines,
        /// Removes the selected lines.
        DeleteLines,
        /// Swaps the selected lines with the line above.
        MoveLinesUp,
        /// Swaps the selected lines with the line below.
        MoveLinesDown,
        /// Joins the selected lines, or the caret's line with the next.
        JoinLines,
        /// Selects the caret's whole line, one more line on each repeat.
        SelectLines,
        /// Selects the word at the caret, then adds a cursor on the next match of the selection.
        SelectNextOccurrence,
    ]
);

/// The Emacs and Sublime chords. They bind at the editor's own depth and come after the
/// kit's keys and the app's commands, so inside an editor they win both; Save keeps its chord.
pub fn bindings() -> Vec<KeyBinding> {
    let emacs = format!("{EMACS_CONTEXT} > Input");
    let e = Some(emacs.as_str());
    let mut b = vec![
        KeyBinding::new("ctrl-a", MoveHome, e),
        KeyBinding::new("ctrl-e", MoveEnd, e),
        KeyBinding::new("ctrl-f", MoveRight, e),
        KeyBinding::new("ctrl-b", MoveLeft, e),
        KeyBinding::new("ctrl-n", MoveDown, e),
        KeyBinding::new("ctrl-p", MoveUp, e),
        KeyBinding::new("alt-f", MoveToNextWord, e),
        KeyBinding::new("alt-b", MoveToPreviousWord, e),
        KeyBinding::new("ctrl-d", Delete, e),
        KeyBinding::new("alt-d", DeleteToNextWordEnd, e),
        KeyBinding::new("alt-backspace", DeleteToPreviousWordStart, e),
        KeyBinding::new("ctrl-k", KillLine, e),
        KeyBinding::new("ctrl-y", Paste, e),
        KeyBinding::new("ctrl-w", Cut, e),
        KeyBinding::new("alt-w", Copy, e),
        KeyBinding::new("ctrl-/", Undo, e),
        KeyBinding::new("ctrl-v", MovePageDown, e),
        KeyBinding::new("alt-v", MovePageUp, e),
        KeyBinding::new("ctrl-g", Escape, e),
    ];
    // Sublime's chords follow its own platform split: Cmd on macOS, Ctrl elsewhere.
    let sublime = format!("{SUBLIME_CONTEXT} > Input");
    let s = Some(sublime.as_str());
    let (duplicate, up, down, join, select, next) = if cfg!(target_os = "macos") {
        (
            "cmd-shift-d",
            "ctrl-cmd-up",
            "ctrl-cmd-down",
            "cmd-j",
            "cmd-l",
            "cmd-d",
        )
    } else {
        (
            "ctrl-shift-d",
            "ctrl-shift-up",
            "ctrl-shift-down",
            "ctrl-j",
            "ctrl-l",
            "ctrl-d",
        )
    };
    b.extend([
        KeyBinding::new(duplicate, DuplicateLines, s),
        KeyBinding::new("ctrl-shift-k", DeleteLines, s),
        KeyBinding::new(up, MoveLinesUp, s),
        KeyBinding::new(down, MoveLinesDown, s),
        KeyBinding::new(join, JoinLines, s),
        KeyBinding::new(select, SelectLines, s),
        KeyBinding::new(next, SelectNextOccurrence, s),
    ]);
    b
}

// The last kill: where the caret stood and how long the text was right after it. A kill from
// the same spot in an unchanged text continues it.
struct Kill {
    cursor: usize,
    len: usize,
    text: String,
}

// The text Select next occurrence searches for and where its last match ended.
struct NextMatch {
    needle: String,
    after: usize,
}

/// The key map of one code editor, following Preferences.
pub struct EditorKeys {
    editor: WeakEntity<EditorState>,
    focus: FocusHandle,
    keymap: EditorKeymap,
    vim: Option<VimState>,
    kill: Option<Kill>,
    next_match: Option<NextMatch>,
    _subs: Vec<Subscription>,
}

impl EditorKeys {
    /// Follows the Preferences key map for `editor`, reading Vim keys while it holds focus.
    pub fn new(editor: &Entity<EditorState>, cx: &mut Context<Self>) -> Self {
        let this = cx.entity().downgrade();
        let mut subs = vec![cx.intercept_keystrokes(move |event, window, cx| {
            if let Some(this) = this.upgrade() {
                this.update(cx, |keys, cx| keys.intercept(event, window, cx));
            }
        })];
        if let Some(app) = cx.try_global::<crate::app::AppState>() {
            let settings = app.settings.clone();
            subs.push(cx.observe(&settings, |keys, _, cx| {
                let keymap = crate::settings::editor_keymap(cx);
                keys.set_keymap(keymap, cx);
            }));
        }
        let keymap = crate::settings::editor_keymap(cx);
        EditorKeys {
            editor: editor.downgrade(),
            focus: editor.read(cx).focus_handle(cx),
            keymap,
            vim: (keymap == EditorKeymap::Vim).then(VimState::new),
            kill: None,
            next_match: None,
            _subs: subs,
        }
    }

    /// The key map in force.
    pub fn keymap(&self) -> EditorKeymap {
        self.keymap
    }

    /// The editor's Vim mode, or `None` while the key map is not Vim.
    pub fn mode(&self) -> Option<VimMode> {
        self.vim.as_ref().map(VimState::mode)
    }

    /// Switches the key map; Vim starts in Normal mode, and a repeat keeps the current mode.
    pub fn set_keymap(&mut self, keymap: EditorKeymap, cx: &mut Context<Self>) {
        if keymap != self.keymap {
            self.keymap = keymap;
            self.vim = (keymap == EditorKeymap::Vim).then(VimState::new);
            self.kill = None;
            self.next_match = None;
            cx.notify();
        }
    }

    // In Normal mode every unmodified key except Escape and the arrow-like keys is a command,
    // so none of them reaches the editor; modified keys stay with the app's shortcuts.
    fn intercept(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.vim.as_mut() else {
            return;
        };
        if state.mode() != VimMode::Normal || !self.focus.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let key = match keystroke.key.as_str() {
            "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown" => return,
            "escape" => {
                state.feed("escape", "", 0);
                return;
            }
            name => keystroke
                .key_char
                .clone()
                .filter(|c| c.chars().count() == 1)
                .unwrap_or_else(|| name.to_string()),
        };
        cx.stop_propagation();
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let (text, cursor) = read(&editor, cx);
        let before = state.mode();
        let mut ops = state.feed(&key, &text, cursor);
        // A read-only editor takes motions only: a command that edits, undoes or enters Insert
        // mode is dropped whole, moves included, and leaves Normal mode with nothing pending.
        let edits =
            state.mode() != VimMode::Normal || ops.iter().any(|op| !matches!(op, VimOp::MoveTo(_)));
        if edits && !editor.read(cx).is_editable() {
            *state = VimState::new();
            ops.clear();
        }
        let changed = state.mode() != before;
        apply(&editor, ops, window, cx);
        if changed {
            cx.notify();
        }
    }

    /// Returns to Normal mode from Insert mode; does nothing in Normal mode or outside Vim.
    pub fn leave_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.vim.as_mut() else {
            return;
        };
        if state.mode() != VimMode::Insert {
            return;
        }
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let (text, cursor) = read(&editor, cx);
        let ops = state.leave_insert(&text, cursor);
        apply(&editor, ops, window, cx);
        cx.notify();
    }

    fn kill_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade().filter(|e| e.read(cx).is_editable()) else {
            return;
        };
        let (text, cursor) = read(&editor, cx);
        let Some(range) = text_edit::kill_range(&text, cursor) else {
            return;
        };
        let mut killed = match self.kill.take() {
            Some(last) if last.cursor == cursor && last.len == text.len() => last.text,
            _ => String::new(),
        };
        killed.push_str(&text[range.clone()]);
        cx.write_to_clipboard(ClipboardItem::new_string(killed.clone()));
        let len = text.len() - range.len();
        apply(&editor, vec![edit(range, "", cursor)], window, cx);
        self.kill = Some(Kill {
            cursor,
            len,
            text: killed,
        });
    }

    // Line edits act on the active selection and replace in one step, so one undo reverts them.
    fn edit_lines(&mut self, make: LineEdit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade().filter(|e| e.read(cx).is_editable()) else {
            return;
        };
        let (text, sel) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let Some(change) = make(&text, sel) else {
            return;
        };
        editor.update(cx, |e, cx| {
            e.set_selected_range(change.range, cx);
            e.replace(change.text, window, cx);
            e.set_selected_range(change.select, cx);
        });
    }

    fn select_lines(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        editor.update(cx, |e, cx| {
            let lines = text_edit::select_lines(e.value().as_ref(), e.selected_range());
            e.set_selected_range(lines, cx);
        });
    }

    // An empty selection first grows to its word; a selection then gains a cursor on its next
    // match, searching on from the last match found.
    fn select_next(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        let (text, sel) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        if sel.is_empty() {
            let word = text_edit::word_at(&text, sel.start);
            if !word.is_empty() {
                self.next_match = Some(NextMatch {
                    needle: text[word.clone()].to_string(),
                    after: word.end,
                });
                editor.update(cx, |e, cx| e.set_selected_range(word, cx));
            }
            return;
        }
        let needle = &text[sel.clone()];
        let after = match &self.next_match {
            Some(last) if last.needle == needle && last.after <= text.len() => last.after,
            _ => sel.end,
        };
        let Some(found) = text_edit::next_occurrence(&text, needle, after) else {
            return;
        };
        self.next_match = Some(NextMatch {
            needle: needle.to_string(),
            after: found.end,
        });
        editor.update(cx, |e, cx| e.add_selection(found, cx));
    }
}

fn read(editor: &Entity<EditorState>, cx: &App) -> (String, usize) {
    let e = editor.read(cx);
    (e.value().to_string(), e.cursor())
}

fn edit(range: Range<usize>, text: &str, cursor: usize) -> VimOp {
    VimOp::Edit {
        range,
        text: text.to_string(),
        cursor,
    }
}

// Edits go through the editor's own replace, one undo step each; a read-only editor only moves.
fn apply(editor: &Entity<EditorState>, ops: Vec<VimOp>, window: &mut Window, cx: &mut App) {
    for op in ops {
        match op {
            VimOp::MoveTo(at) => editor.update(cx, |e, cx| e.set_selected_range(at..at, cx)),
            VimOp::Edit {
                range,
                text,
                cursor,
            } => editor.update(cx, |e, cx| {
                if e.is_editable() {
                    e.set_selected_range(range, cx);
                    e.replace(text, window, cx);
                    e.set_selected_range(cursor..cursor, cx);
                }
            }),
            VimOp::Undo => window.dispatch_action(Box::new(Undo), cx),
        }
    }
}

/// Puts `element` in its key map's key context, with Vim's mode, and handles the key map's
/// own actions there. Wrap the element that holds the editor.
pub fn scope<E: InteractiveElement>(element: E, keys: &Entity<EditorKeys>, cx: &App) -> E {
    let this = keys.read(cx);
    let mut context = KeyContext::default();
    match (this.keymap, this.mode()) {
        (EditorKeymap::Vim, Some(mode)) => {
            context.add(VIM_CONTEXT);
            let name = match mode {
                VimMode::Normal => "normal",
                VimMode::Insert => "insert",
            };
            context.set("vim_mode", name);
        }
        (EditorKeymap::Emacs, _) => context.add(EMACS_CONTEXT),
        (EditorKeymap::Sublime, _) => context.add(SUBLIME_CONTEXT),
        _ => {}
    }
    let mut element = if context.is_empty() {
        element
    } else {
        element.key_context(context)
    };
    let k = keys.clone();
    element = element.on_action(move |_: &EnterNormal, window, cx| {
        k.update(cx, |v, cx| v.leave_insert(window, cx));
    });
    let k = keys.clone();
    element = element.on_action(move |_: &KillLine, window, cx| {
        k.update(cx, |v, cx| v.kill_line(window, cx));
    });
    element = on_line_edit::<DuplicateLines, _>(element, keys, |text, sel| {
        Some(text_edit::duplicate_lines(text, sel))
    });
    element = on_line_edit::<DeleteLines, _>(element, keys, text_edit::delete_lines);
    element = on_line_edit::<MoveLinesUp, _>(element, keys, |text, sel| {
        text_edit::move_lines(text, sel, true)
    });
    element = on_line_edit::<MoveLinesDown, _>(element, keys, |text, sel| {
        text_edit::move_lines(text, sel, false)
    });
    element = on_line_edit::<JoinLines, _>(element, keys, text_edit::join_lines);
    let k = keys.clone();
    element = element.on_action(move |_: &SelectLines, _, cx| {
        k.update(cx, |v, cx| v.select_lines(cx));
    });
    let k = keys.clone();
    element.on_action(move |_: &SelectNextOccurrence, _, cx| {
        k.update(cx, |v, cx| v.select_next(cx));
    })
}

type LineEdit = fn(&str, Range<usize>) -> Option<TextEdit>;

fn on_line_edit<A: gpui_kit::Action, E: InteractiveElement>(
    element: E,
    keys: &Entity<EditorKeys>,
    make: LineEdit,
) -> E {
    let keys = keys.clone();
    element.on_action(move |_: &A, window, cx| {
        keys.update(cx, |v, cx| v.edit_lines(make, window, cx));
    })
}

/// A small label naming the editor's Vim mode, with element id `id`; `None` while the key
/// map is not Vim.
pub fn mode_label(
    id: impl Into<gpui_kit::ElementId>,
    keys: &Entity<EditorKeys>,
    cx: &App,
) -> Option<gpui_kit::AnyElement> {
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::{IntoElement as _, ParentElement as _, Styled as _, TestSupportExt as _, div};
    let label = match keys.read(cx).mode()? {
        VimMode::Normal => "NORMAL",
        VimMode::Insert => "INSERT",
    };
    Some(
        div()
            .id(id)
            .test_support()
            .text_size(crate::style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(label)
            .into_any_element(),
    )
}
