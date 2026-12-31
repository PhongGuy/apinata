//! What to do next about a failed git call, read from what git and ssh said.

/// The next step after a git call that failed for a reason the user can fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Advice {
    /// The server did not accept the user, or git had no way to ask who it is.
    SignIn,
    /// The server's host key is unknown to ssh.
    HostKey,
    /// The server's host key is not the one ssh knows, which may mean that somebody else answers.
    ChangedHostKey,
    /// The system did not let git write, replace or remove something on this computer.
    LocalFile,
}

impl Advice {
    /// The advice as one sentence, to show below git's own text, which names the file or host.
    pub fn text(self) -> &'static str {
        match self {
            Advice::SignIn => "Set up a credential helper or ssh-agent, then try again.",
            Advice::HostKey => "Connect once with ssh to accept the host key, then try again.",
            Advice::ChangedHostKey => {
                "The server's host key is not the one you accepted before. Ask whoever runs the \
                 server whether it was changed before you connect again."
            }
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
    "unable to create temporary ",
    "unable to write file ",
    "cannot create directory at ",
    "cannot unlink ",
    "cannot rmdir ",
    "could not create work tree dir ",
    "could not create leading directories of ",
    "could not lock config file ",
    NO_OBJECTS,
    "Unable to create ",
];

const UNLINK: &str = "unable to unlink ";

const SYMLINK: &str = "unable to create symlink ";

/// Git's text for an object folder without write access, the one line that gives no reason.
const NO_OBJECTS: &str = "insufficient permission for adding an object to repository database ";

/// The system's words for a missing permission or a file in use, on Linux, macOS and Windows.
const REFUSED: [&str; 6] = [
    DENIED,
    READ_ONLY,
    ": Operation not permitted",
    ": Device or resource busy",
    ": Resource busy",
    ": Resource device",
];

const DENIED: &str = ": Permission denied";
const READ_ONLY: &str = ": Read-only file system";

/// How the text before the system's reason ends when it is about a file of git's own, which
/// git names in many different sentences.
const OWN_FILES: [&str; 5] = [
    ".lock'",
    "FETCH_HEAD'",
    "FETCH_HEAD",
    "/.git",
    "index file open failed",
];

/// What ssh and PuTTY's plink say when a server's key is not the one they know. Ssh may go on
/// to the sign-in after it.
const CHANGED_KEY: [&str; 2] = [
    "REMOTE HOST IDENTIFICATION HAS CHANGED",
    "The host key does not match the one ",
];

/// What git and ssh say when a sign-in fails, besides ssh's list of refused methods.
const SIGN_IN: [&str; 6] = [
    "Authentication failed",
    "could not read Username",
    "could not read Password",
    "terminal prompts disabled",
    "Permission denied, please try again",
    "Too many authentication failures",
];

/// The advice for a git call that failed with `stderr`, in the English that every call here
/// asks for; `None` when nothing in it names a cause the user can fix this way.
pub fn failure_advice(stderr: &str) -> Option<Advice> {
    // A file may be called anything, "Permission denied (publickey)" included, so lines about
    // files are judged first and never read as a refused sign-in.
    let mut rest = Vec::new();
    for said in stderr.split(['\n', '\r']).filter_map(said) {
        match local_failure(said) {
            Some(true) => return Some(Advice::LocalFile),
            Some(false) => {}
            None => rest.push(said),
        }
    }
    let any = |found: fn(&str) -> bool| rest.iter().any(|said| found(said));
    if any(|line| CHANGED_KEY.iter().any(|sign| line.contains(sign))) {
        Some(Advice::ChangedHostKey)
    } else if any(|line| SIGN_IN.iter().any(|sign| line.contains(sign)) || methods_refused(line)) {
        Some(Advice::SignIn)
    } else if any(|line| line.contains("Host key verification failed")) {
        Some(Advice::HostKey)
    } else {
        None
    }
}

/// `text` with `advice` on a line of its own below it, or `text` as it is without any.
pub fn advised(text: String, advice: Option<Advice>) -> String {
    match advice {
        Some(advice) => format!("{}\n{}", text.trim_end(), advice.text()),
        None => text,
    }
}

/// `line` after the first word that says who speaks and how, which core's own words may
/// precede; `None` for the server's words and for a warning, which never stopped git.
fn said(line: &str) -> Option<&str> {
    let first = ["error: ", "fatal: ", "remote: ", "warning: "]
        .into_iter()
        .filter_map(|word| line.find(word).map(|at| (at, word)))
        .min();
    match first {
        Some((_, "remote: " | "warning: ")) => None,
        Some((at, word)) => Some(line[at + word.len()..].trim_end()),
        None => Some(line.trim_end()),
    }
}

/// Whether the system refused git the file that `said` is about; `None` when it is about no
/// file on this computer.
fn local_failure(said: &str) -> Option<bool> {
    let end = said.strip_suffix('.').unwrap_or(said);
    if said.starts_with(SYMLINK) {
        // Any other reason, "Operation not permitted" too, is a disk or an account that cannot
        // have links at all.
        return Some(
            [DENIED, READ_ONLY]
                .iter()
                .any(|reason| end.ends_with(reason)),
        );
    }
    let subject = REFUSED.iter().find_map(|reason| end.strip_suffix(reason));
    if LOCAL.iter().any(|start| said.starts_with(start)) {
        // Git for Windows may call removing a file in use an invalid argument; for a file being
        // created the same words mean a bad name.
        let in_use = said.starts_with(UNLINK) && end.ends_with(": Invalid argument");
        return Some(subject.is_some() || in_use || said.starts_with(NO_OBJECTS));
    }
    let own = subject.is_some_and(|subject| {
        subject.contains("unable to append to '")
            || OWN_FILES.iter().any(|file| subject.ends_with(file))
    });
    own.then_some(true)
}

/// Whether ssh names the methods the server refused: `Permission denied (publickey).` The
/// system's own reason has the same shape, `Permission denied (os error 13)`.
fn methods_refused(line: &str) -> bool {
    line.split("Permission denied (")
        .skip(1)
        .any(|rest| rest.contains(')') && !rest.starts_with("os error"))
}
