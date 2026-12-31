//! What to do next about a failed git call, read from what git and ssh said.

/// The next step after a git call that failed for a reason the user can fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Advice {
    /// The server did not accept the user, or git had no way to ask who it is.
    SignIn,
    /// The server's host key is unknown to ssh, or not the one it knows.
    HostKey,
    /// The system did not let git write, replace or remove something on this computer.
    LocalFile,
}

impl Advice {
    /// The advice as one sentence, to show below git's own text, which names the file or host.
    pub fn text(self) -> &'static str {
        match self {
            Advice::SignIn => "Set up a credential helper or ssh-agent, then try again.",
            Advice::HostKey => "Connect once with ssh to accept the host key, then try again.",
            Advice::LocalFile => {
                "Make the folder writable or close the program that uses the file, then try again."
            }
        }
    }
}

/// How git starts a line about a file or folder of its own that it could not write or remove.
const LOCAL: [&str; 12] = [
    UNLINK,
    "unable to create file ",
    "unable to create symlink ",
    "unable to create temporary ",
    "unable to write file ",
    "cannot create directory at ",
    "cannot unlink ",
    "cannot rmdir ",
    "could not create work tree dir ",
    "could not create leading directories of ",
    NO_OBJECTS,
    "Unable to create ",
];

const UNLINK: &str = "unable to unlink ";

/// Git's text for an object folder without write access, the one line that gives no reason.
const NO_OBJECTS: &str = "insufficient permission for adding an object to repository database ";

/// The system's words for a missing permission or a file in use, on Linux, macOS and Windows.
const REFUSED: [&str; 6] = [
    ": Permission denied",
    ": Operation not permitted",
    ": Read-only file system",
    ": Device or resource busy",
    ": Resource busy",
    ": Resource device",
];

/// Git's own files, which it names in many different sentences, as they end the line's subject.
const OWN_FILES: [&str; 3] = [".lock'", "FETCH_HEAD'", "/.git"];

/// What git and ssh say when a sign-in fails, besides ssh's list of refused methods.
const SIGN_IN: [&str; 5] = [
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "terminal prompts disabled",
    "Permission denied, please try again",
];

/// The advice for a git call that failed with `stderr`, in the English that every call here
/// asks for; `None` when nothing in it names a cause the user can fix this way.
pub fn failure_advice(stderr: &str) -> Option<Advice> {
    // A file may be called anything, "Permission denied (publickey)" included, so lines about
    // files are judged first and never read as a refused sign-in.
    let mut rest = Vec::new();
    for line in stderr.split(['\n', '\r']) {
        match local_failure(line.trim_end()) {
            Some(true) => return Some(Advice::LocalFile),
            Some(false) => {}
            None => rest.push(line),
        }
    }
    let any = |found: fn(&str) -> bool| rest.iter().any(|line| found(line));
    if any(|line| SIGN_IN.iter().any(|sign| line.contains(sign)) || methods_refused(line)) {
        Some(Advice::SignIn)
    } else if any(|line| line.contains("Host key verification failed")) {
        Some(Advice::HostKey)
    } else {
        None
    }
}

/// Whether the system refused git the file that `line` is about; `None` when it is about no
/// file on this computer. The server's own disk speaks through `remote:`.
fn local_failure(line: &str) -> Option<bool> {
    if line.starts_with("remote:") {
        return None;
    }
    let said = said(line);
    let end = said.strip_suffix('.').unwrap_or(said);
    let subject = REFUSED.iter().find_map(|reason| end.strip_suffix(reason));
    if LOCAL.iter().any(|start| said.starts_with(start)) {
        // Windows calls removing a file that is mapped into memory an invalid argument; for a
        // file being created the same words mean a bad name.
        let mapped = said.starts_with(UNLINK) && end.ends_with(": Invalid argument");
        return Some(subject.is_some() || mapped || said.starts_with(NO_OBJECTS));
    }
    let own = subject.is_some_and(|subject| OWN_FILES.iter().any(|file| subject.ends_with(file)));
    own.then_some(true)
}

/// `line` after git's first `error:` or `fatal:`, which core's own words may precede.
fn said(line: &str) -> &str {
    let starts = ["error: ", "fatal: "];
    let first = starts
        .iter()
        .filter_map(|start| line.find(start).map(|at| at + start.len()))
        .min();
    first.map_or(line, |at| &line[at..])
}

/// Whether ssh names the methods the server refused: `Permission denied (publickey).` The
/// system's own reason has the same shape, `Permission denied (os error 13)`.
fn methods_refused(line: &str) -> bool {
    line.split("Permission denied (")
        .skip(1)
        .any(|rest| rest.contains(')') && !rest.starts_with("os error"))
}
