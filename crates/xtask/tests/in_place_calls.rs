//! Which sources remove or rename a file of a collection by themselves. All others go through
//! core's `in_place`, which looks at the folders on the way first. This reads text only.

use crate::foreign_patterns::source_files;

const CORE: &str = "crates/apinata-core/src/";
const CLI_IMPORT: &str = "crates/apinata-cli/src/import.rs";
const CALLS: [&str; 4] = ["remove_file", "remove_dir_all", "remove_dir", "rename"];

/// The files that work on items or environments of a collection.
fn is_guarded(file: &str) -> bool {
    let Some(core) = file.strip_prefix(CORE) else {
        return file == CLI_IMPORT;
    };
    let named = [
        "collection.rs",
        "env_ops.rs",
        "global_env.rs",
        "import/place.rs",
        "import/request.rs",
    ];
    let test = core.ends_with("tests.rs");
    !test && (core.starts_with("collection/") || named.contains(&core))
}

/// `text` up to its unit tests, without comments.
fn code(text: &str) -> String {
    let code = text.split("#[cfg(test)]\nmod tests {").next();
    let lines = code.unwrap_or_default().lines();
    let kept = lines.filter(|line| !line.trim_start().starts_with("//"));
    kept.collect::<Vec<_>>().join("\n")
}

/// How often `code` calls or names one of the four functions of `std::fs`, by its path.
fn raw_calls(code: &str) -> usize {
    let other = |c: char| !c.is_alphanumeric() && c != '_';
    let names = code
        .split("fs::")
        .skip(1)
        .filter_map(|r| r.split(other).next());
    names.filter(|name| CALLS.contains(name)).count()
}

/// Whether an import brings in one of the functions, or all of them, or `fs` by another name.
fn hides_calls(code: &str) -> bool {
    let imports = code
        .split("use ")
        .skip(1)
        .filter_map(|r| r.split(';').next());
    imports.filter(|i| i.contains("fs")).any(|import| {
        let mut words = import.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '*');
        import.contains("fs as ")
            || (import.contains("fs::") && words.any(|w| w == "*" || CALLS.contains(&w)))
    })
}

#[test]
fn only_these_files_remove_or_rename_by_themselves() {
    let mut found = Vec::new();
    for (file, text) in source_files() {
        if !is_guarded(&file) {
            continue;
        }
        let code = code(&text);
        assert!(!hides_calls(&code), "{file} imports a call by name");
        let calls = raw_calls(&code);
        if calls > 0 {
            found.push((file, calls));
        }
    }
    found.sort();
    let core = |file: &str| format!("{CORE}{file}");
    let expected = [
        // Takes back the empty folders the import made.
        (CLI_IMPORT.to_owned(), 1),
        // Checks every entry against the copy itself, and handles read-only ones.
        (core("collection/copied.rs"), 5),
        // A whole new collection, which nothing else knows of yet.
        (core("collection/create.rs"), 3),
        // Takes `.env` or `.gitignore` away again where there was none before.
        (core("collection/dotenv_write.rs"), 1),
        // Takes back the empty folder it made in the call before.
        (core("env_ops.rs"), 1),
    ];
    assert_eq!(found, expected);
}

#[test]
fn the_search_finds_calls_and_imports() {
    let text = "// fs::rename(a, b)\nstd::fs::rename(a, b);\nfs::remove_dir_all(x);\n\
                fs::remove_dir(x);\nspot.rename(&to);\n#[cfg(test)]\nmod tests {\nfs::rename(a, b);";
    assert_eq!(raw_calls(&code(text)), 3);
    let named = "dirs.iter().map(fs::remove_dir);\nretry(fs::remove_file, path);";
    assert_eq!(raw_calls(named), 2);
    let longer = "fs::rename_all(a);\nfs::remove_dir_entry(b);\nmap(fs::remove_files);";
    assert_eq!(raw_calls(longer), 0);
    for import in [
        "use std::fs::rename;",
        "use std::fs::{self, remove_file as rm};",
        "use std::{fs::{\n    remove_dir}, io};",
        "use std::fs::*;",
        "use std::fs as disk;",
    ] {
        assert!(hides_calls(import), "{import}");
    }
    for import in [
        "use std::fs;",
        "use std::fs::{self, File};",
        "use std::{fs, io};",
    ] {
        assert!(!hides_calls(import), "{import}");
    }
}
