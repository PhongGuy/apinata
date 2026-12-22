//! An undefined variable whose plain name some scope defines with a hidden character inside
//! says so: the hint names the scope and the code point, and never a value.

use crate::common::{ROOT, check_tree, request, write_tree};
use apinata_core::{
    CheckOptions, Collection, ContextOptions, GlobalEnvironments, IterationData, MemoryStore,
    RuntimeVars, SecretStore, UndefinedHint, VarContext, VarScope, resolve,
};
use std::sync::Arc;

/// The defined name: `to`, a zero-width space, `ken`. Every request asks for plain `token`.
const DEFINED: &str = "to\u{200b}ken";
const ITEM: &str = "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"https://x.test/{{token}}\"\n";

fn look_alike(scope: VarScope, environment: Option<&str>) -> UndefinedHint {
    UndefinedHint::LookAlikeDefined {
        scope,
        environment: environment.map(str::to_owned),
        code_point: '\u{200b}',
        more: 0,
    }
}

fn env_file(name: &str, variable: &str) -> String {
    format!("name: {name}\nvariables:\n  - name: \"{variable}\"\n    value: v\n")
}

/// The hint `r.yml` gets for `token`, in a collection that also holds `files`; `change` may
/// swap the context for one with more layers.
fn hint_with(
    item: &str,
    files: &[(&str, &str)],
    options: ContextOptions,
    change: impl FnOnce(VarContext) -> VarContext,
) -> Option<UndefinedHint> {
    let mut tree = vec![("r.yml", item)];
    if !files.iter().any(|(path, _)| *path == "opencollection.yml") {
        tree.push(("opencollection.yml", ROOT));
    }
    tree.extend_from_slice(files);
    let dir = write_tree(&tree);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = change(VarContext::new(&c, options).expect("context"));
    let e = resolve(request(&c, "r.yml"), &ctx).expect_err("undefined");
    e.hint().cloned()
}

fn hint(files: &[(&str, &str)], options: ContextOptions) -> Option<UndefinedHint> {
    hint_with(ITEM, files, options, |ctx| ctx)
}

#[test]
fn the_wording_names_the_scope_and_the_code_point_and_reads_alike_in_every_shell() {
    let tail = "a name that looks like token but holds hidden character U+200B; retype that name";
    let places = [
        (
            look_alike(VarScope::Environment, Some("dev")),
            "environment dev defines",
        ),
        (
            look_alike(VarScope::GlobalEnvironment, None),
            "the global environment defines",
        ),
        (
            look_alike(VarScope::Collection, None),
            "the collection's variables define",
        ),
        (
            look_alike(VarScope::Folder, None),
            "a folder's variables define",
        ),
        (
            look_alike(VarScope::Request, None),
            "the request's variables define",
        ),
        (
            look_alike(VarScope::IterationData, None),
            "the data file defines",
        ),
        (
            look_alike(VarScope::Runtime, None),
            "the runtime variables define",
        ),
        (
            look_alike(VarScope::ProcessEnv, None),
            "the collection's .env file defines",
        ),
    ];
    for (hint, place) in places {
        assert_eq!(hint.cli_text("token"), format!("{place} {tail}"));
        assert_eq!(hint.mcp_text("token"), format!("{place} {tail}"));
    }
    let three = UndefinedHint::LookAlikeDefined {
        scope: VarScope::Collection,
        environment: None,
        code_point: '\u{feff}',
        more: 2,
    };
    assert_eq!(
        three.cli_text("token"),
        "the collection's variables define a name that looks like token but holds hidden character U+FEFF and 2 more; retype that name"
    );
}

#[test]
fn the_selected_environment_defining_the_look_alike_is_named() {
    let files = [("environments/dev.yml", &*env_file("dev", DEFINED))];
    assert_eq!(
        hint(&files, ContextOptions::new().env("dev")),
        Some(look_alike(VarScope::Environment, Some("dev")))
    );
}

#[test]
fn another_environment_defining_the_look_alike_is_named() {
    let files = [
        ("environments/dev.yml", &*env_file("dev", "other")),
        ("environments/prod.yml", &*env_file("prod", DEFINED)),
    ];
    let prod = Some(look_alike(VarScope::Environment, Some("prod")));
    assert_eq!(hint(&files, ContextOptions::new().env("dev")), prod);
    assert_eq!(hint(&files, ContextOptions::new()), prod);
}

#[test]
fn the_collection_a_folder_and_the_request_are_each_named() {
    let root = format!("{ROOT}request:\n  variables:\n    - name: \"{DEFINED}\"\n      value: v\n");
    assert_eq!(
        hint(&[("opencollection.yml", &root)], ContextOptions::new()),
        Some(look_alike(VarScope::Collection, None))
    );
    let folder = format!(
        "info:\n  name: f\n  type: folder\nrequest:\n  variables:\n    - name: \"{DEFINED}\"\n      value: v\n"
    );
    let inside = [("f/folder.yml", &*folder), ("f/r.yml", ITEM)];
    let dir = write_tree(&[("opencollection.yml", ROOT), inside[0], inside[1]]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let e = resolve(request(&c, "f/r.yml"), &ctx).expect_err("undefined");
    assert_eq!(e.hint(), Some(&look_alike(VarScope::Folder, None)));
    let own = format!("{ITEM}runtime:\n  variables:\n    - name: \"{DEFINED}\"\n      value: v\n");
    assert_eq!(
        hint_with(&own, &[], ContextOptions::new(), |ctx| ctx),
        Some(look_alike(VarScope::Request, None))
    );
}

#[test]
fn a_global_environment_a_data_row_a_captured_value_and_the_env_file_are_each_named() {
    let dir = write_tree(&[("g/g.yml", &env_file("g", DEFINED))]);
    let globals = Arc::new(GlobalEnvironments::open(dir.path().join("g")).expect("globals"));
    assert_eq!(
        hint(&[], ContextOptions::new().global_env(globals, "g")),
        Some(look_alike(VarScope::GlobalEnvironment, None))
    );
    let data = IterationData::from_csv(&format!("{DEFINED}\nv\n")).expect("rows");
    assert_eq!(
        hint_with(ITEM, &[], ContextOptions::new(), |ctx| {
            ctx.for_iteration(Some(&data), 0, 1)
        }),
        Some(look_alike(VarScope::IterationData, None))
    );
    let captured = RuntimeVars::new();
    captured.set_text(DEFINED, "v");
    assert_eq!(
        hint(&[], ContextOptions::new().runtime_vars(captured)),
        Some(look_alike(VarScope::Runtime, None))
    );
    let item = ITEM.replace("{{token}}", "{{process.env.token}}");
    assert_eq!(
        hint_with(&item, &[], ContextOptions::new(), |ctx| {
            ctx.with_dotenv_overrides([(DEFINED, "v")])
        }),
        Some(look_alike(VarScope::ProcessEnv, None))
    );
}

#[test]
fn the_host_process_environment_is_never_searched() {
    let item = ITEM.replace("{{token}}", "{{process.env.token}}");
    let options = ContextOptions::new().process_env([(DEFINED, "v")]);
    assert_eq!(hint_with(&item, &[], options, |ctx| ctx), None);
}

#[test]
fn the_nearest_layer_is_named_and_the_rest_of_its_hidden_characters_are_counted() {
    let root = format!("{ROOT}request:\n  variables:\n    - name: \"{DEFINED}\"\n      value: v\n");
    let files = [
        ("opencollection.yml", &*root),
        (
            "environments/dev.yml",
            &*env_file("dev", "t\u{200b}o\u{feff}ken"),
        ),
        ("environments/prod.yml", &*env_file("prod", DEFINED)),
    ];
    assert_eq!(
        hint(&files, ContextOptions::new().env("dev")),
        Some(UndefinedHint::LookAlikeDefined {
            scope: VarScope::Environment,
            environment: Some("dev".into()),
            code_point: '\u{200b}',
            more: 1,
        })
    );
}

#[test]
fn a_hidden_character_in_the_placeholder_too_gets_the_placeholder_hint() {
    let files = [("environments/dev.yml", &*env_file("dev", DEFINED))];
    let item = ITEM.replace("{{token}}", "{{tok\u{200b}en}}");
    assert_eq!(
        hint_with(&item, &files, ContextOptions::new().env("dev"), |ctx| ctx),
        Some(UndefinedHint::HiddenCharacter {
            code_point: '\u{200b}',
            more: 0
        })
    );
}

#[test]
fn an_exact_definition_in_another_environment_wins() {
    let files = [
        ("environments/dev.yml", &*env_file("dev", DEFINED)),
        ("environments/prod.yml", &*env_file("prod", "token")),
    ];
    assert_eq!(
        hint(&files, ContextOptions::new().env("dev")),
        Some(UndefinedHint::DefinedElsewhere {
            environments: vec!["prod".into()]
        })
    );
}

#[test]
fn a_request_that_captures_the_plain_name_wins() {
    let capture = "runtime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.v\n      variable:\n        name: token\n";
    let login = ITEM.replace("{{token}}", "") + capture;
    let files = [
        ("environments/dev.yml", &*env_file("dev", DEFINED)),
        ("login.yml", &*login),
    ];
    assert_eq!(
        hint(&files, ContextOptions::new().env("dev")),
        Some(UndefinedHint::CapturedElsewhere {
            requests: vec!["login.yml".into()]
        })
    );
}

#[test]
fn a_secret_look_alike_is_named_without_its_stored_value() {
    let dev = format!("name: dev\nvariables:\n  - secret: true\n    name: \"{DEFINED}\"\n");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &dev),
        ("r.yml", ITEM),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let expected = look_alike(VarScope::Environment, Some("dev"));
    // Without a stored value the secret is still a defined name.
    let bare = VarContext::new(&c, ContextOptions::new().env("dev")).expect("context");
    let e = resolve(request(&c, "r.yml"), &bare).expect_err("undefined");
    assert_eq!(e.hint(), Some(&expected));
    let store = MemoryStore::new();
    store
        .set(&c.secret_key("dev", DEFINED), "s3cr3t-stored-value")
        .expect("set");
    let options = ContextOptions::new().env("dev").secrets(Arc::new(store));
    let ctx = VarContext::new(&c, options).expect("context");
    let e = resolve(request(&c, "r.yml"), &ctx).expect_err("undefined");
    assert_eq!(e.hint(), Some(&expected));
    for text in [e.cli_hint().expect("cli"), e.mcp_hint().expect("mcp")] {
        assert!(!text.contains("s3cr3t"), "{text}");
        assert!(text.starts_with("environment dev defines a name"), "{text}");
    }
    assert!(!format!("{e:?}").contains("s3cr3t"));
}

#[test]
fn an_emoji_name_joined_with_a_zero_width_joiner_is_no_look_alike() {
    let family = "\u{1f468}\u{200d}\u{1f469}";
    let files = [("environments/dev.yml", &*env_file("dev", family))];
    let item = ITEM.replace("{{token}}", "{{\u{1f468}\u{1f469}}}");
    assert_eq!(
        hint_with(&item, &files, ContextOptions::new().env("dev"), |ctx| ctx),
        Some(UndefinedHint::Undeclared)
    );
}

#[test]
fn a_look_alike_that_differs_by_more_than_hidden_characters_is_undeclared() {
    let files = [("environments/dev.yml", &*env_file("dev", "to\u{200b}kens"))];
    assert_eq!(
        hint(&files, ContextOptions::new().env("dev")),
        Some(UndefinedHint::Undeclared)
    );
}

#[test]
fn check_appends_the_look_alike_to_the_undefined_finding() {
    let files = [
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &*env_file("dev", DEFINED)),
        ("r.yml", ITEM),
    ];
    let (_dir, report) = check_tree(&files, &CheckOptions::default().env("dev"));
    let messages: Vec<&str> = report.findings().iter().map(|f| f.message()).collect();
    assert_eq!(
        messages,
        [
            "variable `token` is not defined; environment dev defines a name that looks like token but holds hidden character U+200B; retype that name"
        ]
    );
}

#[test]
fn check_words_the_look_alike_alike_in_every_environment_so_the_findings_collapse() {
    let root = format!("{ROOT}request:\n  variables:\n    - name: \"{DEFINED}\"\n      value: v\n");
    let both = [
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &*env_file("dev", DEFINED)),
        ("environments/prod.yml", &*env_file("prod", DEFINED)),
        ("r.yml", ITEM),
    ];
    let with_collection = [
        ("opencollection.yml", &*root),
        ("environments/dev.yml", &*env_file("dev", DEFINED)),
        ("environments/prod.yml", &*env_file("prod", "other")),
        ("r.yml", ITEM),
    ];
    let tail = "a name that looks like token but holds hidden character U+200B; retype that name";
    for (files, place) in [
        (&both, "environment dev defines"),
        (&with_collection, "the collection's variables define"),
    ] {
        let (_dir, report) = check_tree(files, &CheckOptions::default());
        let found: Vec<(&str, Option<&str>)> = (report.findings().iter())
            .map(|f| (f.message(), f.environment()))
            .collect();
        let message = format!("variable `token` is not defined; {place} {tail}");
        assert_eq!(found, [(message.as_str(), None)]);
    }
}
