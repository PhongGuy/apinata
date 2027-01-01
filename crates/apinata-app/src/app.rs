//! Startup: loading the settings, keymap, session and update state files, opening the main window
//! over them, and flushing the files on quit.

use crate::ui::PushToast as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use apinata_core::{CookieJar, SecretStore, TokenCache};
use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Global, Pixels, Task, TitlebarOptions,
    WindowDecorations, WindowOptions,
};

use crate::approvals::Approvals;
use crate::commands::registry;
use crate::draft_store::{DraftStore, Drafts};
use crate::identity::{self, APP_ID};
use crate::persist::{Paths, load_json};
use crate::persisted::Persisted;
use crate::session::Session;
use crate::settings::{LinuxTitleBar, Settings};
use crate::shell::Shell;
use crate::shortcuts::{Overrides, diagnose};
use crate::updates::{UpdateState, Updates};
use crate::workspace::Workspace;

/// The app-wide settings, keymap, session, approval queue and update check, reachable from any view.
pub struct AppState {
    /// The user's settings.
    pub settings: Entity<Persisted<Settings>>,
    /// The user's shortcut overrides from keymap.json.
    pub keymap: Entity<Persisted<Overrides>>,
    /// The window and collection session.
    pub session: Entity<Persisted<Session>>,
    /// The MCP server's pending approval requests.
    pub approvals: Entity<Approvals>,
    /// The update check; it has no checker until `main` installs one.
    pub updates: Entity<Updates>,
    /// The secret store `start` was given, which holds the global proxy password.
    pub secrets: Arc<dyn SecretStore>,
    /// The team file of server accounts and workspace bindings.
    pub team: PathBuf,
    /// The directory of team conflict copies, outside every repository.
    pub conflicts: PathBuf,
}

impl Global for AppState {}

/// Set when the secret store is in memory only, so a saved secret is lost at quit.
pub struct VolatileSecrets;

impl Global for VolatileSecrets {}

/// How often the cookie jar is saved when it changed.
pub const COOKIE_SAVE_TICK: Duration = Duration::from_secs(5);

/// The main window's options, built on the kit title bar's: titled "Apinata", restored to
/// the saved bounds when they are large enough and still on one of `displays`, else placed
/// by the platform. It cannot shrink below the smallest size a saved window restores at.
pub fn window_options(session: &Session, displays: &[Bounds<Pixels>]) -> WindowOptions {
    WindowOptions {
        window_bounds: session.window.as_ref().and_then(|w| w.to_window(displays)),
        window_min_size: Some(crate::session::min_window_size()),
        titlebar: Some(TitlebarOptions {
            title: Some("Apinata".into()),
            ..TitleBar::title_bar_options()
        }),
        app_id: Some(APP_ID.into()),
        icon: identity::window_icon(),
        ..TitleBar::window_options()
    }
}

/// The decoration request for `choice`: `Some` only on Linux, where the compositor may
/// draw the title bar (`System`) or leave it to the app (`Client`).
pub fn window_decorations(choice: LinuxTitleBar) -> Option<WindowDecorations> {
    cfg!(target_os = "linux").then_some(match choice {
        LinuxTitleBar::Client => WindowDecorations::Client,
        LinuxTitleBar::System => WindowDecorations::Server,
    })
}

/// Initializes gpui-kit for the app. Every launch path calls this, never `gpui_kit::init`.
pub fn init_kit(cx: &mut App) {
    // The kit would mirror its components for a right-to-left system language, but the app's
    // text is English and its own layout does not mirror, so the direction is pinned first.
    gpui_kit::base::LayoutDirection::Ltr.set_global(cx);
    gpui_kit::init(cx);
    crate::key_hold::install(cx);
    crate::menu_focus::install(cx);
}

/// Loads the files at `paths`, opens the main window and reopens the session's
/// collections. Each of `notes`, and any file recovery message, is shown as a warning.
/// The caller has run [`init_kit`]; this binds every key. The window opens on a later
/// tick: the task resolves to it and its shell once restored, or to the open's error.
pub fn start(
    paths: &Paths,
    store: Arc<dyn SecretStore>,
    notes: Vec<String>,
    cx: &mut App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<Shell>)>> {
    start_with_trash(paths, store, notes, Arc::new(crate::workspace::NoTrash), cx)
}

/// `start`, with deletes going to `trash`. Only the binary passes the platform's; `start`
/// passes none, so nothing else can reach the user's real trash.
pub fn start_with_trash(
    paths: &Paths,
    store: Arc<dyn SecretStore>,
    mut notes: Vec<String>,
    trash: Arc<dyn apinata_core::Trash>,
    cx: &mut App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<Shell>)>> {
    crate::keymap::init(cx);
    crate::zoom::install_dialog_zoom(cx);
    crate::input_rest::install(cx);
    crate::percent_codec::install(cx);
    crate::generate_code::init();
    crate::graphql_highlight::init();
    let settings = load_json::<Settings>(&paths.settings);
    let keymap = load_json::<Overrides>(&paths.keymap);
    let session = load_json::<Session>(&paths.session);
    let update_state = load_json::<UpdateState>(&paths.update_state);
    if let Some(dir) = paths.logs.parent() {
        cx.set_global(crate::diagnostics::LogFolder(dir.to_path_buf()));
    }
    notes.extend(settings.recovered);
    notes.extend(keymap.recovered);
    notes.extend(diagnose(&registry(), &keymap.value).warnings());
    crate::keymap::apply(&keymap.value, cx);
    // Bad theme files become Console warnings; the app opens with the bundled themes anyway.
    crate::theme::load_user_themes(&paths.themes, cx);
    notes.extend(session.recovered);
    notes.extend(update_state.recovered);
    // A volatile store cannot decrypt the existing cookie file, and a write would replace it.
    let jar = Arc::new(if cx.has_global::<VolatileSecrets>() {
        CookieJar::default()
    } else {
        CookieJar::open(paths.cookies.clone(), Arc::clone(&store))
    });
    // The tick saves only a changed jar, off the UI thread as the load is.
    load_saved_cookies(Arc::clone(&jar), cx);
    let ticking = Arc::clone(&jar);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(COOKIE_SAVE_TICK).await;
            let jar = Arc::clone(&ticking);
            cx.background_spawn(async move { crate::executor::save_cookies(&jar) })
                .await;
        }
    })
    .detach();
    // Without an executor the app still opens and edits; the warning says why sends fail.
    // The password read may block on a hung secret service, so it never runs here: a proxy
    // that needs one installs without it now and is reinstalled once the read lands.
    // Installed before the executor, whose sends check the network settings against it.
    crate::network_gate::install(paths.network_ack.clone(), cx);
    let late_password = crate::executor::wants_password(&settings.value);
    let installed = if late_password {
        crate::executor::install_with_password(&settings.value, None, Arc::clone(&jar), cx)
    } else {
        crate::executor::install_with_jar(&settings.value, store.as_ref(), Arc::clone(&jar), cx)
    };
    let (store_for_password, jar_for_password) = (Arc::clone(&store), Arc::clone(&jar));
    match installed {
        Ok(install_notes) => notes.extend(install_notes),
        Err(e) => notes.push(format!("Requests cannot be sent: {e}")),
    }
    // A volatile store cannot decrypt the existing token file, and a write would replace it.
    let tokens = if cx.has_global::<VolatileSecrets>() {
        TokenCache::in_memory()
    } else {
        TokenCache::open(paths.oauth2_tokens.clone(), Arc::clone(&store))
    };
    crate::oauth2_tokens::install(tokens, cx);
    let options = WindowOptions {
        window_decorations: window_decorations(settings.value.linux_title_bar),
        ..window_options(&session.value, &displays(cx))
    };
    let settings = cx.new(|_| Persisted::new(settings.value, paths.settings.clone()));
    crate::executor::follow(&settings, Arc::clone(&store), cx);
    let session = cx.new(|_| Persisted::new(session.value, paths.session.clone()));
    let keymap = cx.new(|_| Persisted::new(keymap.value, paths.keymap.clone()));
    let (trust_file, inbox) = (paths.trusted_hosts.clone(), paths.approvals.clone());
    let approvals = cx.new(|cx| Approvals::new(trust_file, inbox, cx));
    let script_trust = paths.script_trust.clone();
    approvals.update(cx, |a, cx| {
        a.set_secrets(Arc::clone(&store), cx);
        a.set_script_trust(script_trust, cx);
    });
    let update_state = cx.new(|_| Persisted::new(update_state.value, paths.update_state.clone()));
    let updates = cx.new(|_| Updates::new(update_state.clone(), None));
    cx.set_global(AppState {
        settings: settings.clone(),
        keymap: keymap.clone(),
        session: session.clone(),
        approvals,
        updates,
        secrets: Arc::clone(&store),
        team: paths.team.clone(),
        conflicts: paths.conflicts.clone(),
    });

    // A quit must wait for every final write: a dropped flush task is a cancelled write.
    let late_settings = settings.clone();
    let (quit_settings, quit_session) = (settings, session.clone());
    // The window's workspace exists only below, so the quit finds it through this slot.
    let quit_workspace: std::rc::Rc<std::cell::RefCell<Option<gpui_kit::WeakEntity<Workspace>>>> =
        std::rc::Rc::default();
    let team_slot = std::rc::Rc::clone(&quit_workspace);
    cx.on_app_quit(move |cx| {
        // Children are killed first and synchronously: the quit waits only briefly.
        crate::mcp_launches::kill_all(cx);
        let mut writes: Vec<Task<()>> = vec![
            quit_settings.update(cx, |p, cx| p.flush(cx)),
            quit_session.update(cx, |p, cx| p.flush(cx)),
            keymap.update(cx, |p, cx| p.flush(cx)),
            update_state.update(cx, |p, cx| p.flush(cx)),
        ];
        // Loading first waits out a slow pending load, so the save holds the merged jar.
        let jar = Arc::clone(&jar);
        writes.push(cx.background_spawn(async move {
            jar.load();
            crate::executor::save_cookies(&jar);
        }));
        let workspace = team_slot.borrow().as_ref().and_then(|w| w.upgrade());
        if let Some(workspace) = workspace {
            writes.push(workspace.update(cx, |w, cx| w.flush_teams(cx)));
        }
        async move {
            for write in writes {
                write.await;
            }
        }
    })
    .detach();

    let schemas = crate::schema_cache::SchemaCache::new(paths.schemas.clone());
    cx.set_global(crate::graphql_schema_store::SchemaStore::with_cache(
        schemas,
    ));

    let responses = crate::last_response::ResponseStore::new(paths.responses.clone());
    crate::last_response::install(responses.clone(), cx);
    crate::capture_model::install_ca_dir(paths.capture_ca.clone(), cx);
    // The digest key reads the keychain, so it loads off the UI thread; until it does, or when
    // it cannot, sends are kept without digests. A volatile run makes no key it would lose.
    if !cx.has_global::<VolatileSecrets>() {
        let keys = Arc::clone(&store);
        cx.background_spawn(async move {
            let name = crate::last_response::DIGEST_KEY_NAME;
            if let Ok(key) = apinata_core::DigestKey::load(keys.as_ref(), name) {
                responses.set_digest_key(key);
            }
        })
        .detach();
    }

    // The store lives only in the global, so its lock is held until the app quits.
    let drafts_dir = paths.drafts.clone();
    let drafts = cx.new(|cx| DraftStore::open(drafts_dir, cx));
    cx.set_global(Drafts(drafts.clone()));

    let global_dir = paths.global_environments.clone();
    let scratch_dir = paths.scratch.clone();
    let open = gpui_kit::open_window(options, cx, move |window, cx| {
        // X11 takes its window class only from this call, never from the options' app id.
        window.set_app_id(APP_ID);
        let workspace = cx.new(|cx| {
            let mut w = Workspace::new(store, session, cx);
            w.set_global_dir(global_dir, cx);
            w.set_scratch_dir(scratch_dir, cx);
            w.set_trash(trash);
            w
        });
        drafts.update(cx, |d, cx| d.attach(&workspace, cx));
        cx.new(|cx| Shell::new(workspace, window, cx))
    });
    // The window opens on a later tick; everything that needs it or its shell waits for it here,
    // so the main thread never blocks and a failed open reaches the caller as the task's error.
    cx.spawn(async move |cx| {
        let (window, shell) = open.await?;
        cx.update(|cx| {
            // Restoring after the shell exists lets it hear the notices restore emits; the
            // window's notifications need the open window's root.
            let workspace = shell.read(cx).workspace().clone();
            *quit_workspace.borrow_mut() = Some(workspace.downgrade());
            window.update(cx, |_, _, cx| workspace.update(cx, |w, cx| w.restore(cx)))?;
            crate::oauth2_signin::install(window, cx);
            crate::script_gate::install(window, cx);
            crate::network_gate::attach(workspace.downgrade(), cx);
            if late_password {
                let late = LatePassword {
                    store: store_for_password,
                    jar: jar_for_password,
                    settings: late_settings,
                    window,
                };
                late.spawn(cx);
            }
            window.update(cx, |_, window, cx| {
                for note in notes {
                    window.push_toast(crate::ui::warning_toast(note), cx);
                }
            })?;
            Ok((window, shell))
        })
    })
}

/// The proxy password read that follows a startup install made without it.
struct LatePassword {
    store: Arc<dyn SecretStore>,
    jar: Arc<CookieJar>,
    settings: Entity<Persisted<Settings>>,
    window: AnyWindowHandle,
}

impl LatePassword {
    // Reads off the UI thread, then reinstalls the executor with the password unless a
    // rebuild started meanwhile, which reads its own. A failed read warns once and keeps the
    // executor.
    fn spawn(self, cx: &mut App) {
        let store = Arc::clone(&self.store);
        crate::executor::read_password_then(store, None, |result, cx| self.finish(result, cx), cx);
    }

    fn finish(self, result: Result<Option<String>, apinata_core::SecretError>, cx: &mut App) {
        let now = self.settings.read(cx).get().clone();
        let warning = match result {
            Ok(None) => return,
            Ok(Some(password)) => {
                match crate::executor::install_with_password(&now, Some(password), self.jar, cx) {
                    Ok(_) => return,
                    Err(e) => format!("Requests cannot be sent: {e}"),
                }
            }
            Err(e) => crate::executor::password_note(&e),
        };
        let _ = self.window.update(cx, |_, window, cx| {
            window.push_toast(crate::ui::warning_toast(warning), cx)
        });
    }
}

/// Loads `jar`'s saved cookies off the UI thread, since the load reads the keychain and the
/// disk, then notes any it dropped on the Console. Only the first load of a jar reads the file.
pub fn load_saved_cookies(jar: Arc<CookieJar>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let dropped = cx.background_spawn(async move { jar.load() }).await;
        cx.update(|cx| {
            note_dropped_cookies(dropped, cx);
            crate::executor::jar_changed(cx);
        });
    })
    .detach();
}

/// Notes on the Console, once, that loading the saved jar dropped `count` cookies; 0 notes nothing.
pub fn note_dropped_cookies(count: usize, cx: &mut App) {
    if let Some(notice) = apinata_core::dropped_cookies_notice(count) {
        let log = crate::log_feed::ensure(cx);
        log.note("Cookies", apinata_core::ConsoleLevel::Warn, &notice);
    }
}

fn displays(cx: &App) -> Vec<Bounds<Pixels>> {
    cx.displays().iter().map(|d| d.bounds()).collect()
}

/// Waits out a window open or a `start` in a unit test: runs the app only until the task
/// resolves and returns its result.
#[cfg(test)]
pub(crate) fn opened<T: 'static>(
    task: Task<gpui_kit::Result<T>>,
    cx: &gpui_kit::TestAppContext,
) -> gpui_kit::Result<T> {
    cx.foreground_executor().block_test(task)
}

#[cfg(test)]
mod tests {
    use super::start;
    use crate::network_gate::NoticeWorkspace;
    use crate::oauth2_signin::SignIn;
    use crate::persist::{Paths, save_json};
    use crate::script_gate::dialog_window;
    use crate::session::Session;
    use crate::shell::Shell;
    use apinata_core::MemoryStore;
    use gpui_kit::{App, TestAppContext};
    use std::sync::Arc;

    // Which of restore and the gates `start` has reached, read from the app's globals.
    fn gates(cx: &App) -> [bool; 3] {
        [
            cx.has_global::<SignIn>(),
            dialog_window(cx).is_some(),
            cx.has_global::<NoticeWorkspace>(),
        ]
    }

    fn init(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            cx.set_reduce_motion(true);
        });
    }

    #[gpui_kit::test]
    fn restore_and_the_gates_wait_for_the_window(cx: &mut TestAppContext) {
        init(cx);
        let (files, col) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(
            col.path().join("opencollection.yml"),
            "opencollection: 1.0.0\ninfo:\n  name: c\n",
        )
        .unwrap();
        let paths = Paths::in_dir(files.path());
        let session = Session {
            open: vec![col.path().to_path_buf()],
            ..Session::default()
        };
        save_json(&paths.session, &session).unwrap();
        let task = cx.update(|cx| start(&paths, Arc::new(MemoryStore::new()), Vec::new(), cx));
        assert!(cx.update(|cx| cx.windows().is_empty()));
        assert_eq!(cx.update(|cx| gates(cx)), [false; 3]);
        let (window, shell) = super::opened(task, cx).unwrap();
        assert_eq!(cx.update(|cx| cx.windows()), vec![window]);
        assert_eq!(cx.update(|cx| gates(cx)), [true; 3]);
        assert_eq!(cx.update(|cx| dialog_window(cx)), Some(window));
        let restored = shell.read_with(cx, |s, cx| s.workspace().read(cx).collections().len());
        assert_eq!(restored, 1);
    }

    // The test platform never refuses a window, so this one is closed as it opens: the open
    // succeeds, the restore that follows fails, and the start fails with no gates installed.
    #[gpui_kit::test]
    fn a_window_gone_before_setup_fails_the_start(cx: &mut TestAppContext) {
        init(cx);
        let files = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(files.path());
        cx.update(|cx| {
            cx.observe_new(|_: &mut Shell, window, cx| {
                let window = window.expect("the shell is built in its window");
                window.defer(cx, |window, _| window.remove_window());
            })
            .detach()
        });
        let task = cx.update(|cx| start(&paths, Arc::new(MemoryStore::new()), Vec::new(), cx));
        let started = super::opened(task, cx);
        assert!(started.is_err());
        assert!(cx.update(|cx| cx.windows().is_empty()));
        assert_eq!(cx.update(|cx| gates(cx)), [false; 3]);
    }
}
