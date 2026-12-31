//! Which advice git's and ssh's own words get. The comment on each case names the command that
//! prints it, or the source line for what only a server, Windows or an older git gives.

use apinata_core::{Advice, failure_advice};

#[track_caller]
fn check(cases: &[&str], want: Option<Advice>) {
    let wrong: Vec<_> = cases
        .iter()
        .map(|stderr| (failure_advice(stderr), *stderr))
        .filter(|(got, _)| *got != want)
        .collect();
    assert!(wrong.is_empty(), "wanted {want:?}, got {wrong:#?}");
}

#[test]
fn a_local_file_or_folder_that_refuses_gets_the_file_advice() {
    check(
        &[
            // git merge --ff-only and git switch, in a folder without write access
            "error: unable to unlink old 'users/list users.yml': Permission denied",
            "error: unable to create file ro/n: Permission denied",
            "fatal: cannot create directory at 'ro/sub': Permission denied",
            // git switch, where a folder makes way for a file (entry.c)
            "fatal: cannot unlink 'ro/sub/n': Permission denied",
            "fatal: cannot rmdir 'ro/sub': Permission denied",
            "error: unable to create symlink ro/link: Permission denied",
            // git switch and git merge, with a .git folder without write access
            "fatal: Unable to create '/home/a/r/.git/index.lock': Permission denied",
            "fatal: update_ref failed for ref 'ORIG_HEAD': cannot lock ref 'ORIG_HEAD': Unable to \
             create '/home/a/r/.git/ORIG_HEAD.lock': Permission denied",
            // the same from an older git, which ends the line with a stop (lockfile.c)
            "fatal: Unable to create '/home/a/r/.git/index.lock': Permission denied.",
            // git fetch, with a .git folder or an object folder without write access
            "error: cannot open '.git/FETCH_HEAD': Permission denied",
            "error: unable to create temporary object directory in .git/objects: Permission denied\n\
             fatal: failed to start object transaction\nfatal: unpack-objects failed",
            // the same from an older git, which names the file without quotes
            "error: cannot open .git/FETCH_HEAD: Permission denied",
            // git switch, with a log of HEAD without write access
            "error: cannot update the ref 'HEAD': unable to append to '.git/logs/HEAD': Permission \
             denied\nfatal: unable to update HEAD",
            // git config, with a .git folder without write access
            "error: could not lock config file .git/config: Permission denied",
            // git status, with an index it may not open
            "fatal: .git/index: index file open failed: Permission denied",
            "error: insufficient permission for adding an object to repository database .git/objects",
            // git clone into a folder without write access: a new, a nested and an empty one
            "fatal: could not create work tree dir '/srv/x': Permission denied",
            "fatal: could not create leading directories of '/srv/a/b': Permission denied",
            "Cloning into '/srv/e'...\n/srv/e/.git: Permission denied",
            // git merge on a file with the immutable flag, and on a disk mounted read-only
            "error: unable to unlink old 'a.yml': Operation not permitted",
            "error: unable to unlink old 'a.yml': Read-only file system",
            "error: unable to create symlink ro/link: Read-only file system",
            // git merge over a mount point, in the words of Linux and macOS
            "error: unable to unlink old 'a.yml': Device or resource busy",
            "error: unable to unlink old 'a.yml': Resource busy",
        ],
        Some(Advice::LocalFile),
    );
}

#[test]
fn a_file_in_use_on_windows_gets_the_file_advice() {
    check(
        &[
            // git merge while a program has the file open (compat/mingw.c: sharing violation)
            "error: unable to unlink old 'a.yml': Permission denied\r\nUpdating e915a76..f1287e0\r\n",
            // the same, when git's last try was to remove it as a folder
            "error: unable to unlink old 'a.dll': Invalid argument",
            // the same on a locked drive
            "error: unable to unlink old 'a.yml': Resource device",
        ],
        Some(Advice::LocalFile),
    );
}

#[test]
fn a_refused_sign_in_gets_the_sign_in_advice() {
    check(
        &[
            // ssh (sshconnect2.c): no key accepted, a wrong password, an unknown method
            "git@example.com: Permission denied (publickey).\r\nfatal: Could not read from remote \
             repository.\n\nPlease make sure you have the correct access rights\nand the \
             repository exists.",
            "Permission denied (publickey,gssapi-keyex,gssapi-with-mic,password).",
            "Permission denied, please try again.",
            "Authentication failed.",
            // ssh with more keys in its agent than the server lets it try (auth.c, packet.c)
            "Received disconnect from 192.0.2.1 port 22:2: Too many authentication failures\r\n\
             Disconnected from 192.0.2.1 port 22",
            // ssh with a key file it may not read, then no other key
            "Load key \"/home/a/.ssh/id_ed25519\": Permission denied\r\n\
             git@example.com: Permission denied (publickey).",
            // git over https (http.c, prompt.c)
            "remote: Invalid username or password.\n\
             fatal: Authentication failed for 'https://example.com/a.git/'",
            "fatal: could not read Username for 'https://example.com': terminal prompts disabled",
            // git clone, where a server answers 401 to a wrong password with words of its own
            "remote: Host key verification failed.\n\
             fatal: Authentication failed for 'http://127.0.0.1:35833/a.git/'",
            // git with a lock file it could not remove (wrapper.c), then a refused sign-in
            "warning: unable to unlink '.git/index.lock': Permission denied\n\
             fatal: Authentication failed for 'https://example.com/a.git/'",
            "fatal: could not read Password for 'https://a@example.com': terminal prompts disabled",
            "fatal: could not read Username for 'https://example.com': No such device or address",
            "fatal: could not read Password for 'https://a@example.com': No such device or address",
        ],
        Some(Advice::SignIn),
    );
}

#[test]
fn an_unknown_host_key_gets_the_host_key_advice() {
    check(
        &[
            // ssh -o BatchMode=yes to a host it has not met
            "Host key verification failed.\r\nfatal: Could not read from remote repository.",
            "No ED25519 host key is known for example.com and you have requested strict checking.\
             \r\nHost key verification failed.\r\n",
        ],
        Some(Advice::HostKey),
    );
}

#[test]
fn a_changed_host_key_is_never_told_to_be_accepted() {
    check(
        &[
            // ssh -o BatchMode=yes to a host whose key is not the known one (sshconnect.c)
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n\
             @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n\
             @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\r\n\
             IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\r\n\
             Host key for example.com has changed and you have requested strict checking.\r\n\
             Host key verification failed.\r\nfatal: Could not read from remote repository.",
            // the same with StrictHostKeyChecking=no, which goes on to the sign-in
            "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n\
             git@example.com: Permission denied (publickey).",
            // plink -batch to a host whose key is not the cached one (ssh/common.c)
            "WARNING - POTENTIAL SECURITY BREACH!\r\nThe host key does not match the one Plink \
             has cached for\r\nthis server:\r\n  example.com (port 22)\r\nConnection abandoned.",
        ],
        Some(Advice::ChangedHostKey),
    );
}

#[test]
fn the_line_that_names_the_cause_counts_among_several() {
    // git merge --ff-only in a folder without write access, whole
    let merge = "error: unable to unlink old 'ro/f': Permission denied\n\
                 error: unable to create file ro/n: Permission denied\n\
                 fatal: cannot create directory at 'ro/sub': Permission denied\n\
                 Updating e915a76..f1287e0";
    // git switch, its progress ended with a carriage return and the cause in the middle
    let switch = "Updating files:  50% (1/2)\rerror: unable to create file a: Permission denied\n\
                  Updating files: 100% (2/2), done.";
    // the same merge as core quotes it, with the command in front
    let quoted =
        "git read-tree -m -u HEAD failed: error: unable to unlink old 'a': Permission denied";
    check(&[merge, switch, quoted], Some(Advice::LocalFile));
}

#[test]
fn a_file_name_that_reads_like_a_refused_sign_in_is_still_a_file() {
    // git merge, with names a team member chose
    check(
        &[
            "error: unable to unlink old 'Permission denied (publickey)': Permission denied",
            "error: unable to create file Host key verification failed.: Permission denied",
        ],
        Some(Advice::LocalFile),
    );
    check(
        &["error: unable to create file Permission denied (publickey).: No space left on device"],
        None,
    );
}

#[test]
fn a_full_disk_or_a_name_the_disk_refuses_gets_no_advice() {
    check(
        &[
            // git merge on a full disk and over the quota
            "error: unable to create file a.yml: No space left on device",
            "error: unable to write file a.yml: Disk quota exceeded",
            "fatal: cannot create directory at 'a': No space left on device",
            // git clone on a full disk
            "fatal: could not create work tree dir 'x': No space left on device",
            // git switch on Windows, for a name with a colon, and for one that is too long
            "error: unable to create file a:b.yml: Invalid argument",
            "error: unable to create file a.yml: Filename too long",
            // git switch on a disk or a Windows account that cannot make symbolic links
            "error: unable to create symlink link: Operation not permitted",
            "error: unable to create symlink link: Device or resource busy",
        ],
        None,
    );
}

#[test]
fn a_failure_with_another_cause_gets_no_advice() {
    check(
        &[
            "",
            "all fine",
            // git merge --ff-only on parted branches
            "fatal: Not possible to fast-forward, aborting.",
            // git clone of a missing repository
            "fatal: repository 'https://example.com/a.git/' not found",
            // git fetch with no server there
            "ssh: connect to host 127.0.0.1 port 1: Connection refused\n\
             fatal: Could not read from remote repository.",
            // git fetch with a firewall in the way
            "ssh: connect to host example.com port 22: Permission denied",
            // git with settings it may not read
            "fatal: unable to access '/home/a/.config/git/config': Permission denied",
            // git push, where the server's own disk refuses
            "remote: error: insufficient permission for adding an object to repository database \
             ./objects\nremote: fatal: failed to write object",
            "remote: fatal: Unable to create '/srv/a.git/x.lock': Permission denied",
            // git clone, where a server answers 403 with words of its own, also as core quotes it
            "remote: Permission denied (publickey).\nfatal: unable to access \
             'http://127.0.0.1:39707/a.git/': The requested URL returned error: 403",
            "remote: REMOTE HOST IDENTIFICATION HAS CHANGED\nremote: Authentication failed\n\
             fatal: the remote end hung up unexpectedly",
            "git fetch origin failed: remote: Host key verification failed.",
            // git with files it only warns about (wrapper.c), also as core quotes it
            "warning: unable to unlink '.git/index.lock': Permission denied",
            "warning: unable to rmdir 'Permission denied (publickey)': Directory not empty",
            "git switch two failed: warning: unable to unlink '.git/a.lock': Permission denied",
            // core, about a file it looks up itself
            "a.yml cannot be looked up: Permission denied (os error 13)",
        ],
        None,
    );
}

#[test]
fn each_advice_names_the_next_step() {
    let text = |advice: Advice| advice.text();
    assert_eq!(
        text(Advice::SignIn),
        "Set up a credential helper or ssh-agent, then try again."
    );
    assert_eq!(
        text(Advice::HostKey),
        "Connect once with ssh to accept the host key, then try again."
    );
    assert_eq!(
        text(Advice::ChangedHostKey),
        "The server's host key is not the one you accepted before. Ask whoever runs the server \
         whether it was changed before you connect again."
    );
    assert_eq!(
        text(Advice::LocalFile),
        "Make the folder writable or close the program that uses the file, then try again."
    );
}
