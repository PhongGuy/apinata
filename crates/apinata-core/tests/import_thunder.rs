//! Thunder Client collection exports and git-sync collection files: the tree, bodies, auth,
//! variables, tests and what is dropped.

use apinata_core::import::{
    CollectionFormat, ImportNote, ImportedCollection, ImportedItem, ImportedRequest, NoteKind,
    parse_collection,
};
use apinata_core::{
    AuthSpec, BodySpec, MultipartField, OAuth2Flow, ParamKind, RequestKind, VarValue,
};
use serde_json::{Value, json};

fn parse(input: Value) -> ImportedCollection {
    let bytes = serde_json::to_vec(&input).expect("serialise");
    parse_collection(Some(CollectionFormat::Thunder), &bytes).expect("parses")
}

/// A version 1.2 export holding `folders`, `requests` and collection `settings`.
fn export(folders: Value, requests: Value, settings: Value) -> Value {
    json!({
        "clientName": "Thunder Client", "collectionName": "Shop", "collectionId": "c",
        "dateExported": "2025-03-02T10:15:30.000Z", "version": "1.2",
        "folders": folders, "requests": requests, "settings": settings, "ref": "x"
    })
}

/// A request with the members every real one has, plus `extra`.
fn request(id: &str, name: &str, container: &str, sort: f64, extra: Value) -> Value {
    let mut r = json!({
        "_id": id, "colId": "c", "containerId": container, "name": name,
        "url": "https://api.test/x", "method": "GET", "sortNum": sort,
        "created": "2025-03-01T09:05:00.000Z", "modified": "2025-03-01T09:05:00.000Z",
        "headers": []
    });
    for (k, v) in extra.as_object().expect("object") {
        r[k] = v.clone();
    }
    r
}

/// The request `name` alone in an otherwise empty export.
fn single(extra: Value) -> (ImportedRequest, Vec<String>) {
    let c = parse(export(
        json!([]),
        json!([request("r", "r", "", 1.0, extra)]),
        json!({}),
    ));
    let all = notes(&c);
    match c.items.into_iter().next() {
        Some(ImportedItem::Request(r)) => (r.request, all),
        other => panic!("{other:?}"),
    }
}

/// Every note as `Kind source: detail`.
fn notes(c: &ImportedCollection) -> Vec<String> {
    fn walk(items: &[ImportedItem], out: &mut Vec<String>) {
        for item in items {
            match item {
                ImportedItem::Folder(f) => {
                    out.extend(f.notes.iter().map(line));
                    walk(&f.items, out);
                }
                ImportedItem::Request(r) => out.extend(r.notes.iter().map(line)),
                _ => unreachable!(),
            }
        }
    }
    fn line(n: &ImportNote) -> String {
        format!("{:?} {}: {}", n.kind, n.source, n.detail)
    }
    let mut out: Vec<String> = c.notes.iter().chain(&c.unwritten).map(line).collect();
    walk(&c.items, &mut out);
    out
}

fn has(notes: &[String], kind: NoteKind, source: &str, words: &str) -> bool {
    let start = format!("{kind:?} {source}: ");
    notes
        .iter()
        .any(|n| n.starts_with(&start) && n.contains(words))
}

/// The tree as indented names, folders marked with `/`.
fn outline(items: &[ImportedItem], depth: usize, out: &mut String) {
    for item in items {
        match item {
            ImportedItem::Folder(f) => {
                out.push_str(&format!("{}{}/\n", "  ".repeat(depth), f.name));
                outline(&f.items, depth + 1, out);
            }
            ImportedItem::Request(r) => {
                out.push_str(&format!("{}{}\n", "  ".repeat(depth), r.name))
            }
            _ => unreachable!(),
        }
    }
}

fn find<'a>(items: &'a [ImportedItem], name: &str) -> Option<&'a ImportedRequest> {
    items.iter().find_map(|item| match item {
        ImportedItem::Folder(f) => find(&f.items, name),
        ImportedItem::Request(r) if r.name == name => Some(&r.request),
        _ => None,
    })
}

fn assertions(r: &ImportedRequest) -> Vec<String> {
    r.assertions
        .iter()
        .map(|a| match a.value() {
            Some(v) => format!("{} {} {v}", a.expression(), a.operator()),
            None => format!("{} {}", a.expression(), a.operator()),
        })
        .collect()
}

#[test]
fn folders_nest_by_container_and_sort_by_sort_number_folders_first() {
    let folders = json!([
        {"_id": "b", "name": "B", "containerId": "", "sortNum": 20000},
        {"_id": "a", "name": "A", "containerId": "", "sortNum": 10000},
        {"_id": "inner", "name": "Inner", "containerId": "a", "sortNum": 5},
        {"_id": "lost", "name": "Lost", "containerId": "gone", "sortNum": 1},
        {"_id": "x", "name": "X", "containerId": "y", "sortNum": 30000},
        {"_id": "y", "name": "Y", "containerId": "x", "sortNum": 40000},
        {"_id": "z", "name": "Z", "containerId": "x", "sortNum": 50000}
    ]);
    let requests = json!([
        request("r2", "second", "", 2.0, json!({})),
        request("r1", "first", "", 1.0, json!({})),
        request("r3", "deep", "inner", 1.0, json!({})),
        request("r4", "orphan", "nowhere", 0.5, json!({})),
        request("r5", "in a", "a", 7031.3, json!({}))
    ]);
    let c = parse(export(folders, requests, json!({})));
    assert_eq!(c.name, "Shop");
    let mut text = String::new();
    outline(&c.items, 0, &mut text);
    assert_eq!(
        text,
        "Lost/\nA/\n  Inner/\n    deep\n  in a\nB/\nX/\nY/\nZ/\norphan\nfirst\nsecond\n"
    );
    let n = notes(&c);
    assert!(
        has(&n, NoteKind::Converted, "X / containerId", "form a loop"),
        "{n:#?}"
    );
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "Z / containerId",
            "lead into a loop"
        ),
        "{n:#?}"
    );
    for source in [
        "Lost / containerId",
        "X / containerId",
        "Y / containerId",
        "Z / containerId",
    ] {
        assert!(
            has(&n, NoteKind::Converted, source, "collection root"),
            "{n:#?}"
        );
    }
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "orphan / containerId",
            "collection root"
        ),
        "{n:#?}"
    );
}

#[test]
fn a_git_sync_collection_file_reads_like_an_export() {
    let c = parse(json!({
        "_id": "c", "colName": "Auth", "created": "2023-07-14T02:55:20.471Z", "sortNum": 5000,
        "folders": [], "requests": [request("r", "login", "", 1.0, json!({}))]
    }));
    assert_eq!(c.name, "Auth");
    assert!(find(&c.items, "login").is_some());
    assert!(notes(&c).is_empty(), "{:#?}", notes(&c));
}

#[test]
fn urls_take_path_params_and_disabled_entries() {
    let (r, n) = single(json!({
        "url": "https://api.test/orders/{orderId}/items?dryRun=true",
        "headers": [
            {"name": "Accept", "value": "application/json"},
            {"name": "X-Debug", "value": "1", "isDisabled": true}
        ],
        "params": [
            {"name": "orderId", "value": "42", "isPath": true},
            {"name": "dryRun", "value": "true", "isPath": false},
            {"name": "page", "value": "2", "isPath": false, "isDisabled": true}
        ]
    }));
    assert_eq!(r.url, "https://api.test/orders/:orderId/items?dryRun=true");
    let params: Vec<_> = r
        .params
        .iter()
        .map(|p| (p.name.as_str(), p.value.as_str(), p.kind, p.enabled))
        .collect();
    assert_eq!(
        params,
        [
            ("orderId", "42", ParamKind::Path, true),
            ("dryRun", "true", ParamKind::Query, true),
            ("page", "2", ParamKind::Query, false)
        ]
    );
    assert_eq!(
        r.headers.iter().map(|h| h.enabled).collect::<Vec<_>>(),
        [true, false]
    );
    assert!(n.is_empty(), "{n:#?}");
    let (r, _) = single(json!({
        "url": "https://api.test/q",
        "params": [{"name": "a", "value": "1", "isPath": false}]
    }));
    assert_eq!(r.url, "https://api.test/q?a=1");
}

#[test]
fn system_variables_map_and_others_need_input() {
    let (r, n) = single(json!({
        "url": "https://api.test/{{#guid}}/{{ #email }}/{{#bool}}/{{#name}}/{{#dateISO}}/{{#date, 'X'}}",
        "headers": [
            {"name": "X", "value": "{{#string}}-{{token | urlDecode}}-{{#number, 1, 5}}"},
            {"name": "X-{{#guid}}", "value": "1"},
            {"name": "{{#string}}", "value": "2"}
        ],
        "body": {"type": "formencoded", "form": [{"name": "{{#bool}}", "value": "3"}]}
    }));
    assert_eq!(r.headers[1].name, "X-{{$guid}}");
    assert!(
        has(
            &n,
            NoteKind::NeedsInput,
            "r / headers[2].name",
            "{{#string}}"
        ),
        "{n:#?}"
    );
    match &r.body {
        BodySpec::FormUrlEncoded(f) => assert_eq!(f[0].name, "{{$randomBoolean}}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        r.url,
        "https://api.test/{{$guid}}/{{$randomEmail}}/{{$randomBoolean}}/{{$randomFullName}}/{{$isoTimestamp}}/{{$timestamp}}"
    );
    assert_eq!(
        r.headers[0].value,
        "{{#string}}-{{token | urlDecode}}-{{#number, 1, 5}}"
    );
    assert!(
        has(
            &n,
            NoteKind::NeedsInput,
            "r / headers[0].value",
            "{{#string}}"
        ),
        "{n:#?}"
    );
}

#[test]
fn bodies_map_by_type() {
    let body = |b: Value| single(json!({"method": "POST", "body": b}));
    let (r, _) = body(json!({"type": "json", "raw": ["{", "  \"a\": 1", "}", ""], "form": []}));
    assert_eq!(r.body, BodySpec::Json("{\n  \"a\": 1\n}\n".into()));
    let (r, _) = body(json!({"type": "xml", "raw": "<a/>", "form": []}));
    assert_eq!(r.body, BodySpec::Xml("<a/>".into()));
    let (r, _) = body(json!({"type": "text", "raw": "hi", "form": []}));
    assert_eq!(r.body, BodySpec::Text("hi".into()));
    let (r, _) = body(json!({"type": "formencoded", "raw": "", "form": [
        {"name": "a", "value": "1"}, {"name": "b", "value": "2", "isDisabled": true}
    ]}));
    match &r.body {
        BodySpec::FormUrlEncoded(f) => assert_eq!(
            f.iter()
                .map(|kv| (kv.name.as_str(), kv.value.as_str(), kv.enabled))
                .collect::<Vec<_>>(),
            [("a", "1", true), ("b", "2", false)]
        ),
        other => panic!("{other:?}"),
    }
    let (r, n) = body(json!({"type": "formdata", "raw": "",
        "form": [{"name": "caption", "value": "front"}],
        "files": [{"name": "picture", "value": "../assets/front.webp"}]}));
    assert_eq!(
        r.body,
        BodySpec::Multipart(vec![
            MultipartField::text("caption", "front"),
            MultipartField::files("picture", vec!["../assets/front.webp".into()]),
        ])
    );
    assert!(
        has(&n, NoteKind::NeedsInput, "r / body.files[0]", "path"),
        "{n:#?}"
    );
    let (r, _) = body(json!({"type": "graphql", "raw": "", "form": [],
        "graphql": {"query": "query { a }", "variables": "{ \"id\": 1 }"}}));
    assert_eq!(r.kind, RequestKind::Graphql);
    assert_eq!(
        r.body,
        BodySpec::Graphql {
            query: "query { a }".into(),
            variables: "{ \"id\": 1 }".into()
        }
    );
    let (r, n) = body(json!({"type": "binary", "raw": "", "form": [], "binary": "../a.zip"}));
    match &r.body {
        BodySpec::File(files) => {
            assert_eq!(
                (files[0].path.as_str(), files[0].selected),
                ("../a.zip", true)
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(
        has(&n, NoteKind::NeedsInput, "r / body.binary", "path"),
        "{n:#?}"
    );
    let (r, _) = single(json!({}));
    assert_eq!(r.body, BodySpec::None);
}

#[test]
fn auth_maps_by_type_and_absent_auth_inherits() {
    let auth = |a: Value| single(json!({"auth": a}));
    assert_eq!(single(json!({})).0.auth, AuthSpec::Inherit);
    assert_eq!(auth(json!({"type": "none"})).0.auth, AuthSpec::None);
    assert_eq!(
        auth(json!({"type": "basic", "basic": {"username": "u", "password": "p"}}))
            .0
            .auth,
        AuthSpec::Basic {
            username: "u".into(),
            password: "p".into()
        }
    );
    assert_eq!(
        auth(json!({"type": "bearer", "bearer": "{{token}}"}))
            .0
            .auth,
        AuthSpec::Bearer {
            token: "{{token}}".into()
        }
    );
    let (r, n) = auth(json!({"type": "bearer", "bearer": "t", "bearerPrefix": "Sanctum"}));
    assert_eq!(r.auth, AuthSpec::None);
    assert_eq!(
        (r.headers[0].name.as_str(), r.headers[0].value.as_str()),
        ("Authorization", "Sanctum t")
    );
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "r / auth.bearerPrefix",
            "Authorization"
        ),
        "{n:#?}"
    );
    let (r, n) = auth(json!({"type": "ntlm", "ntlm": {
        "username": "u", "password": "p", "domain": "d", "workstation": "w"}}));
    assert_eq!(
        r.auth,
        AuthSpec::Ntlm {
            username: "u".into(),
            password: "p".into(),
            domain: "d".into()
        }
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / auth.ntlm.workstation", ""),
        "{n:#?}"
    );
    match auth(
        json!({"type": "aws", "aws": {"accessKeyId": "k", "secretKey": "s",
        "region": "eu-west-1", "service": "s3", "sessionToken": ""}}),
    )
    .0
    .auth
    {
        AuthSpec::AwsV4 {
            access_key_id,
            secret_access_key,
            region,
            service,
            ..
        } => assert_eq!(
            [access_key_id, secret_access_key, region, service],
            ["k", "s", "eu-west-1", "s3"]
        ),
        other => panic!("{other:?}"),
    }
    let (r, n) = auth(json!({"type": "oauth2", "oauth2": {
        "grantType": "authorization_code", "authUrl": "https://a/auth",
        "tokenUrl": "https://a/token", "clientId": "id", "clientSecret": "sec",
        "clientAuth": "in-header", "scope": "read", "callbackUrl": "https://cb",
        "accessToken": "cached"}}));
    match r.auth {
        AuthSpec::OAuth2(o) => {
            assert_eq!(o.flow, OAuth2Flow::AuthorizationCode);
            assert_eq!(
                [
                    o.authorization_url,
                    o.access_token_url,
                    o.client_id,
                    o.client_secret,
                    o.scope,
                    o.callback_url
                ],
                [
                    "https://a/auth",
                    "https://a/token",
                    "id",
                    "sec",
                    "read",
                    "https://cb"
                ]
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(
        has(
            &n,
            NoteKind::Dropped,
            "r / auth.oauth2.accessToken",
            "token"
        ),
        "{n:#?}"
    );
    let (r, n) = auth(json!({"type": "kerberos"}));
    assert_eq!(r.auth, AuthSpec::None);
    assert!(
        has(&n, NoteKind::Converted, "r / auth", "kerberos"),
        "{n:#?}"
    );
}

#[test]
fn folder_and_collection_settings_carry_auth_headers_and_docs() {
    let folders = json!([{"_id": "f", "name": "admin", "containerId": "", "sortNum": 1,
        "settings": {"auth": {"type": "bearer", "bearer": "{{adminToken}}"},
                     "headers": [{"name": "X-Scope", "value": "admin"}]}}]);
    let settings = json!({
        "headers": [{"name": "Accept", "value": "application/json"}],
        "auth": {"type": "basic", "basic": {"username": "u", "password": "{{pw}}"}},
        "docs": ["# Shop", "API"],
        "envId": "env-1",
        "runOptions": {"delay": 0}
    });
    let c = parse(export(
        folders,
        json!([request("r", "r", "f", 1.0, json!({}))]),
        settings,
    ));
    assert_eq!(c.docs, "# Shop\nAPI");
    assert_eq!(c.headers[0].name, "Accept");
    assert!(matches!(c.auth, AuthSpec::Basic { .. }));
    match &c.items[0] {
        ImportedItem::Folder(f) => {
            assert_eq!(
                f.auth,
                AuthSpec::Bearer {
                    token: "{{adminToken}}".into()
                }
            );
            assert_eq!(f.headers[0].name, "X-Scope");
        }
        other => panic!("{other:?}"),
    }
    let n = notes(&c);
    assert!(
        has(&n, NoteKind::Dropped, "collection / settings.envId", ""),
        "{n:#?}"
    );
    assert!(
        has(
            &n,
            NoteKind::Dropped,
            "collection / settings.runOptions",
            ""
        ),
        "{n:#?}"
    );
    // A collection without auth sends none.
    let c = parse(export(json!([]), json!([]), json!({})));
    assert_eq!(c.auth, AuthSpec::None);
}

#[test]
fn a_base_url_becomes_a_variable_relative_urls_are_prefixed_with() {
    let requests = json!([
        request("a", "relative", "", 1.0, json!({"url": "/auth/login"})),
        request("b", "bare", "", 2.0, json!({"url": "login"})),
        request(
            "c",
            "absolute",
            "",
            3.0,
            json!({"url": "https://other.test/x"})
        ),
        request("d", "templated", "", 4.0, json!({"url": "{{host}}/x"})),
        request("e", "empty", "", 5.0, json!({"url": ""}))
    ]);
    let c = parse(export(
        json!([]),
        requests.clone(),
        json!({"options": {"baseUrl": "http://localhost:5000/api/"}}),
    ));
    assert_eq!(c.vars.len(), 1);
    assert_eq!(c.vars[0].name, "baseUrl");
    assert!(
        matches!(&c.vars[0].value, VarValue::Text(t) if t == "http://localhost:5000/api/"),
        "{:?}",
        c.vars[0].name
    );
    let urls: Vec<&str> = ["relative", "bare", "absolute", "templated", "empty"]
        .iter()
        .map(|n| find(&c.items, n).expect("request").url.as_str())
        .collect();
    assert_eq!(
        urls,
        [
            "{{baseUrl}}auth/login",
            "{{baseUrl}}login",
            "https://other.test/x",
            "{{host}}/x",
            "{{baseUrl}}"
        ]
    );
    assert!(has(
        &notes(&c),
        NoteKind::Converted,
        "collection / settings.options.baseUrl",
        "baseUrl"
    ));
    // A single variable is used as is; a taken name is renamed.
    let c = parse(export(
        json!([]),
        requests.clone(),
        json!({"options": {"baseUrl": "{{url}}"}}),
    ));
    assert!(c.vars.is_empty());
    assert_eq!(
        find(&c.items, "relative").expect("r").url,
        "{{url}}/auth/login"
    );
    let mut taken = requests;
    taken[0]["headers"] = json!([{"name": "X", "value": "{{baseUrl}}"}]);
    let c = parse(export(
        json!([]),
        taken,
        json!({"options": {"baseUrl": "http://h/"}}),
    ));
    assert_eq!(c.vars[0].name, "baseUrl_2");
    assert_eq!(
        find(&c.items, "relative").expect("r").url,
        "{{baseUrl_2}}auth/login"
    );
}

#[test]
fn tests_become_assertions() {
    let (r, n) = single(json!({"tests": [
        {"type": "res-code", "custom": "", "action": "equal", "value": "200"},
        {"type": "res-time", "custom": "", "action": "<=", "value": "500"},
        {"type": "json-query", "custom": "json.data[0].id", "action": "equal", "value": "abc"},
        {"type": "json-query", "custom": "json.items", "action": "count", "value": "3"},
        {"type": "json-query", "custom": "json.ok", "action": "equal", "value": "true"},
        {"type": "json-query", "custom": "json.id", "action": "istype", "value": "string"},
        {"type": "Content-Type", "custom": "", "action": "contains", "value": "json"},
        {"type": "res-body", "custom": "", "action": "isjson", "value": ""},
        {"type": "res-body", "custom": "", "action": "notcontains", "value": "error"},
        {"type": "res-time", "custom": "", "action": ">", "value": "1"},
        {"type": "json-query", "custom": "json.n", "action": "notequal", "value": "null"},
        {"type": "json-query", "custom": "json.items | filter(id>5)", "action": "count", "value": "1"},
        {"type": "res-cookie", "custom": "", "action": "equal", "value": "x"},
        {"type": "Content-Length", "custom": "", "action": "equal", "value": "348"},
        {"type": "res-body", "custom": "", "action": "contains", "value": "42"},
        {"type": "json-query", "custom": "json.code", "action": "notcontains", "value": "5"},
        {"type": "json-query", "custom": "json.code", "action": "equal", "value": "11"},
        {"type": "json-query", "custom": "json.q", "action": "equal", "value": "it's \"x\""}
    ]}));
    assert_eq!(
        assertions(&r),
        [
            "res.status eq 200",
            "res.responseTime lte 500",
            "res.body.data[0].id eq \"abc\"",
            "res.body.items length 3",
            "res.body.ok eq true",
            "res.body.id isString",
            "res.headers[\"content-type\"] contains \"json\"",
            "res.body isJson",
            "res.body notContains \"error\"",
            "res.responseTime gt 1",
            "res.body.n neq null",
            "res.headers[\"content-length\"] eq \"348\"",
            "res.body contains \"42\"",
            "res.body.code notContains \"5\"",
            "res.body.code eq 11",
            "res.body.q eq \"it's \"x\"\"",
        ]
    );
    assert!(
        has(&n, NoteKind::Converted, "r / tests[16]", "JSON string"),
        "{n:#?}"
    );
    for i in [0, 3, 4, 10, 13, 14, 15, 17] {
        let at = format!("r / tests[{i}]");
        assert!(
            !has(&n, NoteKind::Converted, &at, "JSON string"),
            "{i}: {n:#?}"
        );
    }
    assert!(
        has(
            &n,
            NoteKind::Dropped,
            "r / tests[11]",
            "json.items | filter(id>5)"
        ),
        "{n:#?}"
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / tests[12]", "res-cookie"),
        "{n:#?}"
    );
}

#[test]
fn set_env_var_rows_become_post_response_variables() {
    let (r, n) = single(json!({"tests": [
        {"type": "set-env-var", "custom": "json.data.token", "action": "setto", "value": "{{token}}"},
        {"type": "set-env-var", "custom": "header.X-Id", "action": "setto", "value": "{{id, local}}"},
        {"type": "json-query", "custom": "json.id", "action": "setto", "value": "{{lastId}}"},
        {"type": "set-env-var", "custom": "cookie.sid", "action": "setto", "value": "{{sid}}"},
        {"type": "set-env-var", "custom": "text", "action": "setto", "value": "{{all}}"}
    ]}));
    let vars: Vec<(&str, &str)> = r
        .post_response_vars
        .iter()
        .map(|v| (v.name(), v.expression()))
        .collect();
    assert_eq!(
        vars,
        [
            ("token", "res.body.data.token"),
            ("id", "res.headers[\"x-id\"]"),
            ("lastId", "res.body.id")
        ]
    );
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "r / tests[0]",
            "not the environment"
        ),
        "{n:#?}"
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / tests[3]", "cookie.sid"),
        "{n:#?}"
    );
    assert!(has(&n, NoteKind::Dropped, "r / tests[4]", "text"), "{n:#?}");
}

#[test]
fn collection_and_folder_tests_are_copied_onto_each_request_below() {
    let code = |v: &str| json!([{"type": "res-code", "custom": "", "action": "equal", "value": v}]);
    let folders = json!([{"_id": "f", "name": "F", "containerId": "", "sortNum": 1,
        "settings": {"tests": code("201")}}]);
    let requests = json!([
        request("a", "inside", "f", 1.0, json!({"tests": code("202")})),
        request("b", "outside", "", 2.0, json!({}))
    ]);
    let c = parse(export(folders, requests, json!({"tests": code("200")})));
    assert_eq!(
        assertions(find(&c.items, "inside").expect("r")),
        [
            "res.status eq 200",
            "res.status eq 201",
            "res.status eq 202"
        ]
    );
    assert_eq!(
        assertions(find(&c.items, "outside").expect("r")),
        ["res.status eq 200"]
    );
    let n = notes(&c);
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "collection / settings.tests",
            "each request"
        ),
        "{n:#?}"
    );
    assert!(
        has(
            &n,
            NoteKind::Converted,
            "F / settings.tests",
            "each request"
        ),
        "{n:#?}"
    );
}

#[test]
fn scripts_chaining_and_other_request_kinds_are_dropped() {
    let (_, n) = single(json!({
        "preReq": {"runRequests": [{"reqId": "x", "colId": "c", "triggerCondition": "run-always", "triggerValue": ""}],
                   "inlineScripts": [{"script": ["tc.setVar('a', 1);"]}]},
        "postReq": {"inlineScripts": [{"script": ["var json = tc.response.json;"]}]},
        "docs": "Some docs",
        "zzUnknown": 1
    }));
    assert!(
        has(&n, NoteKind::Dropped, "r / preReq.inlineScripts", "tc API"),
        "{n:#?}"
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / postReq.inlineScripts", "tc API"),
        "{n:#?}"
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / preReq.runRequests", ""),
        "{n:#?}"
    );
    assert!(
        has(&n, NoteKind::Dropped, "r / zzUnknown", "not imported"),
        "{n:#?}"
    );
    assert_eq!(single(json!({"docs": ["a", "b"]})).0.docs, "a\nb");
    let c = parse(export(
        json!([]),
        json!([
            request(
                "w",
                "socket",
                "",
                1.0,
                json!({"reqType": "ws", "url": "wss://x"})
            ),
            request("s", "events", "", 2.0, json!({"reqType": "sse"}))
        ]),
        json!({}),
    ));
    assert!(find(&c.items, "socket").is_none());
    assert!(find(&c.items, "events").is_some());
    assert!(
        has(&notes(&c), NoteKind::Skipped, "socket", "ws"),
        "{:#?}",
        notes(&c)
    );
}

#[test]
fn a_malformed_export_is_refused_and_an_unknown_version_noted() {
    let bad = br#"{"clientName":"Thunder Client","collectionName":"c","folders":{},"requests":[]}"#;
    let e = parse_collection(Some(CollectionFormat::Thunder), bad).unwrap_err();
    assert!(e.to_string().starts_with("Thunder Client: "), "{e}");
    let mut input = export(json!([]), json!([]), json!({}));
    input["version"] = json!("9.0");
    assert!(has(
        &notes(&parse(input)),
        NoteKind::Converted,
        "collection / version",
        "9.0"
    ));
}
