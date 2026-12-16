//! `apinata <folder>` and `apinata open <folder>`: find the desktop app that ships with this
//! command and start it, detached, on one collection folder.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use apinata_core::update::{Os, canonical, mac_bundle};

use crate::EXIT_USAGE;

/// The program to start and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchPlan {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
}

/// Why a folder was not opened.
#[derive(Debug)]
pub(crate) enum OpenError {
    ExtraArguments(usize),
    NoSuchFileOrCommand {
        arg: OsString,
        suggestion: Option<String>,
    },
    NotFound(PathBuf),
    NotAFolder(PathBuf),
    NoDisplay,
    AppNotFound(Vec<PathBuf>),
    Io(&'static str, std::io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Later words are counted, never quoted: they may hold a pasted secret.
            OpenError::ExtraArguments(more) => write!(
                f,
                "`apinata <FOLDER>` takes exactly one folder, got {more} more; see `apinata --help`"
            ),
            OpenError::NoSuchFileOrCommand { arg, suggestion } => {
                write!(f, "no such file or command '{}'", arg.to_string_lossy())?;
                match suggestion {
                    Some(name) => write!(f, "; did you mean '{name}'?"),
                    None => write!(f, "; see `apinata --help`"),
                }
            }
            OpenError::NotFound(path) => write!(f, "no such folder: {}", path.display()),
            OpenError::NotAFolder(path) => write!(
                f,
                "{} is not a folder; the app opens collection folders",
                path.display()
            ),
            OpenError::NoDisplay => write!(
                f,
                "no display to open the app on (neither WAYLAND_DISPLAY nor DISPLAY is set); \
                 run requests here with `apinata run <FOLDER>`"
            ),
            OpenError::AppNotFound(looked) => {
                write!(f, "cannot find the desktop app; looked for:")?;
                for place in looked {
                    write!(f, "\n  {}", place.display())?;
                }
                Ok(())
            }
            OpenError::Io(what, e) => write!(f, "{what}: {e}"),
        }
    }
}

/// Starts the app; tests record the plan instead.
pub(crate) trait Launcher {
    fn launch(&self, plan: &LaunchPlan) -> std::io::Result<()>;
}

/// Whether a Wayland or X11 display is named, given an environment lookup.
pub(crate) fn has_display(env: impl Fn(&str) -> Option<OsString>) -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| env(v).is_some_and(|s| !s.is_empty()))
}

/// The closest subcommand to a mistyped word, if any is close enough to be a typo.
pub(crate) fn suggest<'a>(
    word: &OsStr,
    names: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let word = word.to_string_lossy();
    names
        .into_iter()
        .map(|name| (edit_distance(&word, name), name))
        .filter(|&(d, name)| d <= 2 && d < name.len())
        .min_by_key(|&(d, _)| d)
        .map(|(_, name)| name.to_owned())
}

/// `arg` made absolute without resolving links, when it names a folder.
pub(crate) fn resolve_target(arg: &OsStr) -> Result<PathBuf, OpenError> {
    let Ok(abs) = std::path::absolute(arg) else {
        return Err(OpenError::NotFound(PathBuf::from(arg)));
    };
    match std::fs::metadata(&abs) {
        Ok(m) if m.is_dir() => Ok(abs),
        Ok(_) => Err(OpenError::NotAFolder(abs)),
        Err(_) => Err(OpenError::NotFound(abs)),
    }
}

/// How to start the app on `target`, given this command's canonical path `exe`.
pub(crate) fn plan_launch(
    exe: &Path,
    target: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    os: Os,
    is_exe: impl Fn(&Path) -> bool,
) -> Result<LaunchPlan, OpenError> {
    let plan = |program: PathBuf| LaunchPlan {
        program,
        args: vec![target.as_os_str().to_owned()],
    };
    // Inside a mounted AppImage the image itself is run, since the mount ends with this
    // process; APPIMAGE alone may be left over from a parent that was one.
    let set = |name| {
        env(name)
            .filter(|v| canonical(os, &v.to_string_lossy()))
            .map(PathBuf::from)
    };
    if let (Some(image), Some(dir)) = (set("APPIMAGE"), set("APPDIR"))
        && exe.starts_with(&dir)
    {
        return Ok(plan(image));
    }
    if os == Os::Macos
        && let Some(bundle) = mac_bundle(exe)
    {
        return Ok(LaunchPlan {
            program: PathBuf::from("/usr/bin/open"),
            args: vec![
                "-n".into(),
                "-a".into(),
                bundle.into_os_string(),
                "--args".into(),
                target.as_os_str().to_owned(),
            ],
        });
    }
    // Then the app beside this command, then PATH; only absolute PATH entries count, so the
    // working directory never supplies the binary.
    let app = if os == Os::Windows {
        "apinata-app.exe"
    } else {
        "apinata-app"
    };
    let path_dirs = env("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    let looked: Vec<PathBuf> = exe
        .parent()
        .into_iter()
        .map(Path::to_path_buf)
        .chain(path_dirs.into_iter().filter(|d| d.is_absolute()))
        .map(|dir| dir.join(app))
        .collect();
    match looked.iter().find(|p| is_exe(p)) {
        Some(found) => Ok(plan(found.clone())),
        None => Err(OpenError::AppNotFound(looked)),
    }
}

/// Refuses without a display on Linux, then plans and starts the app on `target`.
pub(crate) fn launch_on(
    target: &Path,
    exe: &Path,
    env: impl Fn(&str) -> Option<OsString>,
    os: Os,
    is_exe: impl Fn(&Path) -> bool,
    launcher: &dyn Launcher,
) -> Result<(), OpenError> {
    if os == Os::Linux && !has_display(&env) {
        return Err(OpenError::NoDisplay);
    }
    let plan = plan_launch(exe, target, env, os, is_exe)?;
    launcher
        .launch(&plan)
        .map_err(|e| OpenError::Io("cannot start the app", e))
}

/// Every subcommand name and alias, the words a typo is matched against.
fn subcommand_names() -> Vec<String> {
    let command = <crate::Cli as clap::CommandFactory>::command();
    command
        .get_subcommands()
        .flat_map(|sub| std::iter::once(sub.get_name()).chain(sub.get_all_aliases()))
        .map(str::to_owned)
        .collect()
}

/// `apinata open <folder>`.
pub(crate) fn run_open(path: &OsStr) -> ExitCode {
    report(resolve_target(path).and_then(|target| launch(&target)))
}

/// `apinata <folder>`: the words clap passed on, opened when the first is a folder.
pub(crate) fn run_external(words: &[OsString]) -> ExitCode {
    report(open_word(words))
}

// The first word opens when it is a folder; a missing one may be a mistyped subcommand, so the
// error says both. Extra words are refused only once the first is known to be a folder.
fn open_word(words: &[OsString]) -> Result<(), OpenError> {
    let [word, rest @ ..] = words else {
        return Err(OpenError::NotFound(PathBuf::new()));
    };
    let target = resolve_target(word).map_err(|e| match e {
        OpenError::NotFound(_) => OpenError::NoSuchFileOrCommand {
            arg: word.clone(),
            suggestion: suggest(word, subcommand_names().iter().map(String::as_str)),
        },
        other => other,
    })?;
    if !rest.is_empty() {
        return Err(OpenError::ExtraArguments(rest.len()));
    }
    launch(&target)
}

fn report(result: Result<(), OpenError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// The launcher that starts real processes.
struct SystemLauncher;

impl Launcher for SystemLauncher {
    // The app gets its own process group and no standard streams, so it outlives this
    // command and the terminal it ran in.
    fn launch(&self, plan: &LaunchPlan) -> std::io::Result<()> {
        let mut command = Command::new(&plan.program);
        command
            .args(&plan.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg(windows)]
        {
            const DETACHED_PROCESS: u32 = 0x8;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
            std::os::windows::process::CommandExt::creation_flags(
                &mut command,
                DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            );
        }
        command.spawn().map(drop)
    }
}

// Starts the real app from this command's real location. A system no release targets is
// laid out like Linux: a sibling binary or PATH, on an X11 or Wayland display.
fn launch(target: &Path) -> Result<(), OpenError> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| OpenError::Io("cannot find where apinata is installed", e))?;
    launch_on(
        target,
        &exe,
        |name| std::env::var_os(name),
        Os::current().unwrap_or(Os::Linux),
        is_executable,
        &SystemLauncher,
    )
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

// Levenshtein distance over characters, one row at a time.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(ca != cb))
                .min(above + 1)
                .min(row[j] + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;
    use std::cell::RefCell;
    use std::collections::HashMap;

    // An absolute path on the host, so the same tests hold on Windows and Unix.
    fn abs(rest: &str) -> PathBuf {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        rest.split('/').fold(PathBuf::from(root), |p, c| p.join(c))
    }

    fn env_of(pairs: &[(&str, OsString)]) -> impl Fn(&str) -> Option<OsString> + use<> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect();
        move |k| map.get(k).cloned()
    }

    fn path_var(dirs: &[PathBuf]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    fn exes(set: &[PathBuf]) -> impl Fn(&Path) -> bool + use<> {
        let set = set.to_vec();
        move |p| set.iter().any(|e| e == p)
    }

    fn target() -> PathBuf {
        abs("home/me/my-api")
    }

    fn program(exe: &Path, env: &[(&str, OsString)], os: Os, found: &[PathBuf]) -> PathBuf {
        plan_launch(exe, &target(), env_of(env), os, exes(found))
            .unwrap()
            .program
    }

    // AppImage paths are judged as Linux text, which a Windows host's `abs` is not.
    #[cfg(unix)]
    #[test]
    fn an_appimage_runs_itself_when_the_exe_is_under_appdir() {
        let exe = abs("tmp/.mount_x/usr/bin/apinata");
        let env = env_of(&[
            ("APPIMAGE", abs("apps/Apinata.AppImage").into()),
            ("APPDIR", abs("tmp/.mount_x").into()),
        ]);
        let sibling = abs("tmp/.mount_x/usr/bin/apinata-app");
        let plan = plan_launch(&exe, &target(), env, Os::Linux, exes(&[sibling])).unwrap();
        assert_eq!(
            plan,
            LaunchPlan {
                program: abs("apps/Apinata.AppImage"),
                args: vec![target().into()],
            }
        );
    }

    #[test]
    fn appdir_is_matched_by_whole_components() {
        // `/tmp/.mount_xy` starts with the string `/tmp/.mount_x` but is not inside it.
        let sibling = abs("tmp/.mount_xy/usr/bin/apinata-app");
        let env = [
            ("APPIMAGE", abs("apps/Apinata.AppImage").into()),
            ("APPDIR", abs("tmp/.mount_x").into()),
        ];
        let exe = abs("tmp/.mount_xy/usr/bin/apinata");
        assert_eq!(
            program(&exe, &env, Os::Linux, std::slice::from_ref(&sibling)),
            sibling
        );
    }

    #[test]
    fn a_relative_or_dotted_appimage_is_ignored() {
        let exe = abs("tmp/.mount_x/usr/bin/apinata");
        let sibling = abs("tmp/.mount_x/usr/bin/apinata-app");
        for image in [
            OsString::from("Apinata.AppImage"),
            abs("apps/../evil/Apinata.AppImage").into(),
        ] {
            let env = [("APPIMAGE", image), ("APPDIR", abs("tmp/.mount_x").into())];
            assert_eq!(
                program(&exe, &env, Os::Linux, std::slice::from_ref(&sibling)),
                sibling
            );
        }
    }

    #[test]
    fn a_stray_appimage_without_appdir_is_ignored() {
        let exe = abs("usr/bin/apinata");
        let sibling = abs("usr/bin/apinata-app");
        let env = [("APPIMAGE", abs("apps/Other.AppImage").into())];
        assert_eq!(
            program(&exe, &env, Os::Linux, std::slice::from_ref(&sibling)),
            sibling
        );
    }

    #[test]
    fn a_macos_bundle_opens_through_open_with_a_new_instance() {
        let exe = abs("Applications/Apinata.app/Contents/MacOS/apinata");
        let sibling = abs("Applications/Apinata.app/Contents/MacOS/apinata-app");
        let plan = plan_launch(&exe, &target(), env_of(&[]), Os::Macos, exes(&[sibling])).unwrap();
        assert_eq!(
            plan,
            LaunchPlan {
                program: PathBuf::from("/usr/bin/open"),
                args: vec![
                    "-n".into(),
                    "-a".into(),
                    abs("Applications/Apinata.app").into(),
                    "--args".into(),
                    target().into(),
                ],
            }
        );
    }

    #[test]
    fn a_macos_exe_outside_a_bundle_uses_its_sibling() {
        let exe = abs("opt/apinata/MacOS/apinata");
        let sibling = abs("opt/apinata/MacOS/apinata-app");
        assert_eq!(
            program(&exe, &[], Os::Macos, std::slice::from_ref(&sibling)),
            sibling
        );
    }

    #[test]
    fn a_sibling_app_comes_before_path() {
        let exe = abs("opt/apinata/apinata");
        let sibling = abs("opt/apinata/apinata-app");
        let on_path = abs("usr/bin/apinata-app");
        let env = env_of(&[("PATH", path_var(&[abs("usr/bin")]))]);
        let plan = plan_launch(
            &exe,
            &target(),
            env,
            Os::Linux,
            exes(&[on_path, sibling.clone()]),
        )
        .unwrap();
        assert_eq!(
            plan,
            LaunchPlan {
                program: sibling,
                args: vec![target().into()],
            }
        );
    }

    #[test]
    fn the_windows_sibling_is_the_exe() {
        let exe = abs("Apinata/apinata.exe");
        let sibling = abs("Apinata/apinata-app.exe");
        assert_eq!(
            program(&exe, &[], Os::Windows, std::slice::from_ref(&sibling)),
            sibling
        );
    }

    #[test]
    fn path_skips_empty_and_relative_entries() {
        let exe = abs("opt/cli/apinata");
        let found = abs("usr/local/bin/apinata-app");
        let path =
            std::env::join_paths([PathBuf::new(), PathBuf::from("bin"), abs("usr/local/bin")])
                .unwrap();
        // A relative `bin/apinata-app` or a bare `apinata-app` in the working directory never runs.
        let is_exe = exes(&[
            PathBuf::from("apinata-app"),
            PathBuf::from("bin/apinata-app"),
            found.clone(),
        ]);
        let plan = plan_launch(
            &exe,
            &target(),
            env_of(&[("PATH", path)]),
            Os::Linux,
            is_exe,
        )
        .unwrap();
        assert_eq!(plan.program, found);
    }

    #[test]
    fn windows_never_runs_a_batch_or_cmd_file_from_path() {
        let exe = abs("cli/apinata.exe");
        let dir = abs("tools");
        let is_exe = exes(&[dir.join("apinata-app.bat"), dir.join("apinata-app.cmd")]);
        let env = env_of(&[("PATH", path_var(std::slice::from_ref(&dir)))]);
        let Err(OpenError::AppNotFound(looked)) =
            plan_launch(&exe, &target(), env, Os::Windows, is_exe)
        else {
            panic!("a batch file was accepted");
        };
        assert_eq!(
            looked,
            vec![abs("cli/apinata-app.exe"), dir.join("apinata-app.exe")]
        );
    }

    #[test]
    fn not_finding_the_app_lists_every_place_looked() {
        let exe = abs("opt/cli/apinata");
        let env = env_of(&[("PATH", path_var(&[abs("usr/bin"), abs("bin")]))]);
        let err = plan_launch(&exe, &target(), env, Os::Linux, |_: &Path| false).unwrap_err();
        let OpenError::AppNotFound(looked) = &err else {
            panic!("unexpected {err:?}");
        };
        let places = [
            abs("opt/cli/apinata-app"),
            abs("usr/bin/apinata-app"),
            abs("bin/apinata-app"),
        ];
        assert_eq!(looked, &places);
        let message = err.to_string();
        for place in places {
            assert!(message.contains(&place.display().to_string()), "{message}");
        }
    }

    #[test]
    fn a_display_is_a_non_empty_wayland_or_x11_name() {
        assert!(has_display(env_of(&[(
            "WAYLAND_DISPLAY",
            "wayland-0".into()
        )])));
        assert!(has_display(env_of(&[("DISPLAY", ":0".into())])));
        assert!(!has_display(env_of(&[
            ("DISPLAY", "".into()),
            ("WAYLAND_DISPLAY", "".into())
        ])));
        assert!(!has_display(env_of(&[])));
    }

    #[derive(Default)]
    struct Recorder(RefCell<Vec<LaunchPlan>>);

    impl Launcher for Recorder {
        fn launch(&self, plan: &LaunchPlan) -> std::io::Result<()> {
            self.0.borrow_mut().push(plan.clone());
            Ok(())
        }
    }

    #[test]
    fn linux_without_a_display_refuses_and_starts_nothing() {
        let rec = Recorder::default();
        let exe = abs("usr/bin/apinata");
        let sibling = abs("usr/bin/apinata-app");
        let err = launch_on(
            &target(),
            &exe,
            env_of(&[]),
            Os::Linux,
            exes(&[sibling]),
            &rec,
        )
        .unwrap_err();
        assert!(matches!(err, OpenError::NoDisplay));
        assert!(err.to_string().contains("apinata run"), "{err}");
        assert!(rec.0.borrow().is_empty());
    }

    #[test]
    fn macos_needs_no_display_and_launches_the_plan() {
        let rec = Recorder::default();
        let exe = abs("opt/apinata/apinata");
        let sibling = abs("opt/apinata/apinata-app");
        launch_on(
            &target(),
            &exe,
            env_of(&[]),
            Os::Macos,
            exes(std::slice::from_ref(&sibling)),
            &rec,
        )
        .unwrap();
        assert_eq!(
            *rec.0.borrow(),
            vec![LaunchPlan {
                program: sibling,
                args: vec![target().into()],
            }]
        );
    }

    #[test]
    fn a_typo_suggests_the_nearest_subcommand() {
        let names = ["init", "check", "run", "update", "self-update", "open"];
        assert_eq!(suggest(OsStr::new("rnu"), names).as_deref(), Some("run"));
        assert_eq!(
            suggest(OsStr::new("self-updte"), names).as_deref(),
            Some("self-update")
        );
        assert_eq!(suggest(OsStr::new("./my-api"), names), None);
        assert_eq!(suggest(OsStr::new("xyz"), names), None);
    }

    #[test]
    fn the_suggestions_include_aliases() {
        let names = subcommand_names();
        assert!(names.iter().any(|n| n == "self-update"), "{names:?}");
        assert!(names.iter().any(|n| n == "sio"), "{names:?}");
    }

    #[test]
    fn a_missing_word_says_no_such_file_or_command_with_the_hint() {
        let message = OpenError::NoSuchFileOrCommand {
            arg: "rnu".into(),
            suggestion: Some("run".into()),
        }
        .to_string();
        assert!(
            message.contains("no such file or command 'rnu'"),
            "{message}"
        );
        assert!(message.contains("did you mean 'run'?"), "{message}");
    }

    #[test]
    fn extra_words_are_counted_and_never_quoted() {
        let message = OpenError::ExtraArguments(2).to_string();
        assert!(
            message.contains("exactly one folder, got 2 more"),
            "{message}"
        );
    }

    #[test]
    fn a_relative_folder_is_made_absolute_without_resolving_links() {
        let dir = tempfile::tempdir().unwrap();
        let resolved = resolve_target(dir.path().as_os_str()).unwrap();
        assert_eq!(resolved, std::path::absolute(dir.path()).unwrap());
        #[cfg(unix)]
        {
            let real = dir.path().join("real");
            std::fs::create_dir(&real).unwrap();
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(resolve_target(link.as_os_str()).unwrap(), link);
        }
    }

    #[test]
    fn a_file_is_not_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("get.yml");
        std::fs::write(&file, "info: {}\n").unwrap();
        let err = resolve_target(file.as_os_str()).unwrap_err();
        assert!(
            matches!(&err, OpenError::NotAFolder(p) if *p == file),
            "{err:?}"
        );
        assert!(err.to_string().contains("is not a folder"), "{err}");
    }

    #[test]
    fn a_missing_target_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone");
        assert!(
            matches!(resolve_target(missing.as_os_str()), Err(OpenError::NotFound(p)) if p == missing)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_folder_is_kept_byte_for_byte() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(OsStr::from_bytes(b"caf\xe9"));
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(resolve_target(folder.as_os_str()).unwrap(), folder);
        let plan = plan_launch(
            &abs("opt/apinata"),
            &folder,
            env_of(&[]),
            Os::Linux,
            exes(&[abs("opt/apinata-app")]),
        )
        .unwrap();
        assert_eq!(plan.args, vec![folder.into_os_string()]);
    }

    fn parse(args: &[&str]) -> crate::Command {
        crate::Cli::try_parse_from(std::iter::once("apinata").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn a_subcommand_wins_over_a_folder_of_the_same_name() {
        assert!(matches!(parse(&["run", "."]), crate::Command::Run(_)));
        assert!(matches!(parse(&["check"]), crate::Command::Check(_)));
    }

    #[test]
    fn a_dotted_path_and_open_reach_the_open_command() {
        let crate::Command::External(words) = parse(&["./run"]) else {
            panic!("./run is not an external word");
        };
        assert_eq!(words, vec![OsString::from("./run")]);
        let crate::Command::Open(args) = parse(&["open", "run"]) else {
            panic!("open run did not parse");
        };
        assert_eq!(args.path, OsString::from("run"));
    }
}
