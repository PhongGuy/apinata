//! `apinata init`: create an empty collection, the same files the desktop app's New collection writes.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::anyhow;
use apinata_core::{Collection, CreateError, GitOptions};

use crate::EXIT_USAGE;

#[derive(clap::Args)]
pub struct InitArgs {
    /// The directory to create the collection in; created when missing. Defaults to the working
    /// directory.
    #[arg(value_name = "DIR", default_value = ".")]
    pub dir: PathBuf,
    /// The collection's name; defaults to the directory's name.
    #[arg(long)]
    pub name: Option<String>,
    /// Also make the new collection a git repository with `.env` ignored, as `apinata git
    /// init` does.
    #[arg(long)]
    pub git: bool,
}

/// Create the collection and print one line naming it; every failure to create exits 3. With
/// `--git`, a repository that could not be made leaves the collection in place and exits 1, so
/// a script still notices.
pub fn run(args: &InitArgs) -> ExitCode {
    match create(args) {
        Ok(collection) => {
            outln!(
                "Created collection \"{}\" in {}",
                collection.name(),
                collection.root().display()
            );
            if args.git {
                return init_git(collection.root());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

fn create(args: &InitArgs) -> anyhow::Result<Collection> {
    // Resolve the directory first so `.` or a trailing `..` still yields a real folder name,
    // which is what the app names a new collection after.
    let dir = std::fs::canonicalize(&args.dir).or_else(|_| std::path::absolute(&args.dir))?;
    let root_file = dir.join("opencollection.yml");
    if root_file.exists() {
        return Err(anyhow!(
            "{} already holds a collection ({} exists)",
            dir.display(),
            root_file.display()
        ));
    }
    let name = args.name.clone().unwrap_or_else(|| folder_name(&dir));
    Collection::create(&dir, &name).map_err(|e| match e {
        CreateError::NotEmpty { path } => anyhow!(
            "{} is not empty; choose an empty directory or a new one",
            path.display()
        ),
        e => anyhow!(e),
    })
}

// The same words as `apinata git init`, with a refusal or git failure reported after the fact.
fn init_git(root: &Path) -> ExitCode {
    match apinata_core::init_repo(root, &GitOptions::new()) {
        Ok(done) => {
            outln!("Initialised a git repository in {}", root.display());
            if done.gitignore_added {
                outln!("Added .env to .gitignore");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!(
                "error: No git repository was created. {}",
                sentence(&e.to_string())
            );
            ExitCode::FAILURE
        }
    }
}

/// `text` with its first letter raised, so a reason reads as a sentence of its own.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The directory's last component, as the app names a collection after its folder.
fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
