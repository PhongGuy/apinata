//! `save_example`: the last response `send_request` got for a request, scrubbed of every
//! secret known at send time, appended to the request file's examples. `add_example` appends
//! one written by hand, scrubbed the same way; `rename_example` and `delete_example` edit
//! saved ones by name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use apinata_core::export::{har, sent_exchange};
use apinata_core::{
    Collection, ExampleBodyKind, ExampleResponse, ItemPath, NamedSecret, RequestKind, Response,
    TreeError, VarContext, item_ops, mask_response_header, replace_secrets, request_secrets,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::markers;
use crate::send::{DEFAULT_BODY_BYTES, MAX_BODY_BYTES};
use crate::writes::{Failure, write_retrying};

/// What one completed send left to save: the response as received and the secrets the request
/// knew then, or why they could not be found.
pub(crate) struct LastSend {
    pub response: Response,
    pub secrets: Result<Vec<NamedSecret>, String>,
    /// When the send ended, which a HAR export dates the exchange by.
    pub ended: SystemTime,
}

/// The last completed send per request, shared by every clone of the server.
pub(crate) type LastSends = Arc<Mutex<HashMap<ItemPath, LastSend>>>;

/// `save_example`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveExampleArgs {
    /// Collection-relative path of the request, such as `users/get.yml`.
    pub path: String,
    /// The example's name; it must not be blank or taken by another example of the request.
    pub name: String,
    /// An optional description.
    pub description: Option<String>,
}

/// What `save_example` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct SavedExample {
    pub path: String,
    pub name: String,
    /// The example's position in the request's `examples`.
    pub index: usize,
    /// True when a binary body held a secret and was left out; the description says so.
    pub body_withheld: bool,
}

/// The scrubbed example for `args.path`'s last send, or why there is none to save.
pub(crate) fn prepare(
    sends: &LastSends,
    args: &SaveExampleArgs,
) -> Result<(ItemPath, ExampleResponse, String, bool), String> {
    let path =
        ItemPath::new(&args.path).ok_or_else(|| format!("invalid item path: {}", args.path))?;
    let sends = sends.lock().unwrap_or_else(|e| e.into_inner());
    let last = sends.get(&path).ok_or_else(|| {
        format!(
            "no response for {} this session; send the request first with send_request",
            args.path
        )
    })?;
    if !ExampleResponse::savable(&last.response) {
        return Err(format!(
            "the last response of {} was cut short or is 5 MiB or more, so it cannot be saved",
            args.path
        ));
    }
    let secrets = last.secrets.as_deref().map_err(|reason| {
        format!("could not check the response for secret values: {reason}; nothing was written")
    })?;
    let mut example = ExampleResponse::from_response(&last.response);
    let scrubbed = example.scrub(Some(secrets));
    let description = scrubbed.description(args.description.as_deref().unwrap_or("").trim());
    Ok((path, example, description, scrubbed.withheld))
}

/// Append `example` to the request at `path` under `name`, trimmed and checked by core,
/// refusing a blank name or one already taken. Returns the index and the name as saved.
pub(crate) fn save(
    c: &mut Collection,
    path: &ItemPath,
    name: &str,
    description: &str,
    example: &ExampleResponse,
) -> Result<(usize, String), String> {
    let name = new_name(c, path, name)?;
    let index = c
        .add_example(path, &name, description, example)
        .map_err(|e| e.to_string())?;
    Ok((index, name))
}

/// The name a new example of the request at `path` gets, trimmed, or why it cannot have it.
fn new_name(c: &Collection, path: &ItemPath, name: &str) -> Result<String, String> {
    c.new_example_name(path, name).map_err(|e| match e {
        TreeError::NotFound { .. } => format!("no HTTP request at {path}"),
        TreeError::InvalidName { .. } => BLANK_NAME.to_owned(),
        other => other.to_string(),
    })
}

const BLANK_NAME: &str = "the example name must not be blank";
/// How `add_example` ends a refusal of its own arguments.
const UNWRITTEN: &str = "nothing was written";
/// How a failed save ends: the file is replaced by a rename, the save's last step, so an I/O
/// error leaves its bytes as they were.
const UNCHANGED: &str = "the request file was not changed";

/// `add_example`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddExampleArgs {
    /// Collection-relative path of the request, such as `users/get.yml`; 4096 bytes at most.
    pub path: String,
    /// The example's name, 256 bytes at most; it must not be blank or taken by another
    /// example of the request.
    pub name: String,
    /// An optional description, 16 KiB at most.
    pub description: Option<String>,
    /// The HTTP status code, 100 to 599.
    pub status: u16,
    /// The status text, such as `OK`; one line, left out when absent or blank.
    pub status_text: Option<String>,
    /// The response headers in order, 100 at most.
    pub headers: Option<Vec<ExampleHeader>>,
    /// The body as text, under 2 MiB, saved as written; absent means no body.
    pub body: Option<String>,
    /// The environment whose secret values are looked for, its name 256 bytes at most; the
    /// server's default when absent.
    pub environment: Option<String>,
}

/// One header of a hand-written example.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExampleHeader {
    /// The header's name, 256 bytes at most.
    pub name: String,
    /// The header's value, 4096 bytes at most.
    pub value: String,
}

/// What `add_example` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct AddedExample {
    pub path: String,
    /// The name as saved, trimmed.
    pub name: String,
    /// The example's position in the request's `examples`.
    pub index: usize,
    /// How the body was saved: `json`, `xml`, `html` or `text`; absent without a body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_kind: Option<String>,
    /// The names, as given, of the headers whose value was masked or held a secret value.
    pub masked: Vec<String>,
    /// What the caller should know about the saved body.
    pub warnings: Vec<String>,
}

const NOT_JSON: &str = "the body is not valid JSON; it was saved as written";
const BODY_MASKED: &str =
    "a secret value in the body was replaced by its placeholder, which is what the mock serves";

/// The body size `add_example` refuses from: escaped as JSON, a larger body could pass the
/// transport's line limit, which drops the call without a reply.
pub(crate) const AUTHORED_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// The longest `name` `add_example` takes, in bytes, as for a header name.
pub(crate) const AUTHORED_NAME_LIMIT: usize = 256;
/// The longest `description` it takes, in bytes: with the body limit a whole call stays well
/// under the transport's line limit.
pub(crate) const AUTHORED_DESCRIPTION_LIMIT: usize = 16 * 1024;
/// The longest `path` it takes, in bytes: the usual limit on a file path.
pub(crate) const AUTHORED_PATH_LIMIT: usize = 4096;
/// The longest `environment` name it takes, in bytes, as for the example's own name.
pub(crate) const AUTHORED_ENVIRONMENT_LIMIT: usize = 256;

/// Refuse a body at or over `AUTHORED_BODY_LIMIT` and a path, environment name, name or
/// description over its limit, naming the size and never the text.
pub(crate) fn check_sizes(args: &AddExampleArgs) -> Result<(), String> {
    let path = args.path.len();
    if path > AUTHORED_PATH_LIMIT {
        return Err(format!(
            "the path is {path} bytes; add_example takes a path of at most 4096 bytes; nothing \
             was written"
        ));
    }
    let environment = args.environment.as_deref().map_or(0, str::len);
    if environment > AUTHORED_ENVIRONMENT_LIMIT {
        return Err(format!(
            "the environment is {environment} bytes; add_example takes an environment name of \
             at most 256 bytes; nothing was written"
        ));
    }
    if let Some(n) = args.body.as_deref().map(str::len)
        && n >= AUTHORED_BODY_LIMIT
    {
        return Err(format!(
            "the body is {n} bytes; add_example takes a body under 2 MiB; nothing was written"
        ));
    }
    let name = args.name.len();
    if name > AUTHORED_NAME_LIMIT {
        return Err(format!(
            "the name is {name} bytes; add_example takes a name of at most 256 bytes; nothing \
             was written"
        ));
    }
    let description = args.description.as_deref().map_or(0, str::len);
    if description > AUTHORED_DESCRIPTION_LIMIT {
        return Err(format!(
            "the description is {description} bytes; add_example takes a description of at \
             most 16 KiB; nothing was written"
        ));
    }
    Ok(())
}

/// Build the example `args` describes, scrub it and its name, description and status text of
/// every secret the request knows under `ctx`'s context and of each value in `derived`, and
/// append it. Values, the path and a blank name are checked before `ctx` runs and read no
/// secret; a taken name is refused after it, since the name is scrubbed first. No error quotes
/// a header value, the body or free text as given. The caller checks the sizes first.
pub(crate) fn add(
    c: &mut Collection,
    args: AddExampleArgs,
    derived: &[String],
    ctx: impl FnOnce(&Collection) -> Result<VarContext, String>,
) -> Result<AddedExample, String> {
    let given: Vec<(String, String)> = (args.headers.unwrap_or_default().into_iter())
        .map(|h| (h.name, h.value))
        .collect();
    // A cookie or credential header is saved masked whatever is sent, so only a marker that
    // would reach the file as sent is refused.
    for (i, (name, value)) in given.iter().enumerate() {
        let kept = |value: &str| mask_response_header(name, value);
        if markers::has_marker(name) {
            return Err(markers::refusal(&format!("headers[{i}].name")));
        }
        if markers::has_marker(value) && kept(value) != kept(&markers::without_markers(value)) {
            return Err(markers::refusal(&format!("headers[{i}].value")));
        }
    }
    let body = args.body.as_deref();
    let mut example =
        ExampleResponse::authored(args.status, args.status_text.as_deref(), &given, body)
            .map_err(|e| format!("{e}; nothing was written"))?;
    let path = ItemPath::new(&args.path)
        .ok_or_else(|| format!("invalid item path: {}; {UNWRITTEN}", args.path))?;
    // Only an HTTP request holds examples, so any other kind is refused before its secrets.
    let file = (c.request(&path).cloned())
        .filter(|r| r.kind() == RequestKind::Http)
        .ok_or_else(|| format!("no HTTP request at {path}; {UNWRITTEN}"))?;
    // Core's own check, so what counts as blank here is what the save would refuse.
    if let Err(TreeError::InvalidName { .. }) = c.new_example_name(&path, &args.name) {
        return Err(format!("{BLANK_NAME}; {UNWRITTEN}"));
    }
    let secrets = ctx(c)
        .and_then(|ctx| request_secrets(&file, &ctx, derived).map_err(|e| e.to_string()))
        .map_err(|reason| {
            format!("could not check for secret values: {reason}; nothing was written")
        })?;

    let kind = example.body.as_ref().map(|b| b.kind);
    let scrubbed = example.scrub(Some(&secrets));
    // The scrub covers header values and the body; the other free text is committed too.
    example.status_text = (example.status_text.as_deref()).map(|t| replace_secrets(t, &secrets));
    let name = replace_secrets(&args.name, &secrets);
    let description = replace_secrets(args.description.as_deref().unwrap_or("").trim(), &secrets);
    let description = scrubbed.description(&description);

    let mut warnings = Vec::new();
    let unparsed = |text: &str| serde_json::from_str::<serde::de::IgnoredAny>(text).is_err();
    if kind == Some(ExampleBodyKind::Json) && body.is_some_and(unparsed) {
        warnings.push(NOT_JSON.to_owned());
    }
    if example.body.as_ref().map(|b| b.data.as_str()) != body {
        warnings.push(BODY_MASKED.to_owned());
    }
    let masked = masked_names(&given, &example.headers);

    // The scrubbed name is the one saved, so it is the one that must be free.
    let name = new_name(c, &path, &name).map_err(|e| format!("{e}; {UNWRITTEN}"))?;
    let index = c
        .add_example(&path, &name, &description, &example)
        .map_err(|e| match e {
            TreeError::Io { .. } => format!("{e}; {UNCHANGED}"),
            // Anything else was refused before the save reached the file.
            other => format!("{other}; {UNWRITTEN}"),
        })?;
    Ok(AddedExample {
        path: args.path,
        name,
        index,
        body_kind: kind.map(|k| k.as_str().to_owned()),
        masked,
        warnings,
    })
}

// The scrub keeps the headers in order but drops Content-Length when it changed the body, so
// the two lists are walked together by name: a given header that is gone was dropped, not masked.
fn masked_names(given: &[(String, String)], saved: &[(String, String)]) -> Vec<String> {
    let mut saved = saved.iter().peekable();
    let mut masked = Vec::new();
    for (name, value) in given {
        if let Some((_, kept)) = saved.next_if(|(kept_name, _)| kept_name == name)
            && kept != value
        {
            masked.push(name.clone());
        }
    }
    masked
}

/// `rename_example`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameExampleArgs {
    /// Collection-relative path of the request, such as `users/get.yml`.
    pub path: String,
    /// The example's current name.
    pub example: String,
    /// The new name; it must not be blank or taken by another example of the request.
    pub name: String,
}

/// What `rename_example` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct RenamedExample {
    pub path: String,
    /// The name as saved, trimmed.
    pub name: String,
}

/// `delete_example`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteExampleArgs {
    /// Collection-relative path of the request, such as `users/get.yml`.
    pub path: String,
    /// The example's name.
    pub example: String,
}

/// What `delete_example` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct DeletedExample {
    pub path: String,
    /// The removed example's name.
    pub removed: String,
}

/// Rename the example through core, which refuses an unknown, taken or ambiguous name.
pub(crate) fn rename(
    c: &mut Collection,
    args: RenameExampleArgs,
) -> Result<RenamedExample, String> {
    let name = write_retrying(c, |c| {
        item_ops::rename_example(c, &args.path, &args.example, &args.name).map_err(Failure::item)
    })?;
    Ok(RenamedExample {
        path: args.path,
        name,
    })
}

/// Remove the example through core, which refuses an unknown or ambiguous name.
pub(crate) fn delete(
    c: &mut Collection,
    args: DeleteExampleArgs,
) -> Result<DeletedExample, String> {
    let removed = write_retrying(c, |c| {
        item_ops::delete_example(c, &args.path, &args.example).map_err(Failure::item)
    })?;
    Ok(DeletedExample {
        path: args.path,
        removed,
    })
}

/// `export_har`'s arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExportHarArgs {
    /// Collection-relative path of the request, such as `users/get.yml`.
    pub path: String,
    /// The most bytes of each body to return; 32 KiB when absent, 1 MiB at most. A binary
    /// response body gives its type and size only unless this is raised past 32 KiB.
    pub max_body_bytes: Option<u64>,
}

/// What `export_har` reports.
#[derive(Serialize, JsonSchema)]
pub(crate) struct ExportedHar {
    pub path: String,
    /// The HAR 1.2 document, one entry, as the app's export writes it.
    pub har: String,
}

/// `args.path`'s last send as HAR, written by core's one path for a sent exchange, or why
/// there is none to write.
pub(crate) fn export_har(sends: &LastSends, args: ExportHarArgs) -> Result<ExportedHar, String> {
    let path =
        ItemPath::new(&args.path).ok_or_else(|| format!("invalid item path: {}", args.path))?;
    let sends = sends.lock().unwrap_or_else(|e| e.into_inner());
    let last = sends.get(&path).ok_or_else(|| {
        format!(
            "no response for {} this session; send the request first with send_request",
            args.path
        )
    })?;
    let secrets = last.secrets.as_deref().map_err(|reason| {
        format!("could not check the exchange for secret values: {reason}; nothing was exported")
    })?;
    // The same budget as send_request: a cut follows redaction, so it leaves no partial secret.
    let asked = args.max_body_bytes;
    let max = asked.unwrap_or(DEFAULT_BODY_BYTES).min(MAX_BODY_BYTES);
    let keep_binary = asked.is_some_and(|n| n > DEFAULT_BODY_BYTES);
    let exchange = sent_exchange(&last.response, last.ended, secrets)
        .map_err(|e| format!("{e}; nothing was exported"))?
        .limited(usize::try_from(max).unwrap_or(usize::MAX), keep_binary);
    Ok(ExportedHar {
        path: args.path,
        har: har(&exchange),
    })
}

/// `scrub_example_userinfo`'s arguments.
#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScrubArgs {
    /// Save the scrubbed examples; without it the call only lists them.
    #[serde(default)]
    pub write: bool,
}

/// What `scrub_example_userinfo` found, or with `write` changed.
#[derive(Serialize, JsonSchema)]
pub(crate) struct ScrubbedUserinfo {
    /// Whether any request file was saved.
    pub written: bool,
    /// Each saved example whose URL held a username or password.
    pub changes: Vec<ScrubChange>,
}

/// One saved example whose URL held userinfo.
#[derive(Serialize, JsonSchema)]
pub(crate) struct ScrubChange {
    /// Collection-relative path of the request file.
    pub item: String,
    /// The example's name.
    pub example: String,
    /// The URL without its userinfo.
    pub url: String,
}

/// Scrub every saved example's URL userinfo through core, saving only with `write`.
pub(crate) fn scrub(c: &mut Collection, write: bool) -> Result<ScrubbedUserinfo, String> {
    let report = apinata_core::scrub_example_userinfo(c, write).map_err(|e| e.to_string())?;
    Ok(ScrubbedUserinfo {
        written: report.written(),
        changes: report
            .changes()
            .iter()
            .map(|ch| ScrubChange {
                item: ch.item().to_string(),
                example: ch.example().to_owned(),
                url: ch.url().to_owned(),
            })
            .collect(),
    })
}
