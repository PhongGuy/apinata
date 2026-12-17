//! A stdio MCP item's resolved command line, and the keyed digest that pins consent to it.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use rand::{TryRngCore, rngs::OsRng};

use crate::digest::hex;
use crate::digest_key::mac;
use crate::mcp::target::McpTarget;
use crate::trust::{TrustError, key, with_lock, write_atomic};

/// Domain separation for the launch encoding, so its digest can never match another use of a key.
pub(crate) const LAUNCH_TAG: &str = "apinata-mcp-launch-v1";

/// The command line a stdio MCP item runs: program, arguments, working directory and env.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpLaunch {
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<McpEnvVar>,
}

impl McpLaunch {
    pub(crate) fn new(
        program: String,
        args: Vec<String>,
        cwd: PathBuf,
        env: Vec<McpEnvVar>,
    ) -> McpLaunch {
        McpLaunch {
            program,
            args,
            cwd,
            env,
        }
    }

    /// The program to run, resolved.
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The arguments, resolved.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The canonical working directory.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The enabled env rows, resolved, one per name.
    pub fn env(&self) -> &[McpEnvVar] {
        &self.env
    }
}

// Env values may hold secrets, so only their names print.
impl fmt::Debug for McpLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpLaunch")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("env", &self.env)
            .finish()
    }
}

/// One env row of a stdio launch.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct McpEnvVar {
    /// The variable's name, as written.
    pub name: String,
    /// The resolved value, in full.
    pub value: String,
    /// The placeholder names in the row's value as written, in order.
    pub variables: Vec<String>,
    /// Whether the value read a sensitive variable.
    pub secret: bool,
    /// The sensitive values the row read, bare, so a secret composed into a longer value is
    /// still hidden on its own.
    pub(crate) read_secrets: Vec<String>,
}

impl McpEnvVar {
    /// A plain row: no variables, not secret.
    pub(crate) fn new(name: &str, value: &str) -> McpEnvVar {
        McpEnvVar {
            name: name.to_owned(),
            value: value.to_owned(),
            variables: Vec::new(),
            secret: false,
            read_secrets: Vec::new(),
        }
    }

    /// Whether the row's value is hidden and its name makes the program load or run code from it.
    pub fn hides_code(&self) -> bool {
        self.secret && loads_code(&self.name)
    }
}

/// Env names that make a program, its loader or its shell load or run code: sudo's bad-env
/// table, glibc's unsecure env list, common runtimes, and commands git, ssh, sudo and Unix
/// tools run.
const CODE_PREFIXES: &[&str] = &["LD_", "DYLD_", "LDR_", "_RLD", "GIT_CONFIG_", "BASH_FUNC_"];
const CODE_NAMES: &[&str] = &[
    "LIBPATH",
    "SHLIB_PATH",
    "GCONV_PATH",
    "GLIBC_TUNABLES",
    "ENV",
    "BASH_ENV",
    "ZDOTDIR",
    "FPATH",
    "PS4",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "CLASSPATH",
    "PERL5OPT",
    "PERL5LIB",
    "PERLLIB",
    "PERL5DB",
    "PYTHONPATH",
    "PYTHONHOME",
    "PYTHONSTARTUP",
    "PYTHONUSERBASE",
    "RUBYOPT",
    "RUBYLIB",
    "NODE_OPTIONS",
    "NODE_PATH",
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_EXEC_PATH",
    "DOTNET_STARTUP_HOOKS",
    "CORECLR_PROFILER_PATH",
    "COR_PROFILER_PATH",
    "LUA_INIT",
    "LUA_PATH",
    "LUA_CPATH",
    "PATH",
    "GIT_ASKPASS",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "GIT_PAGER",
    "GIT_EXTERNAL_DIFF",
    "GIT_PROXY_COMMAND",
    "GIT_TEMPLATE_DIR",
    "GIT_DIR",
    "SSH_ASKPASS",
    "SUDO_ASKPASS",
    "SUDO_EDITOR",
    "NULLCMD",
    "READNULLCMD",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "MANPAGER",
    "BROWSER",
    "LESSOPEN",
    "LESSCLOSE",
    "NPM_CONFIG_SCRIPT_SHELL",
];

/// Whether env name `name` makes a program, its loader or its shell load or run code, in any case.
pub(crate) fn loads_code(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    CODE_PREFIXES.iter().any(|p| name.starts_with(p)) || CODE_NAMES.contains(&name.as_str())
}

impl fmt::Debug for McpEnvVar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpEnvVar")
            .field("name", &self.name)
            .field("secret", &self.secret)
            .finish_non_exhaustive()
    }
}

/// A 32-byte HMAC key for launch digests.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LaunchKey([u8; 32]);

impl LaunchKey {
    /// A fresh key from the OS generator; an error when the OS cannot supply randomness.
    pub(crate) fn random() -> Result<LaunchKey, String> {
        let mut bytes = [0u8; 32];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|e| format!("no random key could be made: {e}"))?;
        Ok(LaunchKey(bytes))
    }

    pub(crate) fn from_bytes(bytes: [u8; 32]) -> LaunchKey {
        LaunchKey(bytes)
    }
}

impl fmt::Debug for LaunchKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LaunchKey(..)")
    }
}

/// Whether two launches are the same command line as far as a consent is concerned.
pub(crate) fn same_line(a: &McpLaunch, b: &McpLaunch) -> bool {
    preimage(a) == preimage(b)
}

/// The launch as bytes: every field length-prefixed and every list counted (u32 big-endian),
/// with env pairs sorted by name, so no two different launches share an encoding.
pub(crate) fn preimage(launch: &McpLaunch) -> Vec<u8> {
    fn count(out: &mut Vec<u8>, n: usize) {
        // A field over 4 GiB cannot come from a request file; saturating keeps this total.
        out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_be_bytes());
    }
    fn field(out: &mut Vec<u8>, bytes: &[u8]) {
        count(out, bytes.len());
        out.extend_from_slice(bytes);
    }
    let mut out = Vec::new();
    field(&mut out, LAUNCH_TAG.as_bytes());
    field(&mut out, launch.program.as_bytes());
    count(&mut out, launch.args.len());
    for arg in &launch.args {
        field(&mut out, arg.as_bytes());
    }
    field(&mut out, launch.cwd.as_os_str().as_encoded_bytes());
    let mut env: Vec<&McpEnvVar> = launch.env.iter().collect();
    env.sort_by(|a, b| a.name.cmp(&b.name));
    count(&mut out, env.len());
    for row in env {
        field(&mut out, row.name.as_bytes());
        field(&mut out, row.value.as_bytes());
    }
    out
}

/// Lowercase hex HMAC-SHA256 of the launch's encoding under `key`.
pub(crate) fn digest(key: &LaunchKey, launch: &McpLaunch) -> String {
    hex(&mac(&key.0, &[&preimage(launch)]))
}

/// Leave to spawn one exact command line, valid only in the process that made it.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LaunchConsent {
    fingerprint: String,
    /// The collection key this consent belongs to, or `None` for the CLI flag, which no
    /// forget can reach.
    root: Option<String>,
    /// The root's revocation generation when the consent was made.
    generation: u64,
}

/// Each collection's revocation generation in this process. Forgetting a root's launches bumps
/// it, which voids every consent made for that root before; other roots are untouched, so
/// parallel tests never revoke each other.
static GENERATIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn generations() -> std::sync::MutexGuard<'static, HashMap<String, u64>> {
    GENERATIONS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// `root`'s current revocation generation.
fn generation(root: &str) -> u64 {
    generations().get(root).copied().unwrap_or(0)
}

/// Voids every consent made so far for `collection`.
pub(crate) fn revoke_consents(collection: &Path) {
    *generations().entry(key(collection)).or_insert(0) += 1;
}

impl LaunchConsent {
    /// Consent for `target` as typed with `--allow-stdio`; `None` for an HTTP target or when
    /// no random key could be made.
    pub fn from_cli_flag(target: &McpTarget) -> Option<LaunchConsent> {
        let fingerprint = target.launch().and_then(fingerprint)?;
        Some(LaunchConsent {
            fingerprint,
            root: None,
            generation: 0,
        })
    }

    /// Consent for `target` approved for one run or one session in `collection`, revoked when
    /// that collection's launches are forgotten; `None` for an HTTP target or without a
    /// process key.
    pub fn for_collection(collection: &Path, target: &McpTarget) -> Option<LaunchConsent> {
        target
            .launch()
            .and_then(|launch| LaunchConsent::approved(collection, launch))
    }

    /// Consent for a launch approved in `collection`; `None` without a process key.
    pub(crate) fn approved(collection: &Path, launch: &McpLaunch) -> Option<LaunchConsent> {
        let fingerprint = fingerprint(launch)?;
        let root = key(collection);
        let generation = generation(&root);
        Some(LaunchConsent {
            fingerprint,
            root: Some(root),
            generation,
        })
    }

    /// Whether this consent covers `target`'s command line exactly and its root's launches
    /// were not forgotten since; never without a process key.
    pub(crate) fn matches(&self, target: &McpTarget) -> bool {
        let current = self
            .root
            .as_deref()
            .is_none_or(|root| generation(root) == self.generation);
        current
            && target
                .launch()
                .and_then(fingerprint)
                .is_some_and(|f| f == self.fingerprint)
    }
}

// The fingerprint pins the command line, so it never prints.
impl fmt::Debug for LaunchConsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchConsent").finish_non_exhaustive()
    }
}

#[cfg(test)]
thread_local! {
    /// Makes the process key source fail on this thread, as on an OS without randomness.
    pub(crate) static NO_RANDOMNESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The key made once per process for consent fingerprints, or why the OS could not supply one;
/// without it no consent is made or matched, since a fixed key would be predictable.
pub(crate) fn process_key() -> Result<&'static LaunchKey, String> {
    static PROCESS_KEY: OnceLock<LaunchKey> = OnceLock::new();
    #[cfg(test)]
    if NO_RANDOMNESS.get() {
        return Err("no random key could be made: randomness is off for this test".into());
    }
    if let Some(key) = PROCESS_KEY.get() {
        return Ok(key);
    }
    // A failure stores nothing, so a later call asks the OS again; racing callers keep the
    // first key stored.
    let fresh = LaunchKey::random()?;
    Ok(PROCESS_KEY.get_or_init(|| fresh))
}

/// The launch's digest under the process key, so a consent means nothing outside the process
/// that made it and never carries the install key; `None` without a process key.
pub(crate) fn fingerprint(launch: &McpLaunch) -> Option<String> {
    process_key().ok().map(|key| digest(key, launch))
}

/// The install key file beside the trust file at `trust_path`.
pub(crate) fn key_path(trust_path: &Path) -> PathBuf {
    trust_path.with_file_name("script-trust.key")
}

/// The install key at `path`: 64 lowercase hex digits, surrounding whitespace ignored; `None`
/// when the file is missing, unreadable or malformed.
pub(crate) fn read_key(path: &Path) -> Option<LaunchKey> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    if text.len() != 64 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(LaunchKey::from_bytes(bytes))
}

/// The install key at `path`, made when missing or invalid. A valid key is never rewritten,
/// and the lock with a re-read inside it keeps two writers from making different keys.
pub(crate) fn read_or_make_key(path: &Path) -> Result<LaunchKey, TrustError> {
    if let Some(key) = read_key(path) {
        return Ok(key);
    }
    with_lock(path, || {
        if let Some(key) = read_key(path) {
            return Ok(key);
        }
        let key = LaunchKey::random().map_err(|message| TrustError::Io {
            path: path.to_path_buf(),
            message,
        })?;
        write_atomic(path, format!("{}\n", hex(&key.0)).as_bytes())?;
        Ok(key)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn launch(program: &str, args: &[&str], cwd: &str, env: &[(&str, &str)]) -> McpLaunch {
        McpLaunch::new(
            program.to_owned(),
            args.iter().map(|a| (*a).to_owned()).collect(),
            PathBuf::from(cwd),
            env.iter().map(|(n, v)| McpEnvVar::new(n, v)).collect(),
        )
    }

    #[test]
    fn same_line_compares_what_the_consent_covers() {
        let a = launch("node", &["x.js"], "/w", &[("A", "1"), ("B", "2")]);
        assert!(same_line(
            &a,
            &launch("node", &["x.js"], "/w", &[("B", "2"), ("A", "1")])
        ));
        assert!(!same_line(
            &a,
            &launch("node", &["y.js"], "/w", &[("A", "1"), ("B", "2")])
        ));
        assert!(!same_line(
            &a,
            &launch("node", &["x.js"], "/w", &[("A", "1"), ("B", "3")])
        ));
        assert!(!same_line(
            &a,
            &launch("node", &["x.js"], "/v", &[("A", "1"), ("B", "2")])
        ));
        assert!(!same_line(
            &a,
            &launch("npx", &["x.js"], "/w", &[("A", "1"), ("B", "2")])
        ));
    }

    fn key(byte: u8) -> LaunchKey {
        LaunchKey::from_bytes([byte; 32])
    }

    #[test]
    fn the_preimage_is_tagged_counted_and_length_prefixed() {
        fn field(want: &mut Vec<u8>, bytes: &[u8]) {
            want.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_be_bytes());
            want.extend_from_slice(bytes);
        }
        let mut want = Vec::new();
        field(&mut want, b"apinata-mcp-launch-v1");
        field(&mut want, b"p");
        want.extend_from_slice(&1u32.to_be_bytes());
        field(&mut want, b"a");
        field(&mut want, b"/c");
        want.extend_from_slice(&1u32.to_be_bytes());
        field(&mut want, b"K");
        field(&mut want, b"v");
        assert_eq!(preimage(&launch("p", &["a"], "/c", &[("K", "v")])), want);
    }

    #[test]
    fn the_digest_is_stable_lowercase_hex_under_one_key() {
        let l = launch("node", &["server.js"], "/w", &[("A", "1")]);
        let d = digest(&key(1), &l);
        assert_eq!(d, digest(&key(1), &l.clone()));
        assert_eq!(d.len(), 64);
        assert!(d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(d, digest(&key(2), &l));
    }

    #[test]
    fn every_part_of_the_command_line_changes_the_digest() {
        let base = digest(&key(1), &launch("node", &["s.js"], "/w", &[("A", "1")]));
        for other in [
            launch("nodejs", &["s.js"], "/w", &[("A", "1")]),
            launch("node", &["s.js", "-v"], "/w", &[("A", "1")]),
            launch("node", &["s.js"], "/x", &[("A", "1")]),
            launch("node", &["s.js"], "/w", &[("A", "2")]),
            launch("node", &["s.js"], "/w", &[("B", "1")]),
            launch("node", &["s.js"], "/w", &[]),
        ] {
            assert_ne!(digest(&key(1), &other), base, "{other:?}");
        }
    }

    #[test]
    fn a_command_line_and_its_split_form_have_different_digests() {
        let line = launch("npx -y server", &[], "/w", &[]);
        let split = launch("npx", &["-y", "server"], "/w", &[]);
        assert_ne!(digest(&key(1), &line), digest(&key(1), &split));
        assert!(!same_line(&line, &split));
    }

    #[test]
    fn env_order_does_not_matter() {
        let a = launch("n", &[], "/w", &[("A", "1"), ("B", "2")]);
        let b = launch("n", &[], "/w", &[("B", "2"), ("A", "1")]);
        assert_eq!(digest(&key(1), &a), digest(&key(1), &b));
    }

    #[test]
    fn counts_and_lengths_keep_fields_apart() {
        let joined = launch("n", &["ab"], "/w", &[]);
        let split = launch("n", &["a", "b"], "/w", &[]);
        assert_ne!(digest(&key(1), &joined), digest(&key(1), &split));
        let args_heavy = launch("n", &["a", "b", "c"], "d", &[]);
        let env_heavy = launch("n", &["a"], "b", &[("c", "d")]);
        assert_ne!(digest(&key(1), &args_heavy), digest(&key(1), &env_heavy));
    }

    #[test]
    fn random_keys_come_from_the_os_and_differ() {
        let a = LaunchKey::random().expect("OS randomness");
        let b = LaunchKey::random().expect("OS randomness");
        assert_ne!(a, b);
    }

    /// Makes this thread's process key source fail until dropped, so a panic still restores
    /// it. The switch is per thread: hold it across an await only on a current-thread runtime.
    struct NoRandomness;

    impl NoRandomness {
        fn on() -> NoRandomness {
            NO_RANDOMNESS.set(true);
            NoRandomness
        }
    }

    impl Drop for NoRandomness {
        fn drop(&mut self) {
            NO_RANDOMNESS.set(false);
        }
    }

    /// Runs `body` with this thread's process key source failing.
    fn without_randomness<R>(body: impl FnOnce() -> R) -> R {
        let _off = NoRandomness::on();
        body()
    }

    #[test]
    fn a_panic_without_randomness_still_restores_it() {
        let panicked = std::panic::catch_unwind(|| without_randomness(|| panic!("in the body")));
        assert!(panicked.is_err(), "the body panicked");
        assert!(
            process_key().is_ok(),
            "randomness stayed off after the panic"
        );
    }

    fn stdio(program: &str) -> McpTarget {
        use std::time::Duration;
        let cwd = std::env::temp_dir();
        let launch = McpLaunch::new(program.to_owned(), Vec::new(), cwd, Vec::new());
        McpTarget::stdio(launch, Duration::from_secs(1), Duration::from_secs(1))
    }

    #[test]
    fn without_randomness_no_consent_is_made_or_matched() {
        let t = stdio("node");
        let before = LaunchConsent::from_cli_flag(&t).expect("stdio");
        without_randomness(|| {
            assert!(LaunchConsent::from_cli_flag(&t).is_none());
            assert!(!before.matches(&t));
        });
        assert!(before.matches(&t));
    }

    #[test]
    fn without_randomness_the_trust_file_gives_no_consent() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut trust = crate::ScriptTrust::empty(dir.path().join("script-trust.json"));
        let t = stdio("node");
        trust.approve_launch(dir.path(), &t).unwrap();
        assert!(trust.launch_consent(dir.path(), &t).is_some());
        without_randomness(|| assert!(trust.launch_consent(dir.path(), &t).is_none()));
    }

    #[test]
    fn forgetting_launches_revokes_consents_already_handed_out_for_that_root() {
        let (dir, other) = (
            tempfile::TempDir::new().unwrap(),
            tempfile::TempDir::new().unwrap(),
        );
        let mut trust = crate::ScriptTrust::empty(dir.path().join("script-trust.json"));
        let t = stdio("node");
        trust.approve_launch(dir.path(), &t).unwrap();
        trust.approve_launch(other.path(), &t).unwrap();
        let consent = trust.launch_consent(dir.path(), &t).expect("approved");
        let kept = trust.launch_consent(other.path(), &t).expect("approved");
        let session = LaunchConsent::for_collection(dir.path(), &t).expect("stdio");
        let flag = LaunchConsent::from_cli_flag(&t).expect("stdio");
        trust.forget_launches(dir.path());
        assert!(!consent.matches(&t), "a trust-file consent outlived forget");
        assert!(!session.matches(&t), "a session consent outlived forget");
        assert!(kept.matches(&t), "another root's consent was revoked");
        assert!(flag.matches(&t), "the flag consent has no root to forget");
    }

    // A missing program would fail as Spawn, so the key error proves the spawn never ran.
    #[tokio::test]
    async fn without_randomness_connect_refuses_before_spawning() {
        use crate::{ExecOptions, Executor, McpError, McpOptions};
        let t = stdio("/nonexistent/apinata-no-such-mcp-server");
        let consent = LaunchConsent::from_cli_flag(&t).expect("stdio");
        let exec = Executor::new(ExecOptions::new()).unwrap();
        let off = NoRandomness::on();
        let refused = exec
            .connect_mcp(&t, McpOptions::new().consent(consent))
            .await;
        drop(off);
        let Err(err) = refused else {
            panic!("a launch without a process key connected");
        };
        assert!(matches!(err, McpError::NoLaunchKey { .. }), "{err:?}");
        assert!(
            err.to_string().contains("no random key could be made"),
            "{err}"
        );
    }

    #[test]
    fn debug_never_shows_env_values() {
        let l = launch("n", &[], "/w", &[("API_TOKEN", "s3cr3t-debug")]);
        assert!(!format!("{l:?}").contains("s3cr3t-debug"));
        assert!(!format!("{:?}", key(7)).contains('7'));
    }

    #[test]
    fn a_flag_consent_covers_exactly_its_own_launch() {
        use std::time::Duration;
        let target = |arg: &str| {
            McpTarget::stdio(
                launch("node", &[arg], "/w", &[]),
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
        };
        let consent = LaunchConsent::from_cli_flag(&target("a.js")).expect("stdio");
        assert!(consent.matches(&target("a.js")));
        assert!(!consent.matches(&target("b.js")));
        assert!(
            !format!("{consent:?}")
                .contains(&fingerprint(target("a.js").launch().unwrap()).unwrap())
        );
    }

    fn secret_row(name: &str) -> McpEnvVar {
        let mut row = McpEnvVar::new(name, "/nonexistent/apinata-1475.so");
        row.secret = true;
        row
    }

    #[test]
    fn command_naming_env_names_load_or_run_code_in_any_case() {
        for name in [
            "GIT_ASKPASS",
            "git_editor",
            "Git_Sequence_Editor",
            "GIT_PAGER",
            "git_external_diff",
            "GIT_PROXY_COMMAND",
            "Git_Template_Dir",
            "git_dir",
            "SSH_ASKPASS",
            "sudo_askpass",
            "SUDO_EDITOR",
            "NullCmd",
            "READNULLCMD",
            "editor",
            "Visual",
            "PAGER",
            "ManPager",
            "browser",
            "LESSOPEN",
            "lessclose",
            "npm_config_script_shell",
        ] {
            assert!(loads_code(name), "{name}");
            assert!(secret_row(name).hides_code(), "{name}");
        }
    }

    #[test]
    fn names_that_only_look_like_command_names_do_not_match() {
        for name in [
            "OLD_EDITOR",
            "EDITOR_X",
            "GIT_CONFIG",
            "git_config",
            "SSH_ASKPASS_REQUIRE",
            "NPM_CONFIG_REGISTRY",
            "PAGERS",
            "MY_BROWSER",
            "GIT_DIRS",
        ] {
            assert!(!loads_code(name), "{name}");
            assert!(!secret_row(name).hides_code(), "{name}");
        }
    }

    #[test]
    fn a_plain_editor_value_does_not_hide_code() {
        assert!(!McpEnvVar::new("EDITOR", "vim").hides_code());
        assert!(!McpEnvVar::new("GIT_ASKPASS", "/usr/bin/ksshaskpass").hides_code());
    }

    #[test]
    fn a_hidden_value_on_a_code_loading_name_hides_code() {
        for name in [
            "LD_PRELOAD",
            "node_options",
            "DYLD_INSERT_LIBRARIES",
            "BASH_FUNC_f%%",
            "PYTHONPATH",
            "Path",
            "GIT_CONFIG_PARAMETERS",
        ] {
            assert!(secret_row(name).hides_code(), "{name}");
        }
    }

    #[test]
    fn a_plain_value_or_an_ordinary_name_does_not_hide_code() {
        assert!(!McpEnvVar::new("LD_PRELOAD", "/x.so").hides_code());
        assert!(!McpEnvVar::new("NODE_OPTIONS", "1").hides_code());
        for name in ["TOKEN", "OLD_PRELOAD", "PATHEXT", "MY_LD_PATH", "PATH_INFO"] {
            assert!(!secret_row(name).hides_code(), "{name}");
        }
    }

    #[test]
    fn loads_code_matches_prefixes_and_exact_names_in_any_case() {
        for name in [
            "LD_LIBRARY_PATH",
            "ld_preload",
            "DYLD_LIBRARY_PATH",
            "LDR_CNTRL",
            "_RLD_ROOT",
            "GIT_CONFIG_COUNT",
            "BASH_FUNC_x%%",
            "ENV",
            "bash_env",
            "JAVA_TOOL_OPTIONS",
            "PERL5OPT",
            "RUBYOPT",
            "PYTHONSTARTUP",
            "LUA_INIT",
            "PATH",
        ] {
            assert!(loads_code(name), "{name}");
        }
        for name in [
            "",
            "LD",
            "HOME",
            "ENVIRONMENT",
            "PATHEXT",
            "XLD_PRELOAD",
            "NODE_ENV",
            "PYTHONUNBUFFERED",
        ] {
            assert!(!loads_code(name), "{name}");
        }
    }
}
