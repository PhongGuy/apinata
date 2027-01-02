//! The window `scripts/key-check.sh` presses real keys in: Enter or Ctrl+Enter asks a question,
//! guarded as the app guards every window. It prints one line per key press and answer, and takes
//! `reset`, `alert`, `text`, `show` and `stall <ms>` on stdin, each answered with a line.

use std::cell::Cell;
use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use apinata_app::confirm::{ask, delete_ask};
use apinata_app::{app, applog, keymap, theme, ui};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, FocusHandle, KeyDownEvent, Render, Window, div};

// The driver waits for these lines, so none may sit in a buffer.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        std::process::exit(1);
    }
}

struct Check {
    focus: FocusHandle,
    text: Entity<InputState>,
    // Answers to a question of an earlier round no longer count.
    round: Rc<Cell<u32>>,
}

impl Check {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: cx.new(|cx| InputState::new(window, cx)),
            round: Rc::default(),
        }
    }

    fn press(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "enter" || !self.focus.is_focused(window) {
            return;
        }
        say("asked");
        let answer = ask(delete_ask("Delete it?", None), window, cx);
        let (rounds, round) = (Rc::clone(&self.round), self.round.get());
        cx.spawn(async move |_, _| {
            if answer.recv().await.is_ok() && rounds.get() == round {
                say("answered");
            }
        })
        .detach();
    }

    fn run(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        match command.split_once(' ').unwrap_or((command, "")) {
            ("reset", _) => {
                self.round.set(self.round.get() + 1);
                window.close_all_dialogs(cx);
                self.focus.focus(window, cx);
                say("ready");
            }
            ("alert", _) => {
                ui::alert("Failed", "It did.", window, cx);
                say("alerted");
            }
            ("text", _) => {
                self.text.update(cx, |text, cx| {
                    text.set_value("", window, cx);
                    text.focus(window, cx);
                });
                say("typing");
            }
            ("show", _) => say(&format!("text {}", self.text.read(cx).value())),
            // The app stops answering, as it does when something blocks its main thread.
            ("stall", ms) => {
                std::thread::sleep(Duration::from_millis(ms.parse().unwrap_or(0)));
                say("stalled");
            }
            _ => say("unknown command"),
        }
    }
}

impl Render for Check {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(
                div()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::press))
                    .child("Enter asks"),
            )
            .child(Input::new(&self.text))
    }
}

fn main() {
    // The toolkit's warnings go where the app's own log would keep them.
    if let Some(log) = std::env::var_os("KEY_CHECK_LOG") {
        applog::install(&PathBuf::from(log));
    }
    gpui_kit::application()
        .with_assets(apinata_app::icons::AppAssets)
        .run(start);
}

fn start(cx: &mut App) {
    app::init_kit(cx);
    theme::install(cx);
    keymap::init(cx);
    cx.intercept_keystrokes(|event, _, _| say(&format!("down {}", event.keystroke.key)))
        .detach();
    let (send, commands) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if send.send_blocking(line).is_err() {
                return;
            }
        }
    });
    let opening = gpui_kit::open_window(Default::default(), cx, |window, cx| {
        cx.new(|cx| Check::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((window, check)) = opening.await {
            say("open");
            while let Ok(command) = commands.recv().await {
                let run = window.update(cx, |_, window, cx| {
                    check.update(cx, |check, cx| check.run(&command, window, cx));
                });
                if run.is_err() {
                    break;
                }
            }
        }
        // The driver closed its end, or the window is gone.
        cx.update(|cx| cx.quit());
    })
    .detach();
}
