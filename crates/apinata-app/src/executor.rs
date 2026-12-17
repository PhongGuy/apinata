//! The app's one executor: built once at startup and shared by every collection and window,
//! so all sends read and write a single cookie jar, as Bruno's do.

use std::sync::Arc;

use apinata_core::{
    CookieJar, ExecOptions, Executor, GlobalProxy, HttpVersionPolicy, NetworkSettings, PacSource,
    ResolvedProxy, SCHEMA_BODY_LIMIT, SecretKey, SecretStore,
};
use gpui_kit::{App, Entity, Global};

use crate::applog::{self, Area};
use crate::persisted::Persisted;
use crate::settings::{HttpVersionPref, ProxyMode, ProxyPrefs, Settings};

/// The session-wide executor every send and run uses.
pub struct SharedExecutor(pub Arc<Executor>);

impl Global for SharedExecutor {}

/// The executor downloads use: the shared jar and network, with no session log.
pub struct UnloggedExecutor(pub Arc<Executor>);

impl Global for UnloggedExecutor {}

/// The executor schema loads use: the shared jar and network, with the schema body limit.
pub struct SchemaExecutor(pub Arc<Executor>);

impl Global for SchemaExecutor {}

/// The jar and network preferences the installed executors were built from, so a settings
/// change rebuilds them over the same jar only when a network preference moved.
struct Installed {
    jar: Arc<CookieJar>,
    /// `None` until an install succeeds.
    built_from: Option<NetworkPrefs>,
    /// The preferences the newest install failed on, cleared by the next success, so only a
    /// network change retries it.
    failed: Option<NetworkPrefs>,
}

impl Global for Installed {}

/// Counts installs that wait on a password read, so a read that lands after a newer install
/// started is dropped. `pending` is what the newest waiting rebuild will build.
#[derive(Default)]
struct Rebuilds {
    generation: u64,
    pending: Option<NetworkPrefs>,
}

impl Global for Rebuilds {}

/// The settings an executor is built from. The cookie switches are left out: they reach the
/// live executor directly.
#[derive(Clone, PartialEq)]
struct NetworkPrefs {
    insecure: bool,
    max_body_bytes: Option<u64>,
    http_version: HttpVersionPref,
    proxy: ProxyPrefs,
    ca_file: Option<std::path::PathBuf>,
    keep_default_cas: bool,
}

impl NetworkPrefs {
    fn of(settings: &Settings) -> NetworkPrefs {
        NetworkPrefs {
            insecure: settings.insecure,
            max_body_bytes: settings.max_body_bytes,
            http_version: settings.http_version,
            proxy: settings.proxy.clone(),
            ca_file: settings.ca_file.clone(),
            keep_default_cas: settings.keep_default_cas,
        }
    }
}

/// The executor options `settings` asks for: TLS verification, the response body cap, the
/// cookie switches and the HTTP version policy.
pub fn exec_options(settings: &Settings) -> ExecOptions {
    ExecOptions::new()
        .insecure(settings.insecure)
        // An empty setting means no limit; core would otherwise cap a streamed body at its default.
        .max_body_bytes(Some(settings.max_body_bytes.unwrap_or(u64::MAX)))
        .store_cookies(settings.store_cookies)
        .send_cookies(settings.send_cookies)
        .http_version(match settings.http_version {
            HttpVersionPref::Http1Only => HttpVersionPolicy::Http1Only,
            HttpVersionPref::Auto => HttpVersionPolicy::Auto,
            HttpVersionPref::Http2PriorKnowledge => HttpVersionPolicy::Http2PriorKnowledge,
        })
}

/// The secret store key of the global proxy password.
pub fn proxy_password_key() -> SecretKey {
    SecretKey::new("", "app", "proxy-password")
}

/// `text` as the app's PAC source: `PacSource::parse(text, None)`, refused with
/// "the PAC URL must not contain credentials" when it carries a user name or password.
pub fn parse_pac(text: &str) -> Result<PacSource, String> {
    const CREDENTIALS: &str = "the PAC URL must not contain credentials";
    // A file URL cannot hold userinfo, so an `@` in its authority would fail as an invalid
    // host; refuse any `@` before the path as credentials so every scheme reads the same.
    if let Some((_, rest)) = text.trim().split_once("://") {
        let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
        if rest[..end].contains('@') {
            return Err(CREDENTIALS.to_owned());
        }
    }
    let source = PacSource::parse(text, None).map_err(|e| e.to_string())?;
    // The shown form redacts credentials, so it differs from the URL exactly when there are some.
    if source.to_string() != source.as_str() {
        return Err(CREDENTIALS.to_owned());
    }
    Ok(source)
}

/// The core network settings `settings` asks for, with `password` for a manual proxy that
/// names a user. `Err` holds why a manual proxy or PAC source is not usable.
pub fn network_settings(
    settings: &Settings,
    password: Option<String>,
) -> Result<NetworkSettings, String> {
    let prefs = &settings.proxy;
    let proxy = match prefs.mode {
        ProxyMode::Off => GlobalProxy::Off,
        ProxyMode::System => GlobalProxy::System,
        ProxyMode::Manual => {
            let mut proxy = ResolvedProxy::new(&prefs.protocol, &prefs.host, &prefs.port)
                .map_err(|e| e.to_string())?;
            if !prefs.username.is_empty() {
                proxy = proxy.with_credentials(&prefs.username, password.unwrap_or_default());
            }
            GlobalProxy::Manual {
                proxy,
                bypass: prefs.bypass.clone(),
            }
        }
        ProxyMode::Pac => GlobalProxy::Pac {
            source: parse_pac(&prefs.pac_source)?,
        },
    };
    Ok(NetworkSettings::new()
        .proxy(proxy)
        .ca_file(settings.ca_file.clone())
        .keep_default_roots(settings.keep_default_cas))
}

/// Builds the executor from `settings` and sets it as the `SharedExecutor` global. Settings
/// alone never fail it: a bad manual proxy or PAC source falls back to the system proxy and an
/// unreadable password sends without it, each returned as a startup note. `Err` means no
/// executor.
pub fn install(
    settings: &Settings,
    store: &dyn SecretStore,
    cx: &mut App,
) -> Result<Vec<String>, String> {
    install_with_jar(settings, store, Arc::new(CookieJar::default()), cx)
}

/// Whether `settings` need the proxy password: only a manual proxy with a user does, so only
/// it may touch the keychain.
pub fn wants_password(settings: &Settings) -> bool {
    settings.proxy.mode == ProxyMode::Manual && !settings.proxy.username.is_empty()
}

/// `install`, with every send reading and writing `jar`. Reads the password from `store`
/// on the calling thread; a caller on the UI thread uses `install_with_password` instead.
pub fn install_with_jar(
    settings: &Settings,
    store: &dyn SecretStore,
    jar: Arc<CookieJar>,
    cx: &mut App,
) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    let password = if wants_password(settings) {
        store.get(&proxy_password_key()).unwrap_or_else(|e| {
            notes.push(password_note(&e));
            None
        })
    } else {
        None
    };
    notes.extend(install_with_password(settings, password, jar, cx)?);
    Ok(notes)
}

/// The startup note for a proxy password the store could not give.
pub fn password_note(e: &dyn std::fmt::Display) -> String {
    format!("Proxy password unavailable ({e}); sending without it.")
}

/// `install_with_jar` with the password already read (or `None`). Also sets the
/// `SchemaExecutor` global, which shares the jar and network settings.
pub fn install_with_password(
    settings: &Settings,
    password: Option<String>,
    jar: Arc<CookieJar>,
    cx: &mut App,
) -> Result<Vec<String>, String> {
    let (built_from, failed) = cx
        .try_global::<Installed>()
        .map(|i| (i.built_from.clone(), i.failed.clone()))
        .unwrap_or_default();
    cx.set_global(Installed {
        jar: Arc::clone(&jar),
        built_from,
        failed,
    });
    let result = build_executors(settings, password, jar, cx);
    let installed = cx.global_mut::<Installed>();
    match &result {
        Ok(_) => {
            installed.built_from = Some(NetworkPrefs::of(settings));
            installed.failed = None;
        }
        Err(_) => installed.failed = Some(NetworkPrefs::of(settings)),
    }
    result
}

// Builds the three executors from `settings` and sets their globals, or leaves the old ones.
fn build_executors(
    settings: &Settings,
    password: Option<String>,
    jar: Arc<CookieJar>,
    cx: &mut App,
) -> Result<Vec<String>, String> {
    #[cfg(test)]
    if tests::attempt() {
        return Err("forced by the test".to_owned());
    }
    let mut notes = Vec::new();
    let network = network_settings(settings, password).or_else(|reason| {
        let what = match settings.proxy.mode {
            ProxyMode::Pac => "PAC file",
            _ => "Manual proxy",
        };
        notes.push(format!(
            "{what} ignored ({reason}); using the system proxy."
        ));
        let mut system = settings.clone();
        system.proxy.mode = ProxyMode::System;
        network_settings(&system, None)
    })?;
    // Downloads get the same options without the session log; the logged options add it
    // before the schema options are cloned, so both of those executors share it.
    let mut base = exec_options(settings).network(network).cookie_jar(jar);
    if let Some(check) = crate::network_gate::check(cx) {
        base = base.network_check(check);
    }
    let unlogged = Executor::new(base.clone()).map_err(|e| e.to_string())?;
    let options = base.session_log(crate::log_feed::ensure(cx));
    let schema_options = options.clone().max_body_bytes(Some(SCHEMA_BODY_LIMIT));
    let exec = Executor::new(options).map_err(|e| e.to_string())?;
    let schema = Executor::new(schema_options).map_err(|e| e.to_string())?;
    cx.set_global(SharedExecutor(Arc::new(exec)));
    cx.set_global(SchemaExecutor(Arc::new(schema)));
    cx.set_global(UnloggedExecutor(Arc::new(unlogged)));
    Ok(notes)
}

/// Rebuilds the executors whenever `settings` move a network preference, so the next send
/// uses it. A send already running keeps the executor it holds and finishes on the old client.
pub fn follow(settings: &Entity<Persisted<Settings>>, store: Arc<dyn SecretStore>, cx: &mut App) {
    cx.observe(settings, move |settings, cx| {
        let now = settings.read(cx).get().clone();
        // A rebuild still waiting on its password read already heads for these settings, and
        // a failed install is retried only once a network preference moves off it.
        let pending = cx.try_global::<Rebuilds>().and_then(|r| r.pending.clone());
        let target = pending.or_else(|| {
            let installed = cx.try_global::<Installed>()?;
            installed
                .failed
                .clone()
                .or_else(|| installed.built_from.clone())
        });
        let installed = cx.has_global::<Installed>();
        if installed && target != Some(NetworkPrefs::of(&now)) {
            rebuild(now, Arc::clone(&store), cx);
        }
    })
    .detach();
}

/// Starts a new install generation, making every password read still in flight stale.
/// `pending` names what the caller's read will build, if it waits on one.
fn claim(pending: Option<NetworkPrefs>, cx: &mut App) -> u64 {
    let rebuilds = cx.default_global::<Rebuilds>();
    rebuilds.generation += 1;
    rebuilds.pending = pending;
    rebuilds.generation
}

/// Whether `generation` is still the newest install, so its password read may install.
fn is_newest(generation: u64, cx: &App) -> bool {
    cx.try_global::<Rebuilds>()
        .is_some_and(|r| r.generation == generation)
}

/// Whether the installed executors were built from `settings`' network preferences, with no
/// rebuild still waiting on its password read. Tests wait on this before they send.
pub fn installed_for(settings: &Settings, cx: &App) -> bool {
    let waiting = cx
        .try_global::<Rebuilds>()
        .is_some_and(|r| r.pending.is_some());
    let built = cx
        .try_global::<Installed>()
        .and_then(|i| i.built_from.as_ref());
    !waiting && built == Some(&NetworkPrefs::of(settings))
}

/// Reads the proxy password on a thread of its own, so a hung secret service holds no
/// executor worker, and hands the result to `then` on the UI thread unless a newer install
/// started meanwhile. Startup reads through this as well.
pub fn read_password_then(
    store: Arc<dyn SecretStore>,
    pending: Option<&Settings>,
    then: impl FnOnce(Result<Option<String>, apinata_core::SecretError>, &mut App) + 'static,
    cx: &mut App,
) {
    let generation = claim(pending.map(NetworkPrefs::of), cx);
    let read = crate::blocking::off_thread(move || store.get(&proxy_password_key()));
    cx.spawn(async move |cx| {
        // A read whose thread died lands nothing, but must still stop marking its target as
        // on the way, or a write back to those settings would wait on it forever.
        let Ok(result) = read.recv().await else {
            cx.update(|cx| {
                if is_newest(generation, cx) {
                    cx.default_global::<Rebuilds>().pending = None;
                }
            });
            return;
        };
        cx.update(|cx| {
            if !is_newest(generation, cx) {
                return;
            }
            cx.default_global::<Rebuilds>().pending = None;
            then(result, cx);
        });
    })
    .detach();
}

/// Rebuilds the executors from `settings` over the installed jar. A proxy that needs the
/// password reads it first and keeps the old executors until it lands; problems go to the
/// Console, since the Preferences dialog is where the change was made.
pub fn rebuild(settings: Settings, store: Arc<dyn SecretStore>, cx: &mut App) {
    let Some(jar) = cx.try_global::<Installed>().map(|i| Arc::clone(&i.jar)) else {
        return;
    };
    if !wants_password(&settings) {
        claim(None, cx);
        reinstall(&settings, None, Vec::new(), jar, cx);
        return;
    }
    let target = settings.clone();
    read_password_then(
        store,
        Some(&target),
        move |result, cx| {
            let (password, notes) = match result {
                Ok(password) => (password, Vec::new()),
                Err(e) => (None, vec![password_note(&e)]),
            };
            reinstall(&settings, password, notes, jar, cx);
        },
        cx,
    );
}

// Installs the executors and notes on the Console what the install noted, or that it failed
// and which executors sends use instead.
fn reinstall(
    settings: &Settings,
    password: Option<String>,
    mut notes: Vec<String>,
    jar: Arc<CookieJar>,
    cx: &mut App,
) {
    match install_with_password(settings, password, jar, cx) {
        Ok(more) => notes.extend(more),
        Err(e) if shared(cx).is_some() => notes.push(format!(
            "The network settings were not applied ({e}); sends keep the previous ones."
        )),
        Err(e) => notes.push(format!("Requests cannot be sent: {e}")),
    }
    let log = crate::log_feed::ensure(cx);
    for note in notes {
        log.note("Network", apinata_core::ConsoleLevel::Warn, &note);
    }
}

/// Saves `jar`, reporting a failure; the next save retries it.
pub fn save_cookies(jar: &CookieJar) {
    if let Err(e) = jar.save() {
        applog::report(log::Level::Error, Area::Cookies, &e.to_string());
    }
}

/// Set again on every change the app makes to the shared jar; each view of the jar observes it
/// and relists, since the jar itself has no change signal.
pub struct JarChanged;

impl Global for JarChanged {}

/// Tells every view of the shared cookie jar to relist.
pub fn jar_changed(cx: &mut App) {
    cx.set_global(JarChanged);
}

/// The shared executor, or `None` when `install` has not succeeded.
pub fn shared(cx: &App) -> Option<Arc<Executor>> {
    cx.try_global::<SharedExecutor>().map(|s| Arc::clone(&s.0))
}

/// The schema-load executor, or `None` when `install` has not succeeded.
pub fn schema(cx: &App) -> Option<Arc<Executor>> {
    cx.try_global::<SchemaExecutor>().map(|s| Arc::clone(&s.0))
}

/// The executor for downloads (no session log), or `None` when `install` has not succeeded.
pub fn unlogged(cx: &App) -> Option<Arc<Executor>> {
    cx.try_global::<UnloggedExecutor>()
        .map(|s| Arc::clone(&s.0))
}

#[cfg(test)]
mod tests {
    use super::{follow, install};
    use crate::persisted::Persisted;
    use crate::settings::{ProxyMode, Settings};
    use apinata_core::MemoryStore;
    use gpui_kit::{AppContext as _, Entity, TestAppContext};
    use std::cell::Cell;
    use std::sync::Arc;

    thread_local! {
        static ATTEMPTS: Cell<u32> = const { Cell::new(0) };
        static FAIL: Cell<bool> = const { Cell::new(false) };
    }

    // Counts an install attempt and says whether the test wants it to fail.
    pub(super) fn attempt() -> bool {
        ATTEMPTS.set(ATTEMPTS.get() + 1);
        FAIL.get()
    }

    fn edit(
        cx: &mut TestAppContext,
        settings: &Entity<Persisted<Settings>>,
        f: impl FnOnce(&mut Settings),
    ) {
        settings.update(cx, |p, cx| p.update(cx, f));
        cx.run_until_parked();
    }

    // Installs are refused once a network preference moves; a write that moves none must not
    // try the same failed install again, while a further network change still does.
    #[gpui_kit::test]
    fn an_unrelated_write_after_a_failed_install_does_not_rebuild(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut start = Settings::default();
        start.proxy.mode = ProxyMode::Off;
        let settings = cx.new(|_| Persisted::new(start.clone(), dir.path().join("settings.json")));
        cx.update(|cx| {
            install(&start, &MemoryStore::new(), cx).unwrap();
            follow(&settings, Arc::new(MemoryStore::new()), cx);
        });
        FAIL.set(true);
        ATTEMPTS.set(0);
        edit(cx, &settings, |s| s.insecure = !s.insecure);
        assert_eq!(ATTEMPTS.get(), 1, "the network change tried an install");
        edit(cx, &settings, |s| s.wrap_editors = !s.wrap_editors);
        assert_eq!(
            ATTEMPTS.get(),
            1,
            "an unrelated write retried the failed install"
        );
        edit(cx, &settings, |s| s.max_body_bytes = Some(1));
        assert_eq!(ATTEMPTS.get(), 2, "a further network change did not retry");
        FAIL.set(false);
    }
}
