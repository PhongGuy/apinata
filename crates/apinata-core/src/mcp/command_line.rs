//! Splitting a pasted command line into a program and its arguments, without expanding or
//! running anything, and refusing any line a shell would have changed before running it.

use std::ops::Range;

use crate::import::curl::shell;
use crate::import::{CurlError, CurlSyntax};

/// Why a command line was not split into words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommandLineError {
    /// A quote is never closed.
    #[error("a quote is never closed")]
    UnclosedQuote,
    /// A pipe, redirect or other shell operator, or Windows cmd or PowerShell line syntax.
    #[error("it uses shell syntax such as a pipe, a redirect or a line continuation")]
    ShellSyntax,
    /// A `$` or a backtick a shell would expand.
    #[error("it has a `$` or a backtick, which a shell would expand")]
    Expansion,
    /// A word starts with `~`, which a shell would replace with a home directory.
    #[error("a word starts with `~`, which a shell would expand")]
    HomeDirectory,
    /// The line starts with a `NAME=value` assignment instead of a program.
    #[error("it starts with a NAME=value assignment")]
    Assignment,
    /// A `{{...}}` placeholder holds a space or a quote, so its extent is unclear.
    #[error("a {{{{...}}}} placeholder holds a space or a quote")]
    Placeholder,
    /// A backslash whose meaning differs between Windows paths and shell escapes.
    #[error("it has a backslash that could be a path separator or an escape")]
    Backslash,
}

/// Splits `text` into words as a POSIX shell would, removing quotes and expanding nothing;
/// `{{...}}` placeholders stay as written. Fails when a shell would have changed the line
/// (operators, expansions, a leading assignment) or, on Windows, when a backslash is ambiguous.
pub fn split_command_line(text: &str) -> Result<Vec<String>, CommandLineError> {
    split_for(text, cfg!(windows))
}

fn split_for(text: &str, is_windows: bool) -> Result<Vec<String>, CommandLineError> {
    let held = placeholder_ranges(text)?;
    let split = shell::split(text).map_err(|e| match e {
        CurlError::Syntax {
            form: CurlSyntax::UnclosedQuote,
            ..
        } => CommandLineError::UnclosedQuote,
        _ => CommandLineError::ShellSyntax,
    })?;
    if split.tail.is_some() {
        return Err(CommandLineError::ShellSyntax);
    }
    refuse_shell_rewrites(text, is_windows, &held)?;
    let words: Vec<String> = split.words.into_iter().map(|word| word.text).collect();
    if words.first().is_some_and(|first| is_assignment(first)) {
        return Err(CommandLineError::Assignment);
    }
    Ok(words)
}

/// The byte range of every `{{...}}` in `text`. One holding whitespace or a quote is refused,
/// since the splitter would cut it or pair its quote with one outside.
fn placeholder_ranges(text: &str) -> Result<Vec<Range<usize>>, CommandLineError> {
    let mut ranges = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|at| from + at) {
        let Some(close) = text[open + 2..].find("}}").map(|at| open + 2 + at) else {
            break;
        };
        let inner = &text[open + 2..close];
        if inner.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"') {
            return Err(CommandLineError::Placeholder);
        }
        from = close + 2;
        ranges.push(open..from);
    }
    Ok(ranges)
}

/// Walks the raw line with the splitter's quoting rules and refuses what a shell would have
/// rewritten before running it. The placeholder ranges in `held` are passed over whole.
fn refuse_shell_rewrites(
    text: &str,
    is_windows: bool,
    held: &[Range<usize>],
) -> Result<(), CommandLineError> {
    #[derive(PartialEq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|&(_, c)| c);
    let line_end = |i: usize| match (at(i), at(i + 1)) {
        (Some('\n'), _) => 1,
        (Some('\r'), Some('\n')) => 2,
        _ => 0,
    };
    let mut quote = Quote::None;
    let mut word_start = true;
    let mut i = 0;
    while let Some(&(offset, c)) = chars.get(i) {
        if let Some(range) = held.iter().find(|range| range.start == offset) {
            while chars.get(i).is_some_and(|&(o, _)| o < range.end) {
                i += 1;
            }
            word_start = false;
            continue;
        }
        i += 1;
        match (&quote, c) {
            (Quote::Single, '\'') | (Quote::Double, '"') => quote = Quote::None,
            (Quote::Single, _) => {}
            (_, '$' | '`') => return Err(CommandLineError::Expansion),
            (Quote::None, ' ' | '\t' | '\r' | '\n') => {
                word_start = true;
                continue;
            }
            // A backslash before a line end joins two lines and means the same everywhere.
            (Quote::None, '\\') if line_end(i) > 0 => {
                i += line_end(i);
                continue;
            }
            (Quote::Double, '\\') if !matches!(at(i), Some('"' | '\\' | '$' | '`')) => {}
            (_, '\\') if is_windows => return Err(CommandLineError::Backslash),
            // An escaped `$` or backtick is left for the next turn, which refuses it.
            (_, '\\') if !matches!(at(i), Some('$' | '`')) => i += 1,
            (Quote::None, '\'') => quote = Quote::Single,
            (Quote::None, '"') => quote = Quote::Double,
            (Quote::None, '~') if word_start => return Err(CommandLineError::HomeDirectory),
            // The splitter drops a comment; refusing keeps every argument the user pasted.
            (Quote::None, '#') if word_start => return Err(CommandLineError::ShellSyntax),
            _ => {}
        }
        word_start = false;
    }
    Ok(())
}

/// Whether `word` reads `NAME=...` with a shell variable name before the `=`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::CommandLineError::{
        Assignment, Backslash, Expansion, HomeDirectory, Placeholder, ShellSyntax, UnclosedQuote,
    };
    use super::*;

    #[test]
    fn a_comment_mark_at_a_word_start_is_refused_not_dropped() {
        // A shell would drop the rest of the line; losing arguments silently is worse.
        for is_windows in [false, true] {
            assert_eq!(split_for("npx server #fff", is_windows), Err(ShellSyntax));
            assert_eq!(split_for("npx server # note", is_windows), Err(ShellSyntax));
            assert_eq!(
                words("npx server '#fff' a#b", is_windows),
                vec!["npx", "server", "#fff", "a#b"]
            );
        }
    }

    fn words(text: &str, is_windows: bool) -> Vec<String> {
        split_for(text, is_windows).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn a_command_line_splits_into_its_words_on_every_platform() {
        for (text, want) in [
            (
                "npx -y @scope/server --flag value",
                vec!["npx", "-y", "@scope/server", "--flag", "value"],
            ),
            ("  npx   -y\tserver  ", vec!["npx", "-y", "server"]),
            ("npx", vec!["npx"]),
            ("", vec![]),
            (
                "node 'my server.js' \"a b\" ''",
                vec!["node", "my server.js", "a b", ""],
            ),
            ("node --name='it is'fine", vec!["node", "--name=it isfine"]),
            (
                "uvx server --url https://x.test/?a=1&b=2",
                vec!["uvx", "server", "--url", "https://x.test/?a=1&b=2"],
            ),
            (
                "{{bin}} --port {{$randomInt}} '{{dir}}/x'",
                vec!["{{bin}}", "--port", "{{$randomInt}}", "{{dir}}/x"],
            ),
            (
                "node '$HOME `x` ~' a~b --dir=~",
                vec!["node", "$HOME `x` ~", "a~b", "--dir=~"],
            ),
            ("node x --env A=b", vec!["node", "x", "--env", "A=b"]),
            ("./a=b x", vec!["./a=b", "x"]),
            ("npx \\\n  -y server", vec!["npx", "-y", "server"]),
            (
                r#""C:\Program Files\nodejs\npx.cmd" -y x"#,
                vec![r"C:\Program Files\nodejs\npx.cmd", "-y", "x"],
            ),
            (r"node 'C:\tools\s.js'", vec!["node", r"C:\tools\s.js"]),
        ] {
            for is_windows in [false, true] {
                assert_eq!(
                    words(text, is_windows),
                    want,
                    "{text} (windows: {is_windows})"
                );
            }
        }
    }

    #[test]
    fn a_line_a_shell_would_change_is_refused_on_every_platform() {
        for (text, want) in [
            ("node 'server.js", UnclosedQuote),
            ("node \"server.js", UnclosedQuote),
            ("npx server | tee log", ShellSyntax),
            ("npx server > log", ShellSyntax),
            ("npx server && echo done", ShellSyntax),
            ("npx server; echo done", ShellSyntax),
            ("npx server &", ShellSyntax),
            ("npx ^\"server^\"", ShellSyntax),
            ("npx `\n -y server", ShellSyntax),
            ("node $HOME/server.js", Expansion),
            ("node \"${HOME}/server.js\"", Expansion),
            ("node $(which server)", Expansion),
            ("node `which server`", Expansion),
            ("node $'a\\nb'", Expansion),
            ("node x{{a}}$b", Expansion),
            ("~/bin/server --x", HomeDirectory),
            ("node ~/server.js", HomeDirectory),
            ("node ~", HomeDirectory),
            ("API_KEY=abc npx server", Assignment),
            ("_k9=1 npx server", Assignment),
            ("node {{my var}} x", Placeholder),
            ("node {{a'b}} x", Placeholder),
            ("node {{a\"b}} x", Placeholder),
        ] {
            for is_windows in [false, true] {
                assert_eq!(
                    split_for(text, is_windows),
                    Err(want),
                    "{text} (windows: {is_windows})"
                );
            }
        }
    }

    #[test]
    fn a_backslash_is_an_escape_off_windows_and_refused_on_it() {
        for (text, want) in [
            (r"node my\ server.js x", vec!["node", "my server.js", "x"]),
            (r"C:\tools\server.exe --x", vec!["C:toolsserver.exe", "--x"]),
            (r#"node "say \"hi\"" x"#, vec!["node", r#"say "hi""#, "x"]),
            (r#"node "C:\\tools" x"#, vec!["node", r"C:\tools", "x"]),
        ] {
            assert_eq!(words(text, false), want, "{text}");
            assert_eq!(split_for(text, true), Err(Backslash), "{text}");
        }
    }
}
