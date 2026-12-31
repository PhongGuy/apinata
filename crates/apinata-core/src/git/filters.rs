//! The person's filters for git calls whose work tree is another folder. Git starts a filter in its
//! work tree, where a script of the repository is missing, and goes on without one that fails.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use super::GitOptions;
use super::dotenv::in_git;
use super::run;

/// The commands git has for one filter; `None` for one that is not set or empty.
#[derive(Default)]
struct Driver {
    clean: Option<Vec<u8>>,
    smudge: Option<Vec<u8>>,
    process: Option<Vec<u8>>,
}

impl Driver {
    fn commands(&self) -> impl Iterator<Item = &[u8]> {
        [&self.clean, &self.smudge, &self.process]
            .into_iter()
            .filter_map(|command| command.as_deref())
    }
}

/// Every filter that git's config names, by its name.
pub(super) struct Filters(BTreeMap<Vec<u8>, Driver>);

impl Filters {
    /// The filters as git at `top` with `options` has them.
    pub(super) fn read(top: &Path, options: &GitOptions) -> Result<Self, String> {
        let args = ["config", "-z", "--get-regexp", r"^filter\."];
        let out = run::git(&args, top, options).map_err(|e| e.to_string())?;
        // Exit 1 says that there is none.
        if !matches!(out.status.code(), Some(0 | 1)) {
            return Err(out.failed(&args).to_string());
        }
        let mut drivers: BTreeMap<Vec<u8>, Driver> = BTreeMap::new();
        for entry in out.stdout.split(|&b| b == 0) {
            // `filter.<name>.<key>`, then a line end and the value; the last one counts.
            let mut halves = entry.splitn(2, |&b| b == b'\n');
            let key = halves.next().and_then(|key| key.strip_prefix(b"filter."));
            let Some(key) = key else { continue };
            let Some(dot) = key.iter().rposition(|&b| b == b'.') else {
                continue;
            };
            let driver = drivers.entry(key[..dot].to_vec()).or_default();
            let command = halves.next().filter(|command| !command.is_empty());
            let command = command.map(<[u8]>::to_vec);
            match &key[dot + 1..] {
                b"clean" => driver.clean = command,
                b"smudge" => driver.smudge = command,
                b"process" => driver.process = command,
                _ => {}
            }
        }
        Ok(Self(drivers))
    }

    /// Whether the filter `name` has a command that names one of `paths`, which lie in the top
    /// folder: such a file is a script of the repository.
    pub(super) fn runs(&self, name: &[u8], paths: &[&[u8]]) -> bool {
        let Some(driver) = self.0.get(name) else {
            return false;
        };
        let mut words = driver
            .commands()
            .flat_map(|command| command.split(|b| b" \t\n\"'`;|&()<>=$".contains(b)))
            .map(|word| word.strip_prefix(b"./").unwrap_or(word));
        words.any(|word| {
            let is = |path: &&[u8]| {
                let before = word.strip_suffix(*path);
                before.is_some_and(|before| before.is_empty() || before.ends_with(b"/"))
            };
            paths.iter().any(is)
        })
    }
}

/// `options` for a call at `top` whose work tree is another folder: each filter starts at `top`, as
/// in git's own switch, and a git that it starts finds the repository there. That git keeps the
/// index of the call, so it can't change the person's.
pub(super) fn at_top(top: &Path, options: &GitOptions) -> Result<GitOptions, String> {
    let filters = Filters::read(top, options)?;
    let mut start = b"cd '".to_vec();
    for &b in &in_git(top) {
        match b {
            b'\'' => start.extend_from_slice(br"'\''"),
            b => start.push(b),
        }
    }
    start.extend_from_slice(b"' || exit 1; unset GIT_DIR GIT_WORK_TREE; ");
    let count = config_count(options);
    start.extend(
        match count {
            0 => "unset GIT_CONFIG_COUNT; ".to_owned(),
            count => format!("GIT_CONFIG_COUNT={count}; export GIT_CONFIG_COUNT; "),
        }
        .into_bytes(),
    );
    // Git puts a name in place of `%f` in these two, and there a plain `%` is written twice.
    let doubled: Vec<u8> = start
        .iter()
        .flat_map(|&b| std::iter::repeat_n(b, if b == b'%' { 2 } else { 1 }))
        .collect();
    let mut config = Vec::new();
    for (name, driver) in &filters.0 {
        let commands = [
            ("clean", &driver.clean, &doubled),
            ("smudge", &driver.smudge, &doubled),
            ("process", &driver.process, &start),
        ];
        for (key, command, start) in commands {
            if let Some(command) = command {
                config.push((full_key(name, key), [start, command.as_slice()].concat()));
            }
        }
    }
    with_config(options, config)
}

/// `options` under which a filter that is missing or fails is an error for git, so that no text is
/// taken for filtered that is not. A filter that only works one way stays allowed.
pub(super) fn strict(top: &Path, options: &GitOptions) -> Result<GitOptions, String> {
    let filters = Filters::read(top, options)?;
    let mut config = Vec::new();
    for (name, driver) in &filters.0 {
        config.push((full_key(name, "required"), b"true".to_vec()));
        for (key, command) in [("clean", &driver.clean), ("smudge", &driver.smudge)] {
            if command.is_none() && driver.process.is_none() {
                config.push((full_key(name, key), b"cat".to_vec()));
            }
        }
    }
    with_config(options, config)
}

fn full_key(name: &[u8], key: &str) -> Vec<u8> {
    [b"filter.", name, b".", key.as_bytes()].concat()
}

/// How many settings `options` or the process give to git in its environment.
fn config_count(options: &GitOptions) -> usize {
    let count = options.env_value("GIT_CONFIG_COUNT");
    count.and_then(|n| n.trim().parse().ok()).unwrap_or(0)
}

/// `options` with `config` after the settings that the environment has already. Not with `-c`, which
/// ends a name at its first `=`.
fn with_config(
    options: &GitOptions,
    config: Vec<(Vec<u8>, Vec<u8>)>,
) -> Result<GitOptions, String> {
    let mut options = options.clone();
    let mut count = config_count(&options);
    for (key, value) in config {
        options = options
            .env(format!("GIT_CONFIG_KEY_{count}"), os(&key)?)
            .env(format!("GIT_CONFIG_VALUE_{count}"), os(&value)?);
        count += 1;
    }
    Ok(match count {
        0 => options,
        count => options.env("GIT_CONFIG_COUNT", count.to_string()),
    })
}

/// Git's bytes as a value of this system's environment.
fn os(bytes: &[u8]) -> Result<OsString, String> {
    #[cfg(unix)]
    return Ok(<OsString as std::os::unix::ffi::OsStringExt>::from_vec(
        bytes.to_vec(),
    ));
    #[cfg(not(unix))]
    String::from_utf8(bytes.to_vec())
        .map(OsString::from)
        .map_err(|_| "a filter in git's config is not UTF-8".to_owned())
}
