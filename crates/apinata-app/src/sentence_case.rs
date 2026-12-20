//! Turning one of core's lower-case messages into a sentence for display.

/// `text` with its first letter upper-cased, unless its first word is one whose case matters:
/// a URL, host, path, file name or code-like name. The app's error texts and notes all come here.
pub fn sentence_case(text: &str) -> String {
    let word = text.split_whitespace().next().unwrap_or_default();
    if case_matters(word.trim_end_matches([':', ';', ',', '.', '!', '?'])) {
        return text.to_owned();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

// Narrow on purpose: an ordinary hyphenated word such as `pre-request` is still capitalised.
fn case_matters(word: &str) -> bool {
    word == "localhost"
        || word.contains(['_', '@', '='])
        || word.contains("{{")
        || is_dotted_or_path(word)
        || is_host_port(word)
        || is_camel(word)
        || is_header_name(word)
}

// Abbreviations of single letters (`e.g`, `i/o`) are not names.
fn is_dotted_or_path(word: &str) -> bool {
    word.contains(['.', '/', '\\']) && word.split(['.', '/', '\\']).any(|s| s.chars().count() > 1)
}

fn is_host_port(word: &str) -> bool {
    word.rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

// Only the part before a hyphen counts, so `non-gRPC` is capitalised and `gRPC-web` is not.
fn is_camel(word: &str) -> bool {
    let head = word.split('-').next().unwrap_or_default();
    (head.chars().zip(head.chars().skip(1))).any(|(a, b)| a.is_lowercase() && b.is_uppercase())
}

fn is_header_name(word: &str) -> bool {
    word.starts_with("x-")
        || word.contains('-')
            && apinata_core::header_names()
                .iter()
                .any(|name| name.eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod tests {
    use super::sentence_case;

    #[test]
    fn a_first_word_whose_case_matters_stays_as_written() {
        for text in [
            "http://127.0.0.1:1/token: could not connect: refused",
            "https://api.test: timed out",
            "ws://h: closed",
            "grpc://localhost:50051: unavailable",
            "localhost:8080: refused",
            "localhost: refused",
            "api.example.com: no such host",
            "api.example.com.",
            "git@example.com: Permission denied",
            "/home/me/a.yml: gone",
            "users/list.yml is not valid",
            "src/main has no files",
            "users/ is not empty",
            "a/b.json: gone",
            "./a.yml was not found",
            "c:\\shop\\a.yml: gone",
            "a.yml was not found",
            "encodeUrl: not supported",
            "encodeUrl is ignored",
            "gRPC requests are not run here",
            "max_redirects must be a number",
            "bru.runRequest failed",
            "x-trace is set twice",
            "content-type: not allowed here",
            "{{host}} is not defined",
            "{{baseUrl}}/users: not a URL",
            "\"shop\" already exists",
            "`shop` already exists",
        ] {
            assert_eq!(sentence_case(text), text);
        }
    }

    #[test]
    fn an_ordinary_first_word_is_capitalised() {
        for (text, want) in [
            ("could not connect", "Could not connect"),
            ("error: refused", "Error: refused"),
            ("cancelled", "Cancelled"),
            ("cancelled.", "Cancelled."),
            ("wait... then retry", "Wait... then retry"),
            ("file(s) are missing", "File(s) are missing"),
            ("can't read http://h.test", "Can't read http://h.test"),
            ("pre-request script failed", "Pre-request script failed"),
            ("non-ASCII text", "Non-ASCII text"),
            ("non-gRPC items", "Non-gRPC items"),
            ("i/o error", "I/o error"),
            ("e.g. a name", "E.g. a name"),
            ("host not allowed", "Host not allowed"),
            ("élan", "Élan"),
            ("Already", "Already"),
            ("", ""),
        ] {
            assert_eq!(sentence_case(text), want);
        }
    }
}
