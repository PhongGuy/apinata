//! A throwaway repository for unit tests of git's private steps, on every platform.
#![allow(dead_code)] // each test module uses a different subset

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::GitOptions;
use super::run::{SCRUBBED, git_input};

pub(super) struct Bed {
    dir: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) opts: GitOptions,
}

impl Bed {
    /// An empty repository on `main`, with its own identity, fixed dates and no user config.
    pub(super) fn new() -> Bed {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("empty.gitconfig");
        fs::write(&config, "").unwrap();
        fs::create_dir(dir.path().join("home")).unwrap();
        let opts = GitOptions::new()
            .timeout(Duration::from_secs(60))
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_SYSTEM", &config)
            .env("HOME", dir.path().join("home"))
            .env("GIT_CEILING_DIRECTORIES", dir.path())
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z");
        let root = dir.path().join("repo");
        fs::create_dir(&root).unwrap();
        let bed = Bed { dir, root, opts };
        bed.git(&["init", "-q", "-b", "main"]);
        bed.git(&["config", "user.name", "Test"]);
        bed.git(&["config", "user.email", "test@example.com"]);
        bed
    }

    /// The folder beside the repository.
    pub(super) fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The same repository after its folder was moved to `root`.
    pub(super) fn moved_to(self, root: PathBuf) -> Bed {
        Bed { root, ..self }
    }

    /// Git in the repository; it must succeed. Returns its stdout.
    pub(super) fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(&self.root);
        for (key, value) in &self.opts.env {
            cmd.env(key, value);
        }
        for name in SCRUBBED {
            cmd.env_remove(name);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    pub(super) fn write(&self, rel: &str, text: &str) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub(super) fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.root.join(rel)).unwrap()
    }

    /// Write each text (`None` deletes), commit everything, and return the new tip.
    pub(super) fn commit(&self, edits: &[(&str, Option<&str>)]) -> String {
        for (rel, text) in edits {
            match text {
                Some(text) => self.write(rel, text),
                None => fs::remove_file(self.root.join(rel)).unwrap(),
            }
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "edit"]);
        self.head()
    }

    pub(super) fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// `git status --porcelain`; empty when nothing changed.
    pub(super) fn status(&self) -> String {
        self.git(&["status", "--porcelain"])
    }

    /// A commit on `parent` whose tree also holds the blob of `from` at `name`, which git
    /// itself need not accept as a path.
    pub(super) fn with_name(&self, parent: &str, from: &str, name: &str) -> String {
        let blob = self.git(&["rev-parse", &format!("{parent}:{from}")]);
        let tree = self.git(&["ls-tree", parent]);
        let lines = format!("{tree}100644 blob {}\t{name}\n", blob.trim());
        let out = git_input(&["mktree"], lines.into_bytes(), &self.root, &self.opts).unwrap();
        assert!(out.status.success(), "mktree");
        let tree = String::from_utf8(out.stdout).unwrap();
        let made = self.git(&["commit-tree", tree.trim(), "-p", parent, "-m", "odd name"]);
        made.trim().to_owned()
    }

    /// The options with a `git` that runs the shell lines `body` before the real one, whose path
    /// is in `$real`.
    #[cfg(unix)]
    pub(super) fn with_git(&self, body: &str) -> GitOptions {
        let sh = |script: &str, args: &[&str]| {
            let mut cmd = Command::new("sh");
            let out = cmd.args(["-c", script, "sh"]).args(args).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let real = sh("command -v git", &[]);
        let bin = self.dir().join("bin");
        fs::create_dir(&bin).unwrap();
        let text = format!(
            "#!/bin/sh\nreal='{}'\n{body}\nexec \"$real\" \"$@\"\n",
            real.trim()
        );
        // Another process writes it: a file this one still holds open could not be started.
        let make = "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"";
        sh(make, &[&text, bin.join("git").to_str().unwrap()]);
        let mut path = bin.into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap());
        self.opts.clone().env("PATH", path)
    }

    /// A commit on `parent` that also holds each text at its path, made without the index or the
    /// disk, which may take two of the names for one.
    pub(super) fn beside(&self, parent: &str, files: &[(&str, &str)]) -> String {
        let mut input = format!(
            "commit refs/heads/beside\ncommitter T <t@example.com> 1 +0000\ndata 1\nx\nfrom {parent}\n"
        );
        for (path, text) in files {
            input.push_str(&format!(
                "M 100644 inline {path}\ndata {}\n{text}\n",
                text.len()
            ));
        }
        let args = [
            "-c",
            "core.ignorecase=false",
            "fast-import",
            "--quiet",
            "--force",
        ];
        let out = git_input(&args, input.into_bytes(), &self.root, &self.opts).unwrap();
        assert!(out.status.success(), "fast-import");
        self.git(&["rev-parse", "refs/heads/beside"])
            .trim()
            .to_owned()
    }

    /// Whether this disk ignores case.
    pub(super) fn ignores_case(&self) -> bool {
        self.root.join(".GIT").exists()
    }

    /// Put `text` at `rel` as git does: what was there is removed first, so the file gets the
    /// name `rel` also where another spelling led to it.
    pub(super) fn replace(&self, rel: &str, text: &str) {
        let _ = fs::remove_file(self.root.join(rel));
        self.write(rel, text);
    }

    /// The names in the git folder that start with `prefix`.
    pub(super) fn left(&self, prefix: &str) -> Vec<String> {
        fs::read_dir(self.root.join(".git"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with(prefix))
            .collect()
    }
}
