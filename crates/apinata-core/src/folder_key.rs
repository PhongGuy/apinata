//! The folder names a trust file is keyed by, read as text and never looked up on disk.

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

/// Whose path syntax a key is read by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rules {
    Unix,
    Windows,
}

impl Rules {
    /// The rules of the system this was built for.
    pub(crate) const HERE: Rules = if cfg!(windows) {
        Rules::Windows
    } else {
        Rules::Unix
    };
}

/// A key as it was found, and its normal form. Equality and order look only at the text it is
/// compared by.
#[derive(Debug, Clone)]
pub(crate) struct FolderKey {
    found: String,
    normal: String,
    compared: String,
}

impl FolderKey {
    /// Reads `text` by `rules`. A key whose text could name another folder once cleaned up is its
    /// own normal form.
    pub(crate) fn new(text: &str, rules: Rules) -> FolderKey {
        let forms = match rules {
            Rules::Unix => unix_normal(text).map(|normal| (normal.clone(), normal)),
            Rules::Windows => windows_forms(text),
        };
        let (normal, compared) = forms.unwrap_or_else(|| (text.to_owned(), text.to_owned()));
        FolderKey {
            found: text.to_owned(),
            normal,
            compared,
        }
    }

    /// The text for the file: as found, until [`FolderKey::into_normal`].
    pub(crate) fn as_str(&self) -> &str {
        &self.found
    }

    #[cfg(test)]
    pub(crate) fn normal(&self) -> &str {
        &self.normal
    }

    /// The same key, with its normal form as the text for the file.
    pub(crate) fn into_normal(self) -> FolderKey {
        FolderKey {
            found: self.normal.clone(),
            ..self
        }
    }
}

impl PartialEq for FolderKey {
    fn eq(&self, other: &FolderKey) -> bool {
        self.compared == other.compared
    }
}

impl Eq for FolderKey {}

impl PartialOrd for FolderKey {
    fn partial_cmp(&self, other: &FolderKey) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FolderKey {
    fn cmp(&self, other: &FolderKey) -> Ordering {
        self.compared.cmp(&other.compared)
    }
}

/// The normal form of an absolute Unix path without a `..` part.
fn unix_normal(text: &str) -> Option<String> {
    let parts: Vec<&str> = text.strip_prefix('/')?.split('/').collect();
    if parts.contains(&"..") {
        return None;
    }
    Some(format!("/{}", named(&parts).join("/")))
}

/// The normal form of an absolute Windows path and the text it is compared by, or `None` for one
/// that stays as written.
fn windows_forms(text: &str) -> Option<(String, String)> {
    let is_slash = |b: u8| matches!(b, b'/' | b'\\');
    // Only after this exact prefix does Windows take names literally. No name can hold a `/` or
    // be `.`, so reading those as in a plain path ties no two real folders.
    let verbatim = text.starts_with(r"\\?\");
    let prefixed = match text.as_bytes() {
        &[a, b, b'?', c, ..] if [a, b, c].into_iter().all(is_slash) => Some(&text[4..]),
        _ => None,
    };
    let path = prefixed.unwrap_or(text);
    let (drive, rest) = match (path.as_bytes(), prefixed) {
        (&[letter, b':', c, ..], _) if letter.is_ascii_alphabetic() && is_slash(c) => {
            (Some(char::from(letter.to_ascii_uppercase())), &path[3..])
        }
        (&[b'u' | b'U', b'n' | b'N', b'c' | b'C', c, ..], Some(_)) if is_slash(c) => {
            (None, &path[4..])
        }
        (&[a, b, c, ..], None) if is_slash(a) && is_slash(b) && !is_slash(c) => (None, &path[2..]),
        _ => return None,
    };

    let parts: Vec<&str> = rest
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    // A plain name loses its trailing dots and spaces when Windows resolves it, so its verbatim
    // form would be another folder.
    let resolves_elsewhere =
        |part: &&str| *part == ".." || (!verbatim && *part != "." && part.ends_with(['.', ' ']));
    if parts.iter().any(resolves_elsewhere) {
        return None;
    }

    if let Some(drive) = drive {
        let normal = format!(r"\\?\{drive}:\{}", named(&parts).join(r"\"));
        return Some((normal.clone(), normal));
    }
    let [server, share, folders @ ..] = parts.as_slice() else {
        return None;
    };
    if *server == "." || *share == "." {
        return None;
    }
    let folders = named(folders).join(r"\");
    let normal = format!(r"\\?\UNC\{server}\{share}\{folders}");
    let compared = format!(
        r"\\?\UNC\{}\{}\{folders}",
        server.to_ascii_lowercase(),
        share.to_ascii_lowercase()
    );
    Some((normal, compared))
}

/// `parts` without the empty ones and the `.` ones, which name no folder of their own.
fn named<'a>(parts: &[&'a str]) -> Vec<&'a str> {
    let names = parts.iter().copied();
    names.filter(|part| !matches!(*part, "" | ".")).collect()
}

/// A JSON object's pairs in written order, two equal keys included. A JSON map keeps only the
/// last of those, which would let a `true` hide the `false` before it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pairs<T>(pub(crate) Vec<(String, T)>);

// By hand, since a derived one would ask for `T: Default`.
impl<T> Default for Pairs<T> {
    fn default() -> Pairs<T> {
        Pairs(Vec::new())
    }
}

impl<T: Serialize> Serialize for Pairs<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Pairs<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for InOrder<T> {
            type Value = Pairs<T>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<T>, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(Pairs(pairs))
            }
        }

        deserializer.deserialize_map(InOrder(PhantomData))
    }
}

/// The values of `pairs` by equal key, each group in written order. A lone key stays as found;
/// the key of a larger group is the normal form of its first spelling.
pub(crate) fn grouped<T>(pairs: Pairs<T>, rules: Rules) -> BTreeMap<FolderKey, Vec<T>> {
    let mut groups: BTreeMap<FolderKey, Vec<T>> = BTreeMap::new();
    for (key, value) in pairs.0 {
        // The map keeps the key it was first given, so the first spelling stays.
        groups
            .entry(FolderKey::new(&key, rules))
            .or_default()
            .push(value);
    }
    let merged = groups.into_iter().map(|(key, values)| {
        let key = if values.len() > 1 {
            key.into_normal()
        } else {
            key
        };
        (key, values)
    });
    merged.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unix(text: &str) -> FolderKey {
        FolderKey::new(text, Rules::Unix)
    }

    fn windows(text: &str) -> FolderKey {
        FolderKey::new(text, Rules::Windows)
    }

    #[test]
    fn unix_keys_lose_what_does_not_name_a_folder() {
        for (text, normal) in [
            ("/work/api", "/work/api"),
            ("/work/api/", "/work/api"),
            ("/work/api///", "/work/api"),
            ("/work/api/.", "/work/api"),
            ("/work/api/./", "/work/api"),
            ("/work//api", "/work/api"),
            ("//work/api", "/work/api"),
            ("/work/./api", "/work/api"),
            ("/", "/"),
            ("//", "/"),
            ("/.", "/"),
        ] {
            assert_eq!(unix(text).normal(), normal, "{text:?}");
            assert_eq!(unix(text).as_str(), text, "kept as found");
            assert_eq!(unix(text), unix(normal), "{text:?}");
        }
    }

    #[test]
    fn unix_keys_that_could_name_another_folder_stay_as_written() {
        for text in [
            "",
            ".",
            "work/api/",
            "./work",
            "/work/../api/",
            "/work/api/..",
            "C:/work/",
        ] {
            assert_eq!(unix(text).normal(), text);
        }
        for (one, other) in [
            ("/work/api", "/work/API"),
            ("/work/api", "/work/api."),
            ("/work/api", "/work/api "),
            ("/work/api", "/work/x/../api"),
            ("/work/api", "work/api"),
            ("/work/api", "/work\\api"),
            ("/work/caf\u{e9}", "/work/cafe\u{301}"),
        ] {
            assert_ne!(unix(one), unix(other));
        }
    }

    #[test]
    fn windows_keys_read_as_the_resolved_name() {
        for (text, normal) in [
            (r"\\?\C:\work\api", r"\\?\C:\work\api"),
            (r"C:\work\api", r"\\?\C:\work\api"),
            ("c:/work/api", r"\\?\C:\work\api"),
            ("c:/work//api/", r"\\?\C:\work\api"),
            (r"C:\work\.\api\.", r"\\?\C:\work\api"),
            ("\\\\?\\c:\\work\\api\\", r"\\?\C:\work\api"),
            ("//?/C:/work/api", r"\\?\C:\work\api"),
            (r"\\?/C:\work", r"\\?\C:\work"),
            ("C:\\", "\\\\?\\C:\\"),
            ("c:/", "\\\\?\\C:\\"),
            (r"\\server\share\api", r"\\?\UNC\server\share\api"),
            ("//server/share//api/", r"\\?\UNC\server\share\api"),
            (r"\\?\unc\server\share\api", r"\\?\UNC\server\share\api"),
            ("//?/UNC/server/share/api", r"\\?\UNC\server\share\api"),
            (r"\\Server\Share\Api", r"\\?\UNC\Server\Share\Api"),
            (r"\\?\UNC\server\share", "\\\\?\\UNC\\server\\share\\"),
            ("\\\\?\\UNC\\server\\share\\", "\\\\?\\UNC\\server\\share\\"),
            (r"\\server\share", "\\\\?\\UNC\\server\\share\\"),
            ("//server/share/", "\\\\?\\UNC\\server\\share\\"),
            (r"\\?\C:\.", "\\\\?\\C:\\"),
            (r"\\?\C:\work\api.", r"\\?\C:\work\api."),
            (r"\\?\C:\work\api ", r"\\?\C:\work\api "),
        ] {
            assert_eq!(windows(text).normal(), normal, "{text:?}");
            assert_eq!(windows(normal).normal(), normal, "a merged key stays");
            assert_eq!(windows(text).as_str(), text, "kept as found");
            assert_eq!(windows(text), windows(normal), "{text:?}");
        }
    }

    #[test]
    fn windows_keys_that_could_name_another_folder_stay_as_written() {
        for text in [
            r"C:\work\api.",
            r"C:\work\api ",
            r"C:\work.\api",
            "//?/C:/work/api.",
            r"C:\work\..\api",
            r"\\?\C:\work\..\api",
            "C:",
            r"C:work\api",
            r"\work\api",
            "work/api",
            ".",
            "",
            r" C:\work",
            r"\\server",
            r"\\server.\share\api",
            r"\\server\.\share\api",
            r"\\\server\share\api",
            r"\\.\C:\work",
            r"\\?\Volume{1}\work",
            "\u{e9}:/x",
            "//?/\u{e9}",
        ] {
            assert_eq!(windows(text).normal(), text);
        }
        for (one, other) in [
            (r"C:\work\api.", r"\\?\C:\work\api."),
            (r"C:\work\api.", r"\\?\C:\work\api"),
            (r"C:\work\api ", r"\\?\C:\work\api "),
            (r"C:\work\api ", r"\\?\C:\work\api"),
            (r"\\?\C:\work\api.", r"\\?\C:\work\api"),
            (r"\\?\C:\work\api", r"\\?\C:\work\API"),
            (r"\\?\C:\work\api", r"\\?\D:\work\api"),
        ] {
            assert_ne!(windows(one), windows(other));
        }
    }

    #[test]
    fn only_a_server_and_its_share_compare_ignoring_ascii_case() {
        let key = windows(r"\\server\share\api");
        assert_eq!(windows(r"\\SERVER\Share\api"), key);
        assert_ne!(windows(r"\\server\share\API"), key);
        assert_ne!(
            windows("\\\\s\u{e9}rver\\share\\api"),
            windows("\\\\s\u{c9}rver\\share\\api")
        );
    }

    #[test]
    fn equal_keys_share_a_group_and_a_lone_key_stays_as_found() {
        let text = r#"{"//Server/share/a/": 1, "C:/b": 2, "\\\\server\\SHARE\\a": 3, "C:/b": 4, "c:/lone/": 5}"#;
        let pairs: Pairs<u32> = serde_json::from_str(text).unwrap();
        let groups: Vec<(String, Vec<u32>)> = grouped(pairs, Rules::Windows)
            .into_iter()
            .map(|(key, values)| (key.as_str().to_owned(), values))
            .collect();
        assert_eq!(
            groups,
            [
                (r"\\?\C:\b".to_owned(), vec![2, 4]),
                ("c:/lone/".to_owned(), vec![5]),
                (r"\\?\UNC\Server\share\a".to_owned(), vec![1, 3]),
            ]
        );
    }
}
