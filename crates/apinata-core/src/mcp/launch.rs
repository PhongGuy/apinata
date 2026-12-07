//! A stdio MCP item's resolved command line, and the keyed digest that pins consent to it.

use std::fmt;
use std::path::{Path, PathBuf};

use rand::{TryRngCore, rngs::OsRng};

use crate::digest::hex;
use crate::digest_key::mac;

/// Domain separation for the launch encoding, so its digest can never match another use of a key.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "launch consent is not wired yet")
)]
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
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "launch consent is not wired yet")
)]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LaunchKey([u8; 32]);

impl LaunchKey {
    /// A fresh key from the OS generator; an error when the OS cannot supply randomness.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "launch consent is not wired yet")
    )]
    pub(crate) fn random() -> Result<LaunchKey, String> {
        let mut bytes = [0u8; 32];
        OsRng
            .try_fill_bytes(&mut bytes)
            .map_err(|e| format!("no random key could be made: {e}"))?;
        Ok(LaunchKey(bytes))
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "launch consent is not wired yet")
    )]
    pub(crate) fn from_bytes(bytes: [u8; 32]) -> LaunchKey {
        LaunchKey(bytes)
    }
}

impl fmt::Debug for LaunchKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LaunchKey(..)")
    }
}

/// The launch as bytes: every field length-prefixed and every list counted (u32 big-endian),
/// with env pairs sorted by name, so no two different launches share an encoding.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "launch consent is not wired yet")
)]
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
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "launch consent is not wired yet")
)]
pub(crate) fn digest(key: &LaunchKey, launch: &McpLaunch) -> String {
    hex(&mac(&key.0, &[&preimage(launch)]))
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

    #[test]
    fn debug_never_shows_env_values() {
        let l = launch("n", &[], "/w", &[("API_TOKEN", "s3cr3t-debug")]);
        assert!(!format!("{l:?}").contains("s3cr3t-debug"));
        assert!(!format!("{:?}", key(7)).contains('7'));
    }
}
