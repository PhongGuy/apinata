# Apinata guide

The full reference for Apinata's collections, command line, mock server, desktop
app, importers, MCP server and releases. For what Apinata is, how to install it
and a quick start, see the [README](README.md).

## Contents

- [Working with collections](#working-with-collections)
  - [Creating a collection](#creating-a-collection)
  - [Naming the collection](#naming-the-collection)
  - [Git](#git)
  - [Search](#search)
  - [Check](#check)
  - [List](#list)
  - [Environments and secrets](#environments-and-secrets)
  - [Items and folders](#items-and-folders)
  - [Host overrides](#host-overrides)
  - [Unix sockets](#unix-sockets)
  - [Replace](#replace)
- [Command line](#command-line)
  - [Exit codes](#exit-codes)
  - [Opening the desktop app](#opening-the-desktop-app)
  - [Shell completions](#shell-completions)
  - [Running requests](#running-requests)
  - [Load testing](#load-testing)
  - [Variables and environments](#variables-and-environments)
  - [Contract checks](#contract-checks)
  - [Reports](#reports)
  - [Running in CI](#running-in-ci)
  - [Sending one request](#sending-one-request)
  - [WebSocket connections](#websocket-connections)
  - [Socket.IO connections](#socketio-connections)
  - [gRPC calls](#grpc-calls)
  - [gRPC hooks and checks](#grpc-hooks-and-checks)
  - [MCP requests](#mcp-requests)
  - [Code generation](#code-generation)
  - [GraphQL schema](#graphql-schema)
  - [GraphQL queries](#graphql-queries)
  - [OAuth 2.0 and scripts](#oauth-20-and-scripts)
  - [Packages and files in scripts](#packages-and-files-in-scripts)
  - [JWT Bearer auth](#jwt-bearer-auth)
  - [Hawk auth](#hawk-auth)
  - [Atlassian ASAP auth](#atlassian-asap-auth)
  - [Team servers](#team-servers)
  - [Timeouts, streams and body size](#timeouts-streams-and-body-size)
  - [Reading responses](#reading-responses)
- [Mock server](#mock-server)
- [Capturing traffic](#capturing-traffic)
- [Desktop app](#desktop-app)
  - [Recent notices](#recent-notices)
  - [Logs and diagnostic info](#logs-and-diagnostic-info)
  - [Team workspaces](#team-workspaces)
  - [When a team replaces its history](#when-a-team-replaces-its-history)
- [Importing and exporting](#importing-and-exporting)
- [Legacy .bru collections](#legacy-bru-collections)
- [MCP server](#mcp-server)
- [Updates](#updates)
- [Release files](#release-files)
  - [Container image](#container-image)
- [Building and packaging](#building-and-packaging)

## Working with collections

A collection is a directory of OpenCollection YAML: one file per request, a
`folder.yml` per folder, `environments/*.yml`, and `opencollection.yml` at the
root. It is meant to live in git next to your code.

Saving a file can change how a number in it is written: `1.10` becomes `1.1`,
and a decimal with more than about 17 digits loses the last ones.

Before a save replaces a file, Apinata reads the new text back and compares it
with what you have open. If they differ, nothing is written and the message names
the place: `not saved: the file would not read back correctly
(variables[3].value)`. In the app your edit stays open and unsaved.

### Creating a collection

`apinata init [DIR] [--name NAME] [--git]` creates an empty collection in
`DIR`, the working directory by default, and creates `DIR` when it is missing.
The name defaults to the directory's name. It writes the same
`opencollection.yml` the desktop app's New collection does, and fills only an
empty directory (see [Desktop app](#desktop-app)). A directory that already
holds `opencollection.yml` is refused.

`--git` also makes the new collection a git repository, as `apinata git init`
does below. It is off by default. When no repository can be made (the
directory is already inside one, or git is missing), the collection is still
created, the reason is printed, and the command exits 1.

```sh
apinata init ./my-api
apinata init --name "My API"
apinata init --git ./my-api
```

### Naming the collection

Every command that works on a collection takes it two ways, and they mean the
same: as a leading argument, or as `--collection <DIR>`. Without either, the
command uses the collection around the working directory. Naming two different
collections is a usage error (exit 3); naming the same one twice is fine. When
no collection is found, the error says which forms that command takes.

| Command | Positional form | Flag form |
| --- | --- | --- |
| `run`, `mock` | `<PATH>` (required) | `--collection <DIR>` |
| `check`, `mcp`, `git status`, `git init`, `git branches` | `[COLLECTION]` | `--collection <DIR>` |
| `export` | `<COLLECTION>` (required) | `--collection <DIR>` |
| `ls` | `[COLLECTION] [PATH]` | `--collection <DIR>` |
| `search` | `[COLLECTION] <QUERY>` | `--collection <DIR>` |
| `replace` | `[COLLECTION] <PATTERN> <REPLACEMENT>` | `--collection <DIR>` |
| `env`, `trust`, `git switch`, `git delete-branch`, `git commit`, `git pull`, `git push` | none | `--collection <DIR>` |

`env`, `trust`, `git switch`, `git delete-branch`, `git commit`, `git pull` and `git push` take
their own arguments first, so a leading collection would be ambiguous and only
the flag exists. In `ls`, one argument
is the folder to list, unless it is a directory holding
`opencollection.yml` that the working directory's collection has no folder of;
then it is the collection. Add a second argument, or use `--collection`, to
say which you mean.

### Git

`apinata git status` lists the collection's files changed since the last
commit, with the branch. `apinata git diff` shows one request file's changed
sections and a line diff against the last commit, with the path taken from
the working directory. Both only read git, and `--json` prints the same data
as JSON:

```sh
apinata git status ./my-api
cd my-api
apinata git diff users/get-user.yml
```

Without git, or outside a repository, both print a short note and exit 0 (see
the [exit codes](#exit-codes)). `apinata git clone` clones a repository into a
new folder, `apinata git branches` lists the remote branches and
`apinata git switch` checks one out. `apinata git pull` fetches and
fast-forwards the current branch, and `apinata git push` pushes it to its
upstream; neither merges, rebases or forces. If the history of a branch was
replaced, both can stop with exit code 3 and name
[the command to go on](#when-a-team-replaces-its-history). A pull that would
replace your own file stops with exit code 3: it names one that git ignores, and a
new one counts as an uncommitted change. A switch stops too and names both kinds.
An untracked folder that is a git repository of its own, and that git does not
ignore, stops neither, unless files or a submodule would be put into it. Then
nothing is changed, and the message says what to move. The same happens when
files would replace a submodule you still have and something of yours in it could be
lost; if that may be commits, the message says to push them first. A submodule of
this repository may come back to the copy it left there, unless git tracks files in the
folder or can't read the copy's commit.
If a switch can't write a file, for example because another program has it open, it
says so and exits with 0. The next pull, commit or switch writes the file first and
stops while that still fails. If a pull could not remove a file that your team
deleted, or a switch one that the other branch doesn't have, it also says so and exits
with 0; the next pull, commit or switch tries again and stops while the file is still
there.

A new branch with no upstream yet takes `--set-upstream <REMOTE>`, which
publishes it under its own name on that remote and tracks it from then on:

```sh
apinata git push --set-upstream origin --collection ./my-api
```

Publishing fetches from that remote first.

`apinata git delete-branch NAME` deletes a local branch. It refuses the branch
you are on, a branch checked out in another worktree, and a branch with commits
that are on no other branch; `--force` deletes that last kind anyway, as long as
the branch has not moved since the refusal. Refusals exit 1:

```sh
apinata git delete-branch old-topic --collection ./my-api
```

`apinata git commit -m <MESSAGE>` commits locally and prints the new short id
and subject (`--json` prints `{"short_id", "subject"}`). Name files or folders
relative to the working directory to stage them first, or pass `--all` for the
whole collection; with neither, it commits what is already staged. The
repository's git hooks run, and nothing is pushed.

A folder or `--all` is refused with exit 3 while a file in it has a conflict from
git, and nothing is staged. Resolve the file, then name it to say so. In the app,
Stage all in the Changes dialog stages the rest and says which files it left out;
tick a file's box once it is resolved. Stage all also leaves out a folder that
is a git repository of its own. Its row is marked "repository", and ticking the row
adds it. A submodule your branch moved past is left out too, and the dialog says when one
that you moved yourself may not include your team's last update of it.

A folder that is a git repository of its own, such as a submodule somebody
removed, is left out by a folder or `--all`, and a note names it. Name the folder
itself to add it, or better use `git submodule add`, so that others can fetch it.
If a tracked folder or submodule seems to have been moved there, for example
because you renamed a folder with a `.git` in it, a folder or `--all` that covers
both places is refused with exit 3. Nothing is staged then, and the message says
what to do.

A submodule that your branch moved past, for example because a teammate updated it,
is left out by a folder or `--all` too, and a note says how to get the branch's
version. One that you moved yourself is committed, and a note says so when your version
may not include your team's last update of it. If it isn't clear that you moved it, it
is left out: name it to commit it. Before you get the branch's version, copy the files in
the submodule that git ignores to a folder outside your collection's git repository, since
the command may replace them.

```sh
apinata git commit -m "Fix the users URL" users/get-user.yml
apinata git commit -m "Update everything" --all
```

`apinata git init` makes a collection that is in no repository a new one. The
branch is your `init.defaultBranch`, or `main` when that is unset, and nothing
is committed, so the first commit is yours. A `.env` line goes into the
collection's `.gitignore` first (an existing file keeps its line endings), so a
`.env` holding secrets never lands in that commit. A collection already inside a
repository, one with a `.git` of its own, or a machine without git is refused
with the reason, and nothing is written. In the app the same action is
Initialise git repository, in the collection's sidebar menu and the command
palette; it shows only where it can run, and the change markers and Show
changes appear once it has.

```sh
apinata git init ./my-api
```

The desktop app marks changed requests in
the sidebar and tabs, and lists the changes with their diffs in a Changes
dialog. Its Discard button, Delete, or Discard Changes in a file's right-click
menu throws away that file's changes after asking: a file in the last commit
goes back to it, a new file is removed, and your version goes to the system
trash. Undo on the notice that follows puts your version back. It is refused when the
file has changed since, or when its folder has become a symbolic link. When there is no
trash, or the file's staged version differs from the one on disk, the question
says the discard cannot be undone and no Undo is offered. A file with unsaved
edits or text still typed in a box of its tab, with edits held back, with a secret in
a request or settings that is not stored yet or with conflicts is left alone, and so
is a new or renamed file when there is no trash to keep it in. When the trash cannot
take a file, nothing is discarded.

### Search

`apinata search [collection] <text>` finds text in the collection's requests and its folder
and collection scripts, as lines of file, field and snippet, or with `--json` as data. It
lists at most 500 hits and says when more matched; `--limit N` and `--offset N` page
through them. Secret variable values are never searched.

### Check

`apinata check [collection]` looks for problems without sending anything or running a
script. It looks in the keychain only to see whether a secret has a value, and never
prints one; `--no-keychain` skips that, as it does for `run`. It reports a `{{name}}` that no scope defines, a
body file or client certificate that does not exist, a script that does not
parse, a file that failed to load, a request that cannot be built, and two
siblings that share a `seq`. Every environment is checked unless `--env NAME`
picks one. `--env-var KEY=VALUE` and `--global-env-var KEY=VALUE` (or a bare `KEY`, read
from the process environment) define names
the way `apinata run` does; the global environment is not read from disk, so
pass its names with `--global-env-var`. Secret values are replaced by a
placeholder and never printed. A script is only parsed, and the parse is
stricter than a run, so a script that runs today may still be reported.

```sh
apinata check
apinata check ./my-api --env dev
apinata check --json
```

Text output is one `severity: item [environment]: message` line per finding,
then a summary line; a clean collection prints only the summary. A request
that needs a run-time value (a prompt or a value set by a script) cannot be
fully resolved, and is counted in the summary rather than reported as an
error.

The exit codes are in the [table](#exit-codes). Warnings do not count as
errors.

`--json` prints a fixed document, whose `version` is `1`:

```json
{
  "version": 1,
  "summary": {
    "errors": 1,
    "warnings": 0,
    "items_checked": 3,
    "unresolved": [],
    "environments": ["dev"]
  },
  "findings": [
    {
      "item": "users/get.yml",
      "environment": null,
      "severity": "error",
      "kind": "undefined_variable",
      "message": "..."
    }
  ]
}
```

`item` is the path relative to the collection root with `/` separators, and
`environment` is `null` when the finding holds in every checked environment.
`severity` is `error` or `warning`. `kind` is one of `undefined_variable`,
`missing_file`, `script_syntax`, `unparsable_item`, `invalid_request`,
`duplicate_sequence` or `unclosed_placeholder` (a `{{name}` with no closing
`}}` in a request's url, headers, params, auth or body, which is sent as
literal text; the headers and auth of each `folder.yml` and of
`opencollection.yml` are scanned too, one finding per file and field).
`unresolved` lists the requests that could not be fully
resolved. Findings are sorted by item, kind, environment and message.

### List

`apinata ls [collection] [path]` prints the collection's folders and requests as a tree,
each request as its method, name and the path `apinata run` takes. `--tags`
adds the request tags and `--json` prints data. `--depth N` stops after N levels, and
`--limit N` with `--offset N` pages through a large folder. A folder whose name differs from
its directory shows both, and either one works in `path`. A file that fails to
load is listed last as `broken`, with the reason, and a folder whose `folder.yml`
fails shows the reason on its line; neither changes the exit code.

### Environments and secrets

A variable marked `secret: true` keeps no value in the file. The desktop app
stores secret values in the system keychain. `apinata run` and `apinata check` read
them from there, only when a secret needs a value; `--env-var` wins over a stored
value, and `--no-keychain` skips the keychain. `{{process.env.NAME}}` reads `NAME` from the shell environment,
with a `.env` file at the collection root on top; keep that `.env` out of git.

`apinata env ls` lists the environment names and `apinata env show <name>` lists one
environment's variables; a secret shows `<secret>` and never its value.
`apinata env set <name> KEY=VALUE` creates or changes a variable in an
environment file, and `apinata env unset <name> KEY` removes one; a second
identical `set` leaves the file byte for byte as it was. For a secret,
`apinata env set --secret <name> KEY` reads the value from stdin (one line) or a
hidden prompt, never the command line, stores it in the keychain and writes no
value to the file; `env unset --secret` removes a secret and its stored value.
`--no-keychain` skips the keychain, which makes a secret value impossible to store.

`apinata env new <name>` creates an empty environment, and `apinata env cp <name>`
copies one to `<name> copy`, with its stored secret values; a taken name gets a
suffix (`dev copy 2`) and the name used is printed (`--json` prints it as data).
`apinata env mv <from> <to>` renames an environment, moves its secret values and
re-points every environment that `extends` it; a name already taken is refused.
`apinata env rm <name>` deletes an environment and its secret values, and is
refused while another environment extends it, naming each one. With
`--no-keychain`, `cp`, `mv` and `rm` leave the stored values alone and say which.

`apinata env extends <name> <parent>` makes an environment inherit the variables of
another, and `apinata env extends <name> --clear` removes the parent. A parent that
is the environment itself, has no file, or leads back to it (`environment
inheritance cycle: a -> b -> a`) is refused with exit code 3 and nothing changes.
`env show` prints the parent as an `extends:` line, or an `extends` field with
`--json`.

`--global` makes `ls`, `show`, `set`, `unset`, `new`, `cp`, `mv`, `rm` and `extends` work on the
[global environments](#variables-and-environments) instead of a collection's, with the same
output, exit codes and secret handling; no collection is needed, and `--global` with
`--collection` is a usage error:

```sh
apinata env new shared --global
apinata env set shared host=api.example.com --global
```

`apinata env orphans <name>` lists stored secrets the environment's file no longer
marks secret (`--json` prints them as data), and
`apinata env forget <name> <VARIABLE>...` deletes them after a confirmation (`--all`
takes every one, `--yes` skips the question for scripts). This cannot be undone,
and another git branch may still use the values. With `--global` both work on a
global environment, and `--collection` is then refused. `apinata env orphans --all` looks across every environment and
marks stored secrets whose environment has no file, as after a deletion or a rename
outside the app. `--no-file` makes either action take such a name as stored, and
`--old-root <path>` does the same for a collection root that no longer exists, for
which the path must be given exactly as it was, resolved (`//`, a `.` and trailing
slashes are tidied, nothing else). Both ask first, and a removal under either warns that
the directory may only be elsewhere, for example on a drive that is not mounted. Neither
ever touches an environment that has a file, even one that failed to parse.
`apinata env orphans --old-roots` finds those paths for you: it needs no collection and
prints each root that no longer exists but still holds stored secrets, followed by the
`env orphans --all --old-root` command that lists them (`--json` prints the roots as
data). Values are never read, and a root it cannot be sure is gone is left out. A store
that cannot list every collection makes it fail rather than print nothing.

When a pull renames an environment or a secret variable, the stored value stays under the
old name, and `apinata git pull` says so with a hint.
`apinata env renames --since <REV>` lists each such secret from that commit to `HEAD`
as `dev / token → staging / token` with a status: `ready`, `ambiguous` (more than one new
name, or a guess; every candidate is listed) or `taken` (a different value is already
stored under the new name). Without `--since` it starts at `ORIG_HEAD`, which a pull sets
but a merge, rebase or reset also moves, so `--since` with the first id the pull printed is
the safe choice. `--move` moves every ready one: it writes the new name, reads it back and
only then deletes the old one, and lists the others as skipped, never overwriting a value.
`--pick dev/token=staging/api_token` (repeatable) settles an ambiguous one. A secret moved
here is no longer offered in the app, and the reverse. Values are never printed.

### Items and folders

`apinata item` edits the tree the way the sidebar does, naming items by their
collection-relative path (`users/get.yml`, `users`). `new <name>` creates a request
from the collection's presets (`--in <folder>`, `--kind`, `--method`, `--url`), `mkdir
<name>` creates a folder, `cp <path> <name>` copies a request, or a folder with
everything in it, beside itself, `rename <path> <name>` renames a request or folder
with its file, and `mv <path>` moves one `--into` a folder (`.` is the root) or
`--before` or `--after` a sibling, renumbering both places. The item lands where the list
shows it. Folders always list above requests, so a folder put beside a request goes last of
the folders, and a request put beside a folder goes first of the requests. A move to where
it already is writes nothing and says so, and a place beside an item of an unknown type or a
broken file is refused. `rm <path>` moves the item
to the system trash and fails, leaving it in place, when there is none or the trash cannot
take it, and `restore` puts back the newest item
`rm` (or the MCP `delete_item` tool) trashed in this collection, refusing when something
is at its path now. `restore --pruned` instead puts back every request the newest
`apinata import --update --prune` removed, and `--batch <ID>` picks an older prune by the id
a refusal lists; if any of them clashes with what is there now, nothing is restored.
`scrub-userinfo` lists the saved examples whose recorded URL holds a username or password
and, with `--write`, removes them from those URLs; the requests' own URLs stay as they are.
A name already taken in the folder
gets a number, as `Find 1.yml`, and so does a file name kept for settings, such as
`workspace.yml` in the root; of these, only a request called `folder` or `collection` and a root
folder with `environments` in its name are refused. Each prints the item's new path; `--format json` prints
it as data, with `changed` for a move. A request file that fails to load can still be renamed and removed:
`rename` renames only its file, since the name inside a file that does not parse
cannot be rewritten, and neither changes the `seq` of the requests beside it.

`rename-example <path> <example> <name>` renames a request's saved example, and
`rm-example <path> <example>` removes one, so `apinata mock` stops serving it. Both find
the example by its name and change nothing, exiting 3, when no example has it, when more
than one does (rename one in the app or edit the file first), or, for a rename, when
another example already has the new name. They print what changed; `--format json`
prints `path` with the new `name` or the `removed` one.

`folder <path>` changes what a folder (or the collection, with `.`) gives every request
below it: `--header NAME=VALUE` and `--var NAME=VALUE` set an entry (the first of that
name, enabling it, else a new one; a typed variable keeps its type), `--unset-header` and
`--unset-var` remove every entry of a name and fail when there is none,
`--enable-header`, `--disable-header`, `--enable-var` and `--disable-var` switch every entry
of a name on or off (after the sets, so `--header K=V --disable-header K` adds a disabled
header), one of `--auth none|inherit`, `--bearer`, `--basic USER:PASS`, `--digest
USER:PASS`, `--api-key NAME=VALUE` (`--api-key-in header|query`), or `--auth-json JSON` or
`--auth-json-file FILE` for any mode, OAuth 2.0 included, in the shape MCP's `read_folder`
shows, sets the auth, and `--docs` or `--docs-file`
(`-` for standard input) sets the docs, blank text removing them. A folder without
`folder.yml` gets one. It prints `updated` or `unchanged` with the file; `--format
json` prints `path`, `file` and `changed`. Values are written into the file as given, so
keep a secret in an environment (`apinata env set --secret`) and refer to it as
`{{name}}`.

`apinata item request <path>` edits one request the way MCP's `update_request` does, and
the file it writes is the same. `--name`, `--method` and `--url` set those fields (a new
URL derives the params again). The list flags work as in `item folder`: `--header`,
`--var`, `--query` (query params) and `--form` (form-urlencoded or multipart text fields)
take `NAME=VALUE`, each with `--unset-`, `--enable-` and `--disable-` forms, and
`--assert 'EXPR=OP VALUE'` with `--unset-assert`, `--enable-assert` and
`--disable-assert` edits assertions (WebSocket and Socket.IO requests have none, so
they refuse). `--path-param NAME=VALUE` sets a path param the URL
names. `--body-mode none|json|xml|text|sparql|form-urlencoded|multipart|file` switches
the body, `--body TEXT` or `--body-file FILE` (`-` for standard input) sets its text (a
GraphQL request's query, with `--graphql-variables`), `--form-file NAME=PATH` and
`--form-type NAME=TYPE` edit multipart files, and `--select-file PATH`, `--file-type
PATH=TYPE` and `--unset-file PATH` edit a file body. The auth flags, `--docs` and
`--docs-file` are `item folder`'s. `--timeout MS|unlimited|inherit`, `--encode-url`,
`--follow-redirects`, `--forward-auth` (each `true` or `false`) and `--max-redirects N`
change the settings, `--tag` and `--unset-tag` the tags, `--seq N` the position, and
`--sync-query url|params` settles a query that disagrees with the params. It prints
`updated` or `unchanged`; `--format json` prints `path` and `changed`. Values, `{{vars}}`
included, are written as given, with the same advice for secrets.

```sh
apinata item new Find --in users --method GET --url "{{baseUrl}}/users?q=1"
apinata item mv users/Find.yml --before users/get.yml
apinata item rm users/old.yml
apinata item rm-example users/get.yml "not found"
apinata item folder users --header X-Team=core --unset-var oldHost --bearer "{{token}}"
apinata item request users/Find.yml --method POST --body-mode json --body '{"q": "{{term}}"}'
```

### Host overrides

`apinata network hosts list` shows the collection's host overrides, which send a host
name to chosen addresses instead of its DNS answer, as `host -> address`. `set <host>
<address>` adds or replaces a row (`--disabled` keeps it unused) and `remove <host>`
deletes it. An address is an IP, optionally with a port, and several can be listed
separated by commas; a port counts only for a URL that names none. The name stays in
the URL and the `Host` header, and a send to an MCP agent is judged by the address it
is mapped to, so a mapping off loopback needs approval whatever the name is.

### Unix sockets

On Linux, macOS and other Unix systems, a request can go to a server listening on
a Unix socket. Write the socket path after `http://unix:`, then a colon and the
request path:

```text
http://unix:/var/run/docker.sock:/v1.47/containers/json?all=1
```

The request goes over that socket as if to `http://localhost`, and never
through a proxy. Special characters in the socket path, a colon among them, are
percent-encoded (`%3A`). The request path must start with `/`, the URL takes no
port, and HTTPS over a socket is not supported. A relative redirect stays on the
same socket; an absolute one goes where it points. On Windows a socket URL is
refused with an error, never sent to TCP `localhost`.

For an AI agent a socket is never local, whatever it serves: sending to one needs
approval, and it is trusted by its path, as `unix:/var/run/docker.sock` (see
[MCP server](#mcp-server)).

### Proxy and client certificates

`apinata network proxy show` prints the collection's proxy mode (`inherit`, `off` or
`custom`) and a custom proxy's fields. `proxy set` switches to a custom proxy with
`--protocol` (`http`, `https`, `socks4`, `socks5`), `--host`, `--port`, `--bypass`
(comma separated hosts) and `--username`; a flag left out keeps the value the file
already holds, and `--no-auth` drops the credentials. `proxy off` connects directly
and `proxy clear` goes back to the global setting; both keep the custom fields in the
file, as the app does.

`apinata network cert list` shows the client certificates as `domain -> kind files`.
`cert set <domain> --cert <file> --key <file>` (PEM) or `cert set <domain> --pfx <file>`
(PKCS#12) adds or replaces the domain's entry, `--disabled` keeps it unused, and
`cert remove <domain>` deletes it. A path inside the collection is stored relative to
it, and a relative path is read from the collection.

A domain that needs too much work to match against the URL, or whose pattern is longer
than 4096 characters (each `.` and `*` counts as two), fails the send with an error. The
request is never sent without the certificate.

A PEM entry takes a certificate file and a key that is plain or encrypted PKCS#8. A
PKCS#12 entry (`.pfx` or `.p12`) is opened with its passphrase, which resolves
`{{variables}}` like any other value; both the AES-256 bundles current OpenSSL writes
and the older RC2 and 3DES bundles of Windows and browser exports are read. A wrong
passphrase, a file that is not PKCS#12 and a bundle without a private key each fail
the send with an error naming the file, never the passphrase.

A proxy password or certificate passphrase is never taken as a plain flag value, so it
stays out of shell history. `--password` and `--passphrase` accept only a
`{{variable}}` reference. `--password-stdin` and `--passphrase-stdin` read the value
from one line of stdin, or a hidden prompt on a terminal, store it in the collection's
`.env` (as `APINATA_PROXY_PASSWORD` or `APINATA_CERT_PASSPHRASE_<n>`, adding `.env` to
`.gitignore` unless git ignores it already) and write a `{{process.env.NAME}}` reference
to the file. `apinata network move-secrets` does the same for literal secrets already in
the file. `show` and `list` print references as written and never a literal value.
These settings are CLI and app only: the MCP server cannot change them.

### Certificate checks and HTTP version

A request can set its own certificate check and HTTP version under `settings`, so one
self-signed dev server does not need the check turned off everywhere:

```yaml
settings:
  verifySsl: false
  httpVersion: auto
```

`verifySsl` is `true` (always check) or `false` (accept any certificate).
`httpVersion` takes the same values as `--http-version`: `1.1`, `auto` or
`2-prior-knowledge`. Without a key the request follows the default, which is the
Preferences choice in the app and HTTP/1.1 with checks on in the CLI. Only the YAML
boolean `false` turns the check off: any other value, the string `"false"` too, keeps
it on, and the send warns about it. An
unknown `httpVersion` falls back to the default with a warning too. An explicit
`--insecure` or `--http-version` on the command line overrides every request's own
setting.

In the app, the request's Settings tab has a Certificate check select (Default,
Verify, Don't verify) and an HTTP version select (Default, HTTP/1.1, Auto, HTTP/2
prior knowledge). The Default entry names the Preferences value it follows, and
choosing it removes the key from the file. While the request's own setting is Don't
verify, an unlocked mark before Send says so, and clicking it opens the Settings tab.
A hop made without a certificate check says so in the address card, on the `--verbose` `tls:` line and as
`"tls_unverified": true` on the request's row in the JSON report. In the app, each hop
made over TLS has a row in the response Timeline (`TLS 1.3`, or `TLS 1.3 · certificate
not verified`). A send with any unchecked hop shows Unverified with an open lock on its
status line, and an open lock alone on its row in the Previous runs list and in History
(its tooltip says Certificate not verified), also after a restart. The
cookie jar is shared: an unchecked send carries the jar's cookies for its host, Secure
ones too, and cookies it receives go out on later checked sends, as with `--insecure`.
Clear the host's cookies after testing against a network you do not trust. The OAuth 2.0 token request a request makes follows that request's own
setting; a folder's or the collection's Get token follows the default. A cached token
is shared by every request with the same OAuth 2.0 settings, whichever check fetched it.

Under the MCP server, a request's own `verifySsl: false` is honoured only for a
loopback or `localhost` host reached directly, since an agent can edit the file. A
host override that maps the name anywhere but loopback, or a proxy on the route, is
refused too. The send fails before it connects, and every redirect is checked again. Starting the server with
`--insecure` still turns the check off everywhere.

A pasted curl command's `-k` or `--insecure` imports as `verifySsl: false`, with a
note. Postman's `protocolProfileBehavior.strictSSL` and `protocolVersion` import into these
keys and export back: `http1` is HTTP/1.1, `auto` is Auto, and `http2` imports as Auto
with a note, since Postman negotiates it. HTTP/2 prior knowledge has no Postman
setting and exports with a note.

### Replace

`apinata replace [collection] <pattern> <replacement>` rewrites the matches in the same
fields and scripts, touching only the matched bytes of each file. `--dry-run` lists the
hits and writes nothing, `--regex` reads the pattern as a regular expression
(`$1` works in the replacement), `--case` matches letter case exactly, and
`--json` prints data. A changed script asks for trust again. A regular expression that
needs more work than the limit allows is an error, and no file is changed.

```sh
apinata replace --dry-run api.example.com api.staging.example.com
apinata replace api.example.com api.staging.example.com
```

## Command line

### Exit codes

Every command follows one convention. `0` is success. `1` means a result you
asked to judge failed (an assertion, a check finding). `2` means a request or
transport failure. `3` means a usage, input or setup error, including a
collection that does not open, an address that cannot be bound and an output
file that cannot be written. A failed write to standard output (a full disk,
`/dev/full`) also exits 3, with one `error:` line on stderr; a closed pipe, as
with `| head`, is not an error and exits 0 quietly. The one exception is
`update --check`, which exits 2 when an update is available. A dash means
the command never exits with that code.

| Command | 0 | 1 | 2 | 3 |
| --- | --- | --- | --- | --- |
| `run` | all passed | an assertion or test failed, a contract check failed, a reply matched `--fail-on-status`, or a gRPC call whose checks gave no verdict ended with a status other than OK | a request errored | usage error, a collection or file that failed to load, an OpenAPI description that could not be loaded, a report file could not be written, or no request matched |
| `send` | the request was sent and passed | a reply matched `--fail-on-status` | the request errored | usage error, an unusable URL or curl command, or a file that could not be written |
| `ws` | stopped by count, idle gap, time limit or a normal close | - | the handshake failed, a variable did not resolve, a message was not sent, or the connection closed abnormally or dropped | usage or collection error, not a WebSocket request, or an unknown `--message` title |
| `socketio` | stopped by count, idle gap, time limit or a normal disconnect | - | the handshake or namespace connect failed, a variable or emit did not resolve, an ack timed out or went unanswered, or the connection closed abnormally, dropped or missed pings | usage or collection error, not a Socket.IO request, or an unknown `--message` title |
| `grpc` | the call ended with status OK and no message failed, or the methods were listed | - | the call ended with another status or failed, a message failed, a variable did not resolve, the method is blank or malformed, or the schema could not be loaded | usage or collection error, not a gRPC request, an empty or unknown `--message` title, nothing to send, or the wrong number of messages |
| `mcp-call` | listed, and every call returned a result that is not a tool error and passed its checks, or the before-connect script skipped the request | a test or assertion failed | the server could not be reached or started, an OAuth 2.0 token could not be fetched, a variable did not resolve, a list or call failed or timed out, a tool was not listed by the server, a tool returned an error, or a script or check errored | usage or collection error, not an MCP request, a secret or bad shape in the command, bad `--args` or saved arguments, an unknown `--call` title, or a stdio request without `--allow-stdio` |
| `check` | no error findings (warnings do not count) | at least one error finding | - | usage error, collection cannot be opened, unknown `--env`, or JSON output could not be written |
| `init` | created | - | - | the directory already holds a collection, is not empty, or could not be written |
| `ls` | listed | - | - | usage or collection error, the path is not a folder, or JSON output could not be written |
| `search` | searched, with or without hits | - | - | usage or collection error, or JSON output could not be written |
| `replace` | replaced or previewed, with or without matches | - | - | usage or collection error, or a regular expression that is invalid or needs too much work |
| `env` | listed, created, copied, renamed, set or removed, or every rename asked for moved | `renames --move` or `--pick` skipped an ambiguous or taken rename | - | usage or collection error, unknown environment, a name that is invalid or taken, an environment another extends, a refused edit, an unknown `--since`, or a store error |
| `network` | listed, set or removed | - | - | usage or collection error, or a refused edit |
| `item` | created, copied, renamed, moved, removed, or a folder updated or left unchanged | - | - | usage or collection error, an unknown path, an invalid name, a move that is not allowed, no trash to remove into, a broken folder.yml, an unknown header or variable to unset, or a refused edit |
| `oauth2` | shown, cleared, or nothing to clear | - | - | usage or collection error, an unknown path, auth that is not OAuth 2.0, or settings that do not resolve |
| `team` | signed in, signed out, or every sign-in shown is valid | signed out, expired, or the server refused the sign-in | the server could not be reached or its answer was not understood | usage or local error, such as `--no-keychain` with `sign-in` or `sign-out`, `APINATA_TEAM_TOKEN` without `APINATA_TEAM_SERVER` or a malformed value in either, `sign-out` for the server in `APINATA_TEAM_SERVER`, a team file or keychain failure, or another Apinata window or command changing the team file for over two seconds |
| `trust` | done | - | - | any failure |
| `gen` | printed | - | - | usage, collection or resolve error |
| `graphql` | printed or written | the server answered without a schema (an error status, not JSON, GraphQL errors), a syntax error, a validation error, or `fmt --check` found a change | the request or its token fetch errored (no response) | usage, collection or resolve error, not a GraphQL request, the file could not be written, or an unreadable query or schema file |
| `git` | printed, or no git or no repository (a note on stderr; `commit`, `pull` and `push` fail instead) | `delete-branch` refused or git failed to delete | - | git failed (for `commit`, also a hook refusing or nothing staged; for `commit`, `pull` and `push`, also no git or repository), the file is not a request file or is outside the collection, or a usage or collection error; for `clone`, a bad URL or folder name, or the folder exists; for `init`, the collection is already in a repository, has a `.git`, or git is missing |
| `import` | imported (notes go to stderr) | - | - | the import failed |
| `export` | exported (notes go to stderr) | - | - | the export failed |
| `convert` | converted, planned (`--dry-run`) or declined | - | - | the conversion failed |
| `mock` | stopped with Ctrl+C | - | - | the server could not start: usage error, collection does not open, address refused or cannot be bound, or `--scenario` names an unknown or invalid fault scenario |
| `capture` | stopped with Ctrl+C and the HAR file written | - | - | usage or setup error: an address refused or busy, `--out` exists without `--force`, a bad `--upstream`, or the HAR file could not be written |
| `mcp` | the client disconnected | - | the stdio transport failed | the server could not start: no collection to serve, a bad option or a setup failure |
| `update` | up to date, installed, declined or not replaceable | - | `--check` found an update | an error |
| `completions` | script printed | - | - | usage error, such as an unknown shell |
| `open` | the app was started | - | - | the path is missing or not a folder, no display, the app was not found, or it could not be started |

One more code exists. `130` is a `git clone`, `git branches --fetch`,
`git pull` or `git push` stopped with Ctrl+C, a `team sign-in` stopped with
Ctrl+C, a `ws`, `grpc` or `mcp-call` stopped with Ctrl+C, a `run` with a local MCP server stopped with Ctrl+C or SIGTERM, and a `run --watch` stopped with Ctrl+C before any run finished. A usage error from the argument parser (an unknown flag, a missing
value) exits 3 for every command, not clap's usual 2. `--help` and `--version`
exit 0.

In a load test (`run --users`) the codes differ from the `run` row: an errored
request exits 1 rather than 2, a request file that fails to load exits 1 while
the rest of the test still runs (3 only when nothing at all loaded), an
unconfirmed host exits 3 before anything is sent, a limit not met exits 1, and
Ctrl+C prints the partial report and exits 130. See [Load testing](#load-testing).

### Opening the desktop app

`apinata <folder>` opens a collection folder in the desktop app and returns at
once; `apinata open <folder>` does the same. The app is found next to
`apinata` first (every package ships both), inside the AppImage or the macOS
app bundle when `apinata` runs from one, and on `PATH` last, absolute entries
only. Only folders open: a file or a missing path exits 3 and starts nothing.
On Linux a Wayland or X11 display must be set. A folder named like a command
opens with `apinata ./run` or `apinata open run`. A mistyped command, such as
`apinata chekc`, suggests the nearest command instead.

```sh
apinata open ./my-api
```

### Shell completions

Print a shell completion script with `apinata completions <shell>` (bash, zsh,
fish, elvish or powershell). Save the output where your shell looks for
completions; these are examples, adjust the paths to your setup:

```sh
apinata completions bash > ~/.local/share/bash-completion/completions/apinata
apinata completions zsh > ~/.zfunc/_apinata
apinata completions fish > ~/.config/fish/completions/apinata.fish
apinata completions elvish >> ~/.config/elvish/rc.elv
apinata completions powershell >> $PROFILE
```

### Running requests

Run every request in a collection with one of its environments:

```sh
apinata run ./my-api --env staging
```

The path may also be a folder inside the collection or one request file.
`--format json` writes a machine-readable report, and `--bail` stops after the
first failed or errored request:

```sh
apinata run ./my-api/users --format json --bail
apinata run ./my-api/users/get-user.yml --env local
```

`--watch` runs once, then reruns with the same options whenever a collection file changes, until Ctrl+C. A file change never interrupts a run in flight: edits made meanwhile cause one rerun, and report files are overwritten each time. Ctrl+C stops a run in flight at once, even one whose script is busy, prints its partial report, and exits with the last finished run's code, or 130 if none finished. It cannot be combined with `--format json`.

```sh
apinata run ./my-api --env local --watch
```

A gRPC request in the run calls its method with its saved messages, chosen as `apinata grpc`
chooses them by default, then closes its side. Its call hooks, assertions and tests run as
[gRPC hooks and checks](#grpc-hooks-and-checks) describes, and decide whether it passes; with no
verdict from them, it passes when the call ends with status OK and fails on any other status. A
call that cannot start, such as an unreachable server or a schema that does not load, errors.
The call's deadline is the lower of `--timeout` and `--stream-max-time`, and it has none when
neither sets a limit. `--tests-only` keeps it only when it has an assertion or a test, and
`--http-version` does not apply, since gRPC always uses HTTP/2. In the JSON report its row
carries a `grpc` object with `method`, `status`, `statusName`, `message` (left out when empty),
`sent` and `received`; WebSocket and Socket.IO requests are still skipped with a note.

Each saved call of an MCP request runs as its own row, in file order, on one session per request. The request's before-connect script runs once before the session connects, so a variable it sets shapes the URL, headers or command, and it can skip the request. After each call the after-call script runs, then the assertions, then the tests, reading the call as `bru.mcp.request` and `bru.mcp.response`. The after-close script runs once after the session closes and reads `bru.mcp.session`. Checks decide the row, and with none a tool error fails it. A request with no saved calls is skipped with a note. MCP requests run only in sequential runs, so `--parallel` above 1 skips them. A stdio request runs only with `--allow-stdio`, which prints each distinct command line before it starts.

Every `run` flag, by what it changes. `apinata run --help` lists the same flags with their
defaults. `-q` (`--quiet`) works on every command and hides notices that are not errors, such
as the warning that a collection's network settings changed since the last run.

Environments and variables (see [Variables and environments](#variables-and-environments)):

| Flag | Meaning |
| --- | --- |
| `--collection <DIR>` | The collection, the same as the PATH argument. |
| `--env <NAME>` | The environment to use, by file name without `.yml`. Without it, the collection's default environment (set in its presets) is used when it exists. |
| `--no-env` | Use no environment, even when the collection names a default one. |
| `--env-file <PATH>` | Read the environment from a file anywhere on disk: an OpenCollection environment or a Postman environment export. Cannot be combined with `--env` or `--no-env`. |
| `--env-var KEY[=VALUE]` | Set or override a variable; a bare `KEY` reads the process environment. Repeatable. |
| `--no-keychain` | Never read secrets from the keychain; each one then needs `--env-var`. |
| `--global-env <NAME>` | The global environment to use. |
| `--global-env-var KEY[=VALUE]` | Set or override a global environment variable. Repeatable. |
| `--workspace <DIR>` | Also offer a workspace folder's environments to `--global-env`. |

Filtering:

| Flag | Meaning |
| --- | --- |
| `--tags <TAGS>` | Run only the requests that have at least one of these comma-separated tags. |
| `--exclude-tags <TAGS>` | Skip the requests that have any of these tags, even when `--tags` picks them. |
| `--tests-only` | Run only the requests that check something: an enabled assertion of their own, or a `test(...)` call in one of their own scripts. Folder and collection tests do not count. The run prints how many it left out on stderr, and a path where no request has tests is an error. |
| `--bail` | Stop after the first failed or errored request. |

Data-driven runs:

| Flag | Meaning |
| --- | --- |
| `--csv-file-path <PATH>` | Run once per row of a CSV file whose first row names the columns; each column is a `{{variable}}` for its row. |
| `--json-file-path <PATH>` | Run once per object of a JSON array file; each key is a `{{variable}}`. Not with `--csv-file-path`. |
| `--iterations <N>` | Run the collection N times; with a data file, use at most its first N rows. |
| `--delay <MS>` | Wait this many milliseconds between requests (default 0). |
| `--parallel <N>` | Send up to N requests of each iteration at once (1 to 64, default 1); iterations still run one after another. Each request sees the cookies as they were when its iteration began, and their cookie changes apply afterwards in run order, so the jar ends as a one-at-a-time run would leave it. Reports keep run order. The run refuses to start when a request sets post-response variables, or a script calls a variable setter or deleter, `setNextRequest`, `stopExecution`, `runRequest` or `resetOauth2Credential`; one of those calls that the start check misses errors its request when it runs. Script file writes are refused while the run lasts. The start check reads the scripts' own text, so a call made from an assertion expression or a `require`d module is caught only when it runs, after the run has started. Scripts share one thread, so a CPU-heavy script holds up the other requests in flight and counts toward their times and timeouts. A request's reported Set-Cookie rows show what its own view of the jar did with them; the jar itself takes each change again in run order, so a later request's removal of a cookie an earlier one set still applies. With `--bail`, requests already in flight finish, so which ones are skipped can depend on timing. Not with `--delay`. |

Retries and status:

| Flag | Meaning |
| --- | --- |
| `--retries <N>` | Send again, up to N more times, when the send fails in transit (timeout, refused or reset connection) or the reply is 502, 503 or 504. Scripts and assertions run once, on the last attempt. |
| `--retry-delay <MS>` | Wait this long before each retry; a `Retry-After` header can lengthen it, up to 60 seconds. |
| `--retry-unsafe` | Also retry POST and PATCH, which a repeat could apply twice. Without it only GET, HEAD, OPTIONS, PUT, DELETE and TRACE retry. |
| `--fail-on-status[=4xx\|5xx]` | Fail a request whose final status is 400 or above (or in the class given), even without assertions. |
| `--contract[=PATH\|URL]` | Check HTTP responses against the collection's OpenAPI description (status, content type, required headers, JSON body); a failed check fails the request. With a value, that file or link is the description. See [Contract checks](#contract-checks). |
| `--no-contract` | Do not check, even when the collection turns the check on. Not with `--contract`. |

Cookies:

| Flag | Meaning |
| --- | --- |
| `--disable-cookies` | Neither store nor send cookies between the requests of this run. |
| `--cookie-jar <FILE>` | Load cookies from this JSON file before the run and save them back after it, so later runs keep them. A missing file starts empty; the file is plain text, so keep it out of git. Not with `--disable-cookies`. |

A single request can leave the jar out with `disableCookies: true` under its `settings`: it
sends none of the jar's cookies and stores none it receives, redirect hops included, while a
`Cookie` header written on the request still goes out. Its OAuth 2.0 token request and any
requests its scripts send still use the jar. It can only turn the jar off, never back
on over `--disable-cookies`, and a value other than `true` or `false` also keeps the jar out,
with a warning. In the app, the request's Settings tab has a Don't use the cookie jar
checkbox for it, and Postman's `protocolProfileBehavior.disableCookies` imports and exports as
this setting.

Network:

| Flag | Meaning |
| --- | --- |
| `--insecure` | Accept TLS certificates that fail verification, for every request, over its own `verifySsl`. |
| `--cacert <FILE>` | Also trust the CA certificates in this PEM file. |
| `--ignore-truststore` | With `--cacert`, trust only that file and not the system's certificates. |
| `--client-cert-config <FILE>` | Add client certificates from a JSON file (`{"enabled": true, "certs": [...]}`). |
| `--allow-outside-files` | Read body, key and client certificate files the collection names outside its folder. Without it such a file is refused and nothing is sent. Certificates from `--client-cert-config` and files given to `apinata send` are always read. |
| `--noproxy` | Connect directly, ignoring the collection's proxy and the system's. |
| `--proxy-pac <URL\|PATH>` | Pick the proxy for requests that use the global proxy setting from this proxy auto-config (PAC) file. Not with `--noproxy`. |
| `--http-version <VERSION>` | `1.1` sends HTTP/1.1 only, `auto` uses HTTP/2 over HTTPS when the server offers it, and `2-prior-knowledge` uses HTTP/2 without asking, plain `http` too. Given, it overrides every request's own `httpVersion`; left out, each request chooses and HTTP/1.1 is the default. |

Scripts, tokens and limits (see [OAuth 2.0 and scripts](#oauth-20-and-scripts),
[Packages and files in scripts](#packages-and-files-in-scripts) and
[Timeouts, streams and body size](#timeouts-streams-and-body-size)):

| Flag | Meaning |
| --- | --- |
| `--no-scripts` | Do not run scripts; their tests count as skipped. |
| `--script-timeout <SECS>` | The longest one script phase may take (default 30). |
| `--allow-packages` | Let scripts load packages from the collection's `node_modules` folder. |
| `--allow-fs` | Let scripts read files inside the collection folder. |
| `--allow-fs-write <DIR>` | Also let scripts create, change and delete files inside `DIR`, a folder relative to the collection root; it turns on reading too. |
| `--refetch-tokens` | Fetch new OAuth 2.0 tokens instead of using cached ones. |
| `--timeout <SECS>` | Cap every request's timeout for this run. |
| `--stream-max-time <SECS>` | End an event stream after this long (default 30, 0 for no limit). |
| `--stream-max-events <N>` | End an event stream after about this many events (default 10000, 0 for no limit). |
| `--max-body-bytes <BYTES>` | Cut a response body after this many bytes (default 10 MiB, 0 for no limit). |

Output (see [Reports](#reports) and [Reading responses](#reading-responses)):

| Flag | Meaning |
| --- | --- |
| `--format text\|json` | The report written to stdout. |
| `--reporter-json <PATH>` | Also write the JSON report to a file, or `-` for stdout. |
| `--reporter-junit <PATH>` | Also write a JUnit XML report. |
| `--reporter-html <PATH>` | Also write a self-contained HTML report. |
| `--report-omit-headers` | Leave every header out of the JSON report's `response` objects. |
| `--report-omit-header <NAME>` | Leave the header `NAME` out of them; repeatable, any case. |
| `--report-omit-body` | Leave the body out of them; `body_size` stays. |
| `--verbose` | Print one line per network exchange to stderr: method, URL, status or error, the address reached and the time, plus each cookie set. Never a body or a header. |
| `-i`, `--show-response` | Print each response's status line, headers and body. |
| `--body` | Print only each response body. |
| `--filter <EXPR>` | Narrow what `--body` or `-i` prints with a JSONPath or XPath. |
| `-o`, `--output <PATH>` | Write the response body bytes to a file, or one file per request in a directory. |
| `--har <FILE>` | Also record every exchange the run sent as one HAR 1.2 log, with secret values and credentials replaced by `[redacted]`. |
| `--save-example <NAME>` | Save the response of the one request run as a saved example in its file. |
| `--keep-secrets` | With `--save-example`, keep the response exactly as received. |
| `--watch` | Rerun whenever a collection file changes, until Ctrl+C. |
| `--allow-stdio` | Let stdio MCP requests start the local commands their files name; each distinct command line prints before it runs. The files choose what runs, so never pass this on untrusted changes such as a fork's pull request. Cannot be combined with `--watch`. |

```sh
apinata run ./my-api --env staging --tags smoke --exclude-tags slow --retries 2 --retry-delay 500
apinata run ./my-api/users --csv-file-path users.csv --delay 200 --har run.har
apinata run ./my-api --cookie-jar .cookies.json --http-version auto --cacert ca.pem
```

### Load testing

`--users N` turns `run` into a load test. It starts N virtual users (1 to 256),
and each one runs the requests in order, again and again, until the run ends.
The model is closed: a user sends its next request only after the previous one
has finished, so the load is set by the number of users, not by a target rate.
The end of the run prints throughput, error rate and latency percentiles instead
of one line per request.

```sh
apinata run ./api --users 20 --duration 1m
apinata run ./api --users 50 --duration 5m --ramp-up 10s --env staging --load-host api.example.com
apinata run ./api --users 5 --iterations 100 --delay 250 --format json
apinata run ./api --users 50 --duration 90s --profile spike --base-users 5 --spike-at 30s --spike-for 10s
```

| Flag | Meaning |
| --- | --- |
| `--users <N>` | Run N virtual users at once, 1 to 256. |
| `--duration <T>` | End the run after this long, ramp-up included: `30s`, `5m`, `1h` or bare seconds. |
| `--ramp-up <T>` | Start the users evenly over this time instead of all at once. It must be shorter than `--duration`. Under `--profile peak` it is the rise to every user. |
| `--profile <KIND>` | How the users rise and fall: `fixed`, `ramp-up`, `spike` or `peak`. |
| `--base-users <N>` | The users a spike or peak holds outside its burst or peak, below `--users`. |
| `--spike-at <T>` | When the spike's burst starts. |
| `--spike-for <T>` | How long the spike's burst lasts. |
| `--hold <T>` | How long the peak holds every user. |
| `--ramp-down <T>` | How long the peak takes to fall back to the base. |
| `--stages <T:N,...>` | Run these stages in order instead of a profile, such as `0s:5,30s:5,0s:50`. |
| `--iterations <N>` | End the run after N passes over the requests in total, across all users, not N per user. |
| `--delay <MS>` | Each user's think time: how long it waits after one request before it sends the next. |
| `--load-host <HOST>` | Confirm one non-local host the run may reach. Repeat it for each host. |
| `--max-p95 <MS>` | Fail the run when the 95th percentile latency is above MS milliseconds. |
| `--max-p99 <MS>` | Fail the run when the 99th percentile latency is above MS milliseconds. |
| `--max-avg <MS>` | Fail the run when the mean latency is above MS milliseconds. |
| `--max-error-rate <PCT>` | Fail the run when more than PCT percent (0 to 100) of completed requests fail or error. |
| `--min-rps <N>` | Fail the run when fewer than N requests per second complete, counted over the whole run including ramp-up. |

A load test needs `--duration`, `--iterations` or both, unless a spike, peak or
`--stages` profile bounds it; with both, whichever is reached first ends it.
`--duration`, `--ramp-up`, `--load-host` and the profile flags work only with
`--users`. When the run ends, requests still in flight get 10 seconds to
finish and then count as interrupted.

A profile sets how many users are active over time. `fixed`, the default, starts
every user at once, and `ramp-up` (or `--ramp-up` alone) starts them evenly over
`--ramp-up`. `spike` holds a base load, jumps to every user at `--spike-at` for
`--spike-for`, then drops back to the base; by default the burst starts a third of
the way into `--duration` and lasts a sixth of it. `peak` rises from the base to
every user over `--ramp-up`, holds for `--hold` and falls back over `--ramp-down`;
by default the rise takes a quarter of `--duration`, the hold half of it, and the
fall as long as the rise. The base load is `--base-users` and must be below
`--users`; by default it is a tenth of `--users`, at least 1, or 0 when `--users`
is 1. A flag the chosen profile does not take is refused, as `--hold` is without
`--profile peak`.

`--stages` lists the steps yourself: each `T:N` moves to N users over T, and `0s`
jumps at once, so `0s:5,30s:5,0s:50` holds 5 users for 30 seconds, then jumps to
50. It takes 1 to 32 stages, and no stage may target more than `--users`. The
stages run first and the last target holds until `--duration`; with no other
bound, a spike, peak or stages run ends with its stages. A profile that lasts
longer than `--duration` is refused before anything is sent.

The five limit flags also work only with `--users`. The report lists each
limit with its measured value and whether it was met, and a limit not met
exits 1. Without `--max-error-rate`, any failed or errored request exits 1;
with it, failed or errored requests exit 1 only when their share is above the limit.

Local hosts (`localhost`, a name under `.localhost`, and loopback addresses such
as `127.0.0.1` and `::1`) need no confirmation. Every other host the requests
reach must be confirmed with `--load-host`, so a load test cannot be pointed at
someone else's server by accident. That includes the host of a `--proxy-pac`
URL, since every send may fetch the PAC file; a local one or a file on disk
needs no confirmation. Before anything is sent, the run checks the hosts of
every request and exits 3 when one is not confirmed, naming the flags that
would confirm it:

```text
error: a load run reaches only local hosts and the hosts confirmed for it; not confirmed: api.example.com
hint: confirm with --load-host api.example.com
```

A host that comes from a secret value is shown as `[redacted]` and left out of
the flags. Confirm it by passing that value to `--load-host`.

A redirect to a host that is not confirmed is refused when it happens. It stops
the run, prints the report so far ending in ``Stopped: host `api.example.com` is
not confirmed for this load run``, and exits 1.
The same goes for a PAC file's download: a `--proxy-pac` URL redirected to a
host that is not confirmed is refused, the request is never sent, and the run
stops on that host and exits 1.

One line on stderr says the test has started. Ctrl+C stops it: requests in
flight get the same 10 seconds, the report so far prints, and the run exits 130.
A second Ctrl+C while it winds down exits 130 at once, without the report.

Some requests cannot run under load, since every user shares one token cache and
a subscription has no latency to measure. A GraphQL subscription is refused
before the run starts, with exit 3. So is a request whose scripts call
`resetOauth2Credential`, when the scan of its script text before the run finds
the call; a call the scan misses (from a `require`d module, say) errors that
request when it runs, and the test exits 1. Scripts cannot write files under
load either: a write errors its request, as in a parallel run.

These `run` flags cannot be combined with `--users`: `--parallel`, `--bail`,
`--retries`, `--retry-delay`, `--retry-unsafe`, `-i` (`--show-response`),
`--body`, `--filter`, `-o` (`--output`), `--reporter-junit`, `--reporter-html`,
`--report-omit-headers`, `--report-omit-header`, `--report-omit-body`,
`--keep-secrets`, `--har`, `--save-example`, `--watch`, `--cookie-jar`,
`--verbose` and `--contract`. Every other flag (environments, variables, data files, tags,
`--tests-only`, `--fail-on-status`, network and limits) applies to each user as
it does to a plain run.

The report gives the settings, the requests sent and the iterations finished,
the rate per second, the passed, failed, errored and interrupted counts with
their share, latency in milliseconds (p50, p95, p99 and max), a count per status
code, each kind of error with how often it happened and the first request it
hit, the same figures per request, any request file that failed to load, a
`Limits:` block with each limit's verdict when limits are set, and why the run
stopped. Under a spike, peak or stages profile the header names the profile, and
a `Per stage:` table gives each stage's time range, target users, requests sent,
error rate and p95 latency, with a `tail` row for the time after the stages.
Only a stage with a length gets a row, labelled by its place in the stage list,
so a spike shows rows 2 and 4. The JSON also carries the `profile` with its kind
and resolved stages, a `timeline` of equal buckets with the target and active
users, counts and latency in each (the last one ends with the run, so it can be
shorter or slightly longer, unless `truncated` is true: the run then outlasted
the timeline), and, under those profiles, `by_stage` with the table's rows. It is
always redacted: secret values never appear in it, not even in an error message or
a host name. The text report goes to stdout.
`--format json` writes it as JSON instead, and `--reporter-json <PATH>` also
writes the JSON to a file; with `--reporter-json -` the JSON goes to stdout and
the text report moves to stderr.

| Exit | Meaning |
| --- | --- |
| `0` | Every request passed and every limit was met; with `--max-error-rate`, failed or errored requests within the limit still exit 0. |
| `1` | A limit was not met, a request failed or errored (without `--max-error-rate`), a request file failed to load while others ran, or a redirect reached a host that is not confirmed. |
| `3` | A usage error, an unconfirmed host, a blocked or unsupported request, or no request to run (nothing matched, or nothing loaded), all refused before anything is sent; or a report file that could not be written. |
| `130` | Stopped with Ctrl+C; the partial report still prints. |

In the desktop app, a collection or folder runner tab switches between Run and
Load test. Load test takes Users, Ends after (a Duration in seconds or a count of
Iterations), Profile, Delay, Remote hosts and the same five limits (Max p95, Max
p99 and Max avg in ms, Max errors in %, Min rps), and shares the tab's tag filter and
Only requests with tests; the runner's Parallel, retries and data file do not
apply to it. Remote hosts lists the hosts the requests reach only by a redirect or
a script. When the run would reach any host that is not local, Start load test
names those hosts in a confirmation every time, and the answer is never
remembered. While it runs, a live strip shows the active users, requests sent,
rate per second, error rate and latency (p50, p95 and p99). Cancel stops it and
keeps the report so far. Cancel also shows while the test is still being planned or
waits for that confirmation; there it goes back to the settings with no report. The
finished report is the same text
`apinata run --users` prints, with Copy and Export JSON; when limits are set, its
headline ends in a green "limits met" or a red "limits failed" naming the limits
that were not met. The app runs one load test at a time,
and closing a window with one still going asks to stop it first.

Profile is Fixed, Ramp-up, Spike or Peak, the same shapes as `--profile`. Ramp-up
takes Ramp-up in seconds. Spike takes Base users, Spike at and Spike for. Peak takes
Base users, Ramp-up, Hold and Ramp-down. A field left on Auto takes the command
line's default. The line under the fields says what the run will do, or why it cannot
start. A list of your own stages runs from the command line or over MCP, not from the app.

Before a load test with a duration starts, the app draws the target users as a filled
area. While it runs, and after it ends, the active users are drawn as a line over that
area, with the p95 latency below. Each point is taken at the end of its bucket, one
second wide in a run of up to about an hour. While the run goes, the target is drawn
ahead to the end of the duration. The latency line skips a bucket that had no replies.
Table shows the same points as rows with the requests sent and the error rate, and
works with the arrow keys.

Over MCP, `run_load` requires `users` (1 to 64) and `duration_secs` (1 to 300),
and optionally takes `environment`, `iterations` (1 to 100000), `ramp_up_secs` (shorter than the
duration), `delay_ms`, `skip_scripts`, `fail_on_status` (`error`, `4xx` or `5xx`) and the
limits `max_p95_ms`, `max_p99_ms`, `max_avg_ms`, `max_error_rate_pct` (0 to 100)
and `min_rps` (above 0), whose verdicts come back in the report's `limits`.
`profile` shapes the users over the run, and must fit within `duration_secs`:
`{"kind": "spike"}` with `base_users`, `at_secs` and `for_secs`,
`{"kind": "peak"}` with `base_users`, `rise_secs`, `hold_secs` and `fall_secs`, or
`{"kind": "stages", "stages": [...]}` where each stage has `secs` and `users`.
Omitted fields take the same defaults as the CLI's flags. A non-zero
`ramp_up_secs` cannot be used with `profile`; use `rise_secs` under peak. With a
profile the report adds `by_stage`: a row for each stage that has a length, plus
a `tail` row when the run outlasts the stages. `timeline: true` adds the
report's `timeline`, at most 60 points; it is left out by default. It reaches
local hosts only, reports progress about once a second, stops when the client
cancels, and runs one load test at a time per server.

### Variables and environments

Supply secrets and override variables with `--env-var`, which may repeat. A secret
without one is read from the keychain; an unreachable keychain is reported in the
hint of a request that needs the secret, and stops no other request:

```sh
apinata run ./my-api --env staging --env-var token=abc123 --env-var region=eu
```

Without `--env`, `run`, `gen`, `graphql schema`, `mock`, `oauth2` and `mcp` use the
default environment the collection's presets name, as the app does when it opens the
collection. A default that names no existing environment prints a warning and the
command runs with no environment. `--env` picks another one, and `--no-env` runs with
none.

A bare `--env-var KEY` reads the value from the process environment variable
`KEY`, so a secret never lands in the shell history or the process list:

```sh
TOKEN=abc123 apinata run ./my-api --env staging --env-var TOKEN
```

An unset `KEY` is a usage error (exit 3) that names the variable. A variable that
is set but empty gives the empty string. A value read this way is treated as a
secret, even when the environment does not declare the name secret: reports, the
`--verbose` lines and shown responses replace it with a placeholder. `--global-env-var KEY`
works the same way.

`run --env-file PATH` takes the environment from a file outside the collection, such
as one a CI job writes, without copying it in:

```sh
apinata run ./my-api --env-file ./ci.json --env-var TOKEN
```

The file is an OpenCollection environment (a `variables` list, named by its file
name) or a Postman environment export (named by its `name`); the kind is told from
the content, not the extension. It replaces the collection's environments, the preset
default included, so it cannot be combined with `--env` or `--no-env`; `--env-var`
still wins over its values. A file that uses `extends` is refused, since only a
collection holds the environments it could inherit from. Secrets are never read
from the keychain for such a file, even when it shares a name with one of the
collection's environments: a `secret: true` variable needs `--env-var`, and a
Postman `secret` value is used as given and hidden like any other secret. OAuth 2.0
tokens fetched in such a run are kept in memory only. A key the Postman reader has to
rename, such as one with a space, is printed as a warning. The path must be a regular
file, so a pipe or `<(...)` is refused. With `--watch`, each rerun reads the file
again, but editing it does not start a rerun, since only the collection is watched.
A file that is missing, unreadable or of another shape, including a Hoppscotch
export, is a usage error (exit 3) that names the path.

Global environments hold variables shared by every collection. They live in
`global-environments/` of the profile directory (`APINATA_PROFILE_DIR`, else
the config directory), sit below collection variables, and are chosen with
`--global-env`; `--global-env-var` sets or overrides one of their variables:

```sh
apinata run ./my-api --global-env shared --global-env-var token=abc123
```

`--workspace <DIR>` adds the shared environments of a workspace folder (one
holding `workspace.yml`). Name one as `"shared (workspace)"`; a plain name
picks the profile's environment when it has one, else the workspace's. The
workspace is only read.

### Contract checks

A run can check the responses it receives against an OpenAPI description, so a
reply that drifts from the description fails the run even when no assertion
looks at it:

```sh
apinata run ./my-api --contract
```

A checked response gets up to four checks. `status`: the status code is one
the operation declares, by its exact code, a range such as `2XX`, or
`default`. `content type`: the `Content-Type` is one the description declares
for that status. `required headers`: every header the description marks
required is present. `body`: a JSON body fits its schema. A failed check fails
its request, so the run exits with code 1. Only HTTP requests that got a
response are checked, each once, on the final response after any retries and
on the body as it was received.

Each request is first matched to one operation of the description, by the
first of three rules that finds one:

1. A request that was imported from the description is matched by its import
   record, even when its URL was edited since.
2. A URL written as one leading `{{variable}}` and the operation's own path,
   with its parameters as `:id` or `{id}`, is matched by that path:
   `{{base}}/pets/:id` is `GET /pets/{id}`, with or without the base path of
   one of the description's servers in front.
3. Any other URL is matched by path template, on the URL that was sent. The
   address is left out first: a written `https://api.example.com`, a host
   written without a scheme, variables standing for them as in
   `{{scheme}}://{{host}}`, or one leading `{{variable}}` with a port, a host
   suffix or another variable glued to it, as in `{{host}}:8080`. The remaining path segments are then
   compared with each path of the description that has as many segments, as
   is and with a server base path removed. A literal segment of the
   description must be repeated exactly, in the same letter case, and a
   `{parameter}` takes any one segment. So `{{base}}/pets/42` and
   `https://api.example.com/pets/42` are both `GET /pets/{id}`. When several
   paths fit, the one with the most literal segments wins: `/pets/mine` is
   chosen over `/pets/{id}`.

The written URL sets the shape and the sent URL supplies the values. A
`{{variable}}` inside the path stands for one whole segment, and its value
decides: with `/pets/mine` and `/pets/{id}` both described,
`{{base}}/pets/{{which}}` is `/pets/mine` when the variable holds `mine` and
`/pets/{id}` otherwise. A segment written as `:id` or `{id}` is matched only
to a parameter, whatever its value. A variable whose value holds a `/`, as in
`{{base}}/{{rest}}` with `rest` set to `pets/42`, does not fit, so the request
is skipped rather than matched to a one-segment path such as `/{tenant}`; the
value is read before the request is sent.

The host is never compared, since a description rarely lists the local or
staging server a run is sent to. A request to another API whose path happens
to fit is therefore checked too. To make that easy to spot, the report names
the operation and says `matched by path template` whenever rule 3 chose it.

A request gets a single skipped `operation` check, and nothing else is checked
for it, when:

- no path of the description fits, or its method is not described for the path;
- two paths fit with as many literal segments, or two operations share the
  written path (`more than one operation in the description matches this
  request`);
- under rule 3, the sent URL does not fit the written one: a script rewrote
  the path, a variable in the path was empty or held a `/`, or the written
  path holds a `.` or `..` segment. Rules 1 and 2 do not look at the sent
  URL;
- the only path that would fit mixes text and a parameter in one segment, such
  as `/files/{name}.json`, unless the URL is written the same way after one
  leading variable (`{{base}}/files/:name.json`);
- the request is in a folder that was imported from a different description.

A variable in the path is read as one segment. An empty one is caught as not
fitting, unless another variable holds a `/` that makes up for it. One
holding a `/` is caught after a written address, where
the two paths must be equally long. After a leading `{{variable}}`, which may
hold a path of its own, it is caught only when a literal segment ends up
beside a different value; otherwise the request is matched on the last
segments of what was sent, so `{{base}}/{{rest}}` sent to `/pets/42` is read
as the one segment `42`. Keep one segment per variable, or check the
operation the report names.

A check that cannot be decided is reported as skipped, with the reason, and
never as passed. Besides a request with no single operation, that covers a
body the description declares as something other than JSON, a response the
description declares no body or no schema for, and a body that was cut short
or not kept. A body the description declares as JSON that does not parse as
JSON fails the `body` check. A skipped check never fails the request or the
run. A request whose every check was skipped, with no assertion or test that
reached a verdict, counts as `unverified` in the summary (see
[Reports](#reports)).

A schema's `pattern` is checked as a JavaScript regular expression with the
`u` flag, searched anywhere in the string as JSON Schema does. It is skipped,
with the reason, when it is not a valid expression; when it uses lookaround, a
backreference, a `\p{...}` property or another construct the check does not
support; when it is too long, nests too deeply or would build too large a
matcher; when checking it against one string would take too much work; or when
one body uses more than 16 different patterns. `patternProperties` is not
checked.

The switch and the description's source live in the root `opencollection.yml`:

```yaml
extensions:
  apinata:
    contract:
      enabled: true
      source: openapi.yaml
```

With `enabled: true`, every `apinata run` of the collection checks without a
flag, and `--no-contract` turns it off for one run. `source` is an `http://` or
`https://` link, or a file path relative to the collection folder. Without a
`source`, the description is the one the collection was imported from.
`--contract` alone checks against that same description when `enabled` is not
set, and `--contract=openapi.yaml` or `--contract=https://example.com/openapi.json`
names another one for this run (the value needs the equals sign; a relative
path is read from the working directory). A load test (`--users`) never
checks, whatever the collection says, and refuses `--contract`.

The description is loaded before anything is sent. When it cannot be found,
read, fetched or parsed, or when the collection names none, the run sends
nothing, prints one `error:` line on stderr and exits with code 3, in every
`--format`. With `--watch`, the error is printed and the run waits for the
next change instead of exiting. A Swagger 2 description loads, but its responses are not checked:
every check is skipped, and a note on stderr says so unless `--quiet` is given.

The text report lists each check under its request and ends its summary with
a count line when a request was checked:

```text
pets (200 OK) - 1 ms
   ✓ contract status
   ✓ contract content type
   ✕ contract body: /items/2/id: expected integer, found string (/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type)
one (200 OK) - 1 ms
   contract operation: GET /pets/{} (matched by path template)
   ✓ contract status
unknown (200 OK) - 0 ms
   - contract operation (skipped: no operation in the description matches this request)

Requests: 3 (2 passed (1 unverified), 1 failed, 0 errored, 0 not sent)
Assertions: 0 passed, 0 failed, 0 skipped
Tests: 0 passed, 0 failed, 0 skipped
Contract: 3 passed, 1 failed, 1 skipped
```

A failure names where in the body it is, what is wrong, and in parentheses the
place in the description that says so. In the JSON report each result carries
`contract`, which is `null` when the request was not checked and otherwise
holds `operation` (such as `GET /pets`, or `GET /pets/{}` for a path with a
parameter; `null` when none matched), `matched_by` (`recorded`, `key` or
`path_template` for rules 1 to 3 above, `null` when none matched) and `checks`.
Each check has a `kind` (`operation`, `status`, `content_type`, `headers` or
`body`), a `verdict` (`pass`, `fail` or `skipped`), a `reason` that is set
only on a skipped check, a `schema_path` that a skipped check may set and
every other check leaves `null`, and `failures`, each with
`instance_path`, `schema_path` and `reason`. The `summary` counts the checks of
the whole run as `contract_passed`, `contract_failed` and `contract_skipped`.
The JUnit report has one test case per check, and the HTML report a Contract
table per checked request. A match by path template is named in the text
report on a `contract operation:` line above the checks, in the JUnit suite's
`<system-out>` and beside the operation in the HTML report.

The MCP server's `send_request` and `run_folder` take a `contract` argument:
`true` checks, `false` does not, and without it the collection's `enabled`
setting decides. The description is always the collection's own, as described
above, and what is checked and how a request is matched are the same as in a
run. Each result carries `contract` in the JSON report's shape, `null` when
the request was not checked, and the `run_folder` summary counts the checks
the same way. A description file must lie inside the collection folder. A
description link is fetched under the same host approval as a send, so a link
on a host that is neither local nor trusted needs the user's approval in the
app first. A description that cannot be loaded is an error, and the request
or run is not sent. A link that redirects to a host needing approval is
refused at that hop, after the earlier hops were fetched.

In the app, the collection settings' Contract part has a `Check responses`
switch and a `Description` box for the link or file. An empty box uses the
description the collection was imported from. The checks show in the
response's Tests tab under `Contract`, and in the runner on each row and in
the run's summary. A request that matches no operation shows
`Operation (skipped: no operation in the description matches this request)`.
When the description cannot be loaded, the request is still sent, and the Tests
tab shows `Not checked` with the reason and a `Retry` button; the runner shows
the same note for the run. Retry loads the description again and sends nothing,
so send the request again to check it. A description link on another host is
fetched only after the app asked, once per address for each collection. Fetch
allows this address (scheme, host and port); choosing Never refuses the whole
host. So after Fetch, other links on the same address are fetched without
asking, while a link on another port, or over `https` where you allowed `http`,
is asked about again. Choosing Fetch for an address on a host you refused
removes that whole-host refusal. A redirect of the description must stay on
its address, except that an `http` link on the default port may move once to
`https` on the same host and default port; a link to this computer
may redirect only to other addresses on this computer. If you answered never,
that host is not fetched from until you press `Retry` or `Fetch again` in the
settings, which ask again; `Fetch again` also loads the description anew. A
link to this computer (`localhost` or a loopback address such as `127.0.0.1` or
`[::1]`) is fetched without asking, and so is one you typed into the settings
once you press Enter, leave the box, save or press `Fetch again`; text still
being typed is not used. Where your team gives you read-only access, the link
stays in the box and nothing is fetched from it.
The app remembers a typed link's address for later sessions only once you save
the settings with that link, which also replaces an earlier never; a link you
discard is not remembered. The Contract part lists these answers under
`Remembered`: each allowed address and each refused host, with a `Remove`
button. After you remove one, the app asks again before the next fetch from
there, at a send or `Fetch again`, except for a link you typed since opening
this collection: as above, that one is fetched without asking. A description
already loaded stays in use until then. The answers are kept for you on this
computer, not in the collection's files.

### Reports

The JSON report's `summary` counts passed requests two more ways, both subsets
of `passed`: `unverified` is the passed requests whose every assertion, test
and contract check was skipped, so nothing was actually checked, and
`no_tests` is the passed requests that have no assertion, no test and no
contract check at all. The two never overlap. The
text report shows them as `(U unverified, T no tests)` after the passed count,
and neither changes the exit code.

A skipped result says what skipped it. In the JSON report it carries
`skipped_by`: `bail` when `--bail` stopped the run after an earlier failure,
`script_stop` when a script stopped the run, `script` when one of the
request's own scripts skipped it, and `cancel` when the run was cancelled. The
text report reads `(skipped by --bail)`, `(skipped: a script stopped the run)`,
`(skipped by a script)` or `(skipped: the run was cancelled)`. The JUnit report
says "Request skipped due to bail" only for a bail skip, and "Request Skipped"
for the others.

`skipRequest`, `stopExecution` and `setNextRequest` steer a run, so a single
send from a request's tab or the MCP server's `send_request` ignores them and
lists a warning for each one a script called, such as "skipRequest only takes
effect in a run; this send ignored it".

A reply such as 404 or 500 passes a request that has no assertions. To fail
on the status alone, add `--fail-on-status`: a final reply of 400 or above
counts as a failed request, so the exit code is 1 and the summary names the
status. `--fail-on-status=4xx` or `--fail-on-status=5xx` narrows it to one
class (the value needs the equals sign). A request that a retry turned into a
good reply is not failed, and the JSON and JUnit reports carry the reason
(`status_failure` in the JSON).

```sh
apinata run probe.yml --fail-on-status --body | jq .
```

`--reporter-json`, `--reporter-junit` and `--reporter-html` each write a report file and can be combined with any `--format`; the directory of each path must already exist. A path of `-` writes that report to stdout and moves the console report to stderr; only one reporter can use `-`, and it cannot be combined with `--format json`, `--body`, `--show-response` or `--watch`:

```sh
apinata run ./my-api --reporter-junit results.xml --reporter-html results.html
apinata run ./my-api --reporter-junit - > results.xml
```

A `matches` or `notMatches` assertion is skipped, with the reason, when its
pattern needs more work or memory than the limit allows or is longer than 4096
characters.

### Running in CI

A CI job installs the command-line runner from a release, checks it against
the release's `SHA256SUMS` and runs the collection from the repository. Pin
the version: the runner has no version-free download name, and a pinned
version keeps the job repeatable. The Linux runners are built on Ubuntu 24.04
and need a system at least that new. The commands below install Linux x86_64;
the other targets are in [Release files](#release-files).

```sh
v=0.7.1 t=x86_64-unknown-linux-gnu
base=https://github.com/PhongGuy/apinata/releases/download/v$v
curl -fsSL -O "$base/apinata-$v-$t.tar.gz" -O "$base/SHA256SUMS"
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf "apinata-$v-$t.tar.gz"
install -D -m 0755 "apinata-$v-$t/apinata" "$HOME/.local/bin/apinata"
```

`sha256sum` fails, and so stops the job, when the download does not match.
Store each secret in the CI's secret store and pass it by name with a bare
`--env-var KEY`, so its value never appears in the job's command line or log
(see [Variables and environments](#variables-and-environments)); an unset
`KEY` fails the run with exit code 3. `--no-keychain` skips the keychain, which
a CI machine does not have. The run's exit code fails the job (see
[Exit codes](#exit-codes)): `1` for a failed assertion, test or contract check, `2` for a
request that errored, `3` for a setup error such as a missing environment.
When a job fails, read the failing request in the log or the JUnit report, and
rerun it locally with `apinata run <request file> --env <name> --verbose`.

In GitHub Actions, the collection in `api/` with a `staging` environment and
an `API_TOKEN` repository secret:

```yaml
name: API tests
on: [push, pull_request]

permissions:
  contents: read

jobs:
  api:
    runs-on: ubuntu-24.04
    env:
      APINATA_VERSION: 0.7.1
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Install apinata
        run: |
          t=x86_64-unknown-linux-gnu
          base=https://github.com/PhongGuy/apinata/releases/download/v$APINATA_VERSION
          curl -fsSL -O "$base/apinata-$APINATA_VERSION-$t.tar.gz" -O "$base/SHA256SUMS"
          sha256sum -c --ignore-missing SHA256SUMS
          tar -xzf "apinata-$APINATA_VERSION-$t.tar.gz"
          install -D -m 0755 "apinata-$APINATA_VERSION-$t/apinata" "$HOME/.local/bin/apinata"
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"
      - name: Run the collection
        env:
          API_TOKEN: ${{ secrets.API_TOKEN }}
        run: |
          mkdir -p reports
          apinata run api --env staging --env-var API_TOKEN --no-keychain --reporter-junit reports/junit.xml --reporter-html reports/report.html
      - name: Upload the reports
        if: ${{ !cancelled() }}
        uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
        with:
          name: api-reports
          path: reports/
```

The upload runs after a failed run too, so the reports of a red job are kept.
GitHub Actions has no built-in JUnit view: the job log shows the text report,
and the uploaded `report.html` is the readable one. A JUnit reporting action can
turn `junit.xml` into a check, but it needs the `checks: write` permission.

In GitLab CI, with `API_TOKEN` as a masked CI/CD variable:

```yaml
api-tests:
  image: ubuntu:24.04
  variables:
    APINATA_VERSION: "0.7.1"
  before_script:
    - apt-get update -qq
    - apt-get install -y -qq --no-install-recommends ca-certificates curl
    - t=x86_64-unknown-linux-gnu
    - base=https://github.com/PhongGuy/apinata/releases/download/v$APINATA_VERSION
    - curl -fsSL -O "$base/apinata-$APINATA_VERSION-$t.tar.gz" -O "$base/SHA256SUMS"
    - sha256sum -c --ignore-missing SHA256SUMS
    - tar -xzf "apinata-$APINATA_VERSION-$t.tar.gz"
    - install -m 0755 "apinata-$APINATA_VERSION-$t/apinata" /usr/local/bin/apinata
  script:
    - mkdir -p reports
    - apinata run api --env staging --env-var API_TOKEN --no-keychain --reporter-junit reports/junit.xml
  artifacts:
    when: always
    reports:
      junit: reports/junit.xml
```

GitLab reads `artifacts:reports:junit` into the pipeline's Tests tab and the
merge request's test summary, failed runs included.

### Sending one request

`apinata send` sends one request without a collection, from a URL and flags or
from a curl command, and prints the response body. It takes `-X`, `-H` and `-d`,
or `--curl` with the command as the argument or `-` to read it from stdin (not
both). Use `--env-var NAME=VALUE` for `{{variables}}`, `-i` for the status line
and headers, `-o` to write the body to a file, and the `run` options
`--fail-on-status`, `--retries`, `--timeout`, `--insecure` and the network
flags; the exit codes are `run`'s. Nothing is written unless you add
`--save PATH`, which also keeps the request as a file. PATH must be a new
`.yml` file inside a collection, so `apinata run PATH` can send it later.
`--save-example NAME` with `--save` also keeps the response as a saved example
in that file.

`apinata run REQUEST --save-example NAME` saves the response of one request as
a saved example in its file, where `apinata mock` serves it. Secret values the
request knows become their `{{placeholders}}`, cookies and credential headers
are masked, and a binary body holding a secret is left out; `--keep-secrets`
saves the response exactly as received instead.

```sh
apinata send https://api.example.com/users -X POST -H 'Content-Type: application/json' -d '{"name":"Ada"}'
pbpaste | apinata send --curl - --save ./my-api/create-user.yml
```

### WebSocket connections

`apinata ws REQUEST` connects to a saved WebSocket request, sends its saved
messages and prints what arrives until the connection stops. The URL, headers
and messages resolve as `run` would resolve them, with `--env`, `--no-env`,
`--env-var` and `--no-keychain`, and the proxy and certificate flags work as
for other commands. `--http-version` is refused, since the handshake is always
HTTP/1.1.

By default every saved message that is not blank is sent, in file order.
`--message TITLE` sends only the message with that title, and can be repeated
to send several in the order given; `--no-messages` sends none. `--text TEXT`
sends a text message after the saved ones, and can also be repeated. Scripts
and tests saved on the request do not run, and `ws` says so on stderr.

After sending, `ws` keeps listening until one of four stops: `--count N`
received messages, `--idle MS` without a received message (2000 by default),
`--max-time S` of listening once the sends are done (30 by default), or the server closing the
connection. On the first three it closes the connection itself. `--follow`
drops the idle gap and the default time limit and keeps printing until the
server closes or you press Ctrl+C; an explicit `--max-time` still applies, and
`--count` and `--idle` cannot be used with it. Ctrl+C at any point stops `ws`
and exits 130, closing the connection if it is open.

Each event is one line on stdout: the local time, a marker and the text. `*`
is a connection event (connecting, opened, closed), `>` a message sent, `<` a
message received and `!` an error. A binary message shows its size and its
bytes in hex, and control characters in text are escaped, so every message
stays on one line. With `--json` each event is one JSON object instead, with
`seq`, `at`, `direction`, `kind`, `data`, `size` and `truncated`, plus the
fields of its kind. If messages arrive faster than they can be kept and the
oldest are dropped, one line says how many (`{"dropped": N}` with `--json`).
The last line on stderr says why it stopped and how many messages arrived,
such as `ended: idle (3 received)`, or starts with `error:` if `ws` failed
before the connection opened. The codes are in the
[exit code table](#exit-codes).

```sh
apinata ws ./my-api/chat.yml --env local
apinata ws ./my-api/chat.yml --no-messages --text '{"type":"ping"}' --count 1
apinata ws ./my-api/feed.yml --follow --json > feed.jsonl
```

### Socket.IO connections

`apinata socketio REQUEST` connects to a saved Socket.IO request, emits its
saved events and prints what arrives until the connection stops. The URL,
namespace, connect auth and event arguments resolve as `run` would resolve
them, with `--env`, `--no-env`, `--env-var` and `--no-keychain`, and the proxy
and certificate flags work as for other commands. `--namespace NS`, `--auth
JSON` and `--ack-timeout MS` replace the saved namespace, connect auth and ack
timeout for this run only; nothing is written to the file. Scripts and tests
saved on the request do not run, and `socketio` says so on stderr.

By default every saved message with an event name is emitted, in file order.
`--message TITLE` emits only the message with that title, and can be repeated
to emit several in the order given; `--no-messages` emits none. After the
saved messages come the ad hoc ones: every `--emit EVENT[=ARGS]` in the order
given, then every `--emit-ack EVENT[=ARGS]`, which also asks the server for an
ack. ARGS is a JSON array of the event's arguments, `[]` when left out.

The stops are those of `ws`: `--count N` received events, `--idle MS` without
one (2000 by default), `--max-time S` of listening once the emits are done (30
by default), a server disconnect, or Ctrl+C, which exits 130. `--follow` works
as it does for `ws`. While an ack is still awaited the idle stop waits, so a
slow ack within its timeout still arrives. An ack that times out, or one still
awaited when the connection stops for any reason, is a failure and exits 2. An
ack still awaited when `--max-time` ends the run is reported unanswered (exit 2);
one that arrives before then still passes.

Each event is one line on stdout: the local time, a marker and the text. `*`
is a connection event (connected to a namespace, disconnected with its
reason), `>` an event emitted, with its ack number when it asked for one, `<`
an event or ack received, and `!` an error, such as a connect error, an ack
that timed out or one left unanswered. Event names are quoted as JSON strings.
`--json` prints one JSON object per event, as for `ws`, and the last line on
stderr says why it stopped and how many events arrived. The codes are in the
[exit code table](#exit-codes).

```sh
apinata socketio ./my-api/chat.yml --env local
apinata socketio ./my-api/chat.yml --no-messages --emit-ack 'join=["lobby"]' --count 1
apinata socketio ./my-api/chat.yml --namespace /admin --follow --json > admin.jsonl
```

### gRPC calls

`apinata grpc REQUEST` calls the method of a saved gRPC request and prints the
call until it ends. The URL, metadata and messages resolve as `run` would
resolve them, with `--env`, `--no-env`, `--env-var` and `--no-keychain`, and
the proxy and certificate flags work as for other commands. `--http-version`
is refused, since gRPC always runs over HTTP/2. An OAuth 2.0 token is fetched
first, so it is sent with the schema request too.

The method's schema comes from the request's `.proto` file, read with the
collection's import paths, or from the server's reflection when the request
names no file. The method's shape (unary, client, server or bidirectional
streaming) is taken from that schema, not from the saved request. `--list`
prints each method the schema offers as `PATH KIND`, one per line, and calls
nothing; it works even when the request has no method chosen yet.

With no `--message` or `--data`, a unary or server-streaming method sends the
first saved message that is not blank, and a client or bidirectional
streaming method sends every saved message that is not blank, in file order.
`--message TITLE` sends the saved message with that title and `--data JSON`
sends that JSON, with variables expanded; both can be repeated, and then only
those are sent: the titled messages in the order given, then each `--data`.
A message is a JSON object, except for a method whose input is a well-known
type written in JSON as something else: a `Timestamp` or `Duration` is a
string such as `"2026-01-01T00:00:00Z"` or `"1.5s"`, a `FieldMask` a string of
paths, a wrapper such as `Int64Value` a bare value, a `ListValue` an array and
a `Value` any JSON, and the example message for such a method takes that form.
A unary or server-streaming method takes exactly one message, so more than
one exits 3, as does an empty or unknown title or a request with nothing to
send. After
the last message the request stream is closed. A message that does not
resolve or does not fit the method's input type stops the sends and cancels
the call, so nothing after it reaches the server. Scripts and assertions
saved on the request do not run on a single call, and `grpc` says so on
stderr; `apinata run` runs them, as
[gRPC hooks and checks](#grpc-hooks-and-checks) describes.

`--max-time S` is the call's deadline, sent to the server; without it the
call runs until the server ends it or you press Ctrl+C. Ctrl+C at any point
stops `grpc`, cancels the call and exits 130.

Each event is one line on stdout: the local time, a marker and the text. `*`
is a call event (`connecting` with the URL and method, `headers`, and
`status` with the status name, its message and any trailing metadata), `>` a
message sent, `<` a message received and `!` an error. A cut message ends
with `[cut, N bytes]`. With `--json` each event is one JSON object instead,
with `seq`, `at`, `data`, `size`, `truncated` and `kind` (`connecting`,
`headers`, `sent`, `received`, `trailers` or `error`), plus the fields of its
kind, and `--list --json` prints one object of services and their methods. If
events arrive faster than they can be kept and the oldest are dropped, one
line says how many (`{"dropped": N}` with `--json`). Once the call has
started, the last line on stderr names how it ended and how many messages arrived: the status, such as
`ended: OK (3 received)`, the status the server sent even if it ended the
call early, `ended: error (N received)` when a message of ours failed to send
or the call failed without a status, or `ended: interrupted (N received)`
after Ctrl+C. If the server had already ended the call when a message of ours
failed, its status stands and the line says so, as in
`ended: OK (2 received, a message failed)`. If `grpc` fails before the call starts, such as when the schema
cannot be loaded, stderr ends with an `error:` line instead. A reader that goes
away, as with `| head`, ends the run quietly with no `ended:` line, and Ctrl+C
during `--list`, or before the call has started, prints `stopped: interrupted`. `grpc` exits 0 when the call ends with status OK and no message failed,
2 for any other status or failure, a failed message included, and 3 for a usage or collection error; the
[exit code table](#exit-codes) has the details.

```sh
apinata grpc ./my-api/greet.yml --list
apinata grpc ./my-api/greet.yml --env local --message hello
apinata grpc ./my-api/chat.yml --data '{"text":"hi"}' --json > chat.jsonl
```

### gRPC hooks and checks

In `apinata run`, the app's runner and the MCP server's `run_folder`, a gRPC
request runs its own scripts around the call. Collection and folder scripts do
not run on it.

- A `grpc:before-call-start` script runs before the token fetch and the call.
  It can edit the metadata the call sends, skip the request with
  `bru.runner.skipRequest()`, or stop it by throwing, and then nothing is sent.
  Variables it set before throwing are kept.
- A `grpc:after-call-end` script runs once the call has ended with a status,
  then the assertions, then the `tests` script.

Hooks see the call as `bru.grpc.request` and `bru.grpc.response` (there is no
`req` or `res`). `bru.grpc.request` has `url`, `method`, `methodType`, `name`,
`protoPath`, `authMode`, `metadata` and `messages`, the messages sent so far.
Before the call, `url` and metadata values are the templates before variables
are filled in, and the metadata list takes `upsert`, `add`, `remove` and
`clear`; after the call it is read-only. `bru.grpc.response` exists after the
call, with `statusCode`, `statusText` (the status message), `messages` (those
received), `metadata`, `trailers` and `duration` in milliseconds.

Assertions read the call through the usual names: `res.status` is the gRPC
status code (0 to 16), `res.statusText` the status message, `res.headers` the
response metadata, `res.body` a JSON array of the received messages (even for
a unary call), `res.trailers` the trailing metadata and `res.responseTime` the
call's duration. Read one metadata entry by its lowercase name, as in
`res.trailers['x-why'] eq 'gone'`; a missing entry is undefined, so the
assertion fails. Repeated entries are joined with `, `, a `-bin` value
compares as its base64 text, and the transport's own `grpc-` entries are left
out (use `res.status` and `res.statusText`). A value that matches a secret is
masked before assertions see it, so it compares as the masked text. Any other
left-hand side is skipped.

When an assertion or test gave a pass or a fail, those results alone decide the
request, so `res.status eq 5` can pass a call that ended NOT_FOUND. When none
did, a status other than OK fails it. `--no-scripts` runs the assertions only.

Per-message hooks (`grpc:before-message-send` and `grpc:after-message-receive`)
don't run in collection runs, and the report row says so in a warning.

### MCP requests

`apinata mcp-call REQUEST` connects to a saved MCP request, over HTTP or by
starting its local command (stdio), and lists what the server offers or calls
its tools. The URL, headers, command, arguments and env vars resolve as `run`
would resolve them, with `--env`, `--no-env`, `--env-var` and `--no-keychain`,
and the proxy and certificate flags work as for other commands.
`--http-version` is refused, since the MCP session picks its own transport.

Run with no step flags, `mcp-call` only lists: the server's tools, resources
and prompts. It never calls a tool unless asked, since a call can change
things on the server. `--list` asks for the list together with calls.
`--call TITLE` runs the saved call with that title, and can be repeated to run
several in the order given. `--tool NAME` calls a tool by name with the
arguments in `--args JSON`, a JSON object, or `{}` without `--args`; `--args`
needs `--tool`. The steps always run in one order: the list, then each
`--call`, then `--tool`. Arguments, saved and typed, resolve variables as the
request does. A secret in call arguments is sent to the server as is, and
output shows it as `[redacted]`. When the request has no before-connect,
after-call or tests script of its own, or with `--no-scripts`, every call resolves before anything connects, so an
unknown variable exits 2 and arguments that are not a JSON object exit 3
without reaching the server. With such a script, each call resolves when it
runs, so a later call can use a variable that an earlier call's script set, and
a call that does not resolve fails with the same codes after the earlier steps
ran. An empty `--tool` name or an unknown `--call` title also exits 3. A tool
the server does not list is not called: the step fails with `the server offers
no tool`. A failed resources or prompts list or a failed call does not stop the
run: the remaining steps run, and the exit code is 2 if any failed or a tool
returned an error. The tools list is different: the session fetches it as it
connects, so when it fails the session ends with one error line and exit 2, and
nothing is listed or called. A server that declares no tools still connects;
its other lists print, and every call fails without being sent.

Each call's answer is judged by the request's assertions, after-call script
and tests, as `run` judges a reply; a `--tool` call is judged by them too. In
a script the answer is `bru.mcp.response`. The results print as one report
after the last step, with the totals as in `run`. With `--json` there is no
text report: a `checks` line follows each judged call's `result` line
instead. A request with no checks prints only the calls. A failed test or
assertion exits 1, and a step that failed or a check that errored exits 2.
Scripts run by default; `--no-scripts`, `--script-timeout`, `--allow-packages`,
`--allow-fs` and `--allow-fs-write` work as for `run`. The before-connect
script runs before anything resolves or connects, so it can set the variables
the URL, headers or command use; it can skip the request with
`bru.runner.skipRequest()`, which connects nothing and exits 0; what the script
logged or tested before skipping still prints. The after-close
script runs once the session has ended; its output and tests join the last
call's row, or a row of their own when the run only lists. A before-request
script does not run, and the report says so. An OAuth 2.0 request fetches its
token before connecting when none is cached, as `run` does; a fetch that fails
exits 2 without connecting.

A stdio request runs a command on this machine, so `mcp-call` first prints the
resolved command on stderr: the program and arguments, the working directory
and one line per env var, with values that come from secrets shown as `****`.
With a before-connect script the block shows the command as the script left it,
printed after the script ran.
It starts the command only with `--allow-stdio`; without it, `mcp-call` stops
after the command block and exits 3. That happens before any script runs, and
the block is shown only when the command resolves without the script. A secret
may feed only an env var: if the stdio command, one of its command-line
arguments or its working directory reads one, `mcp-call` refuses it with
exit 3.

Lists and call results go to stdout as text: a `tools:`, `resources:` and
`prompts:` section, then a `# TITLE (tool NAME)` header and its content for
each call. A call's content prints once its checks have run. The `connected:`
line and every error go to stderr, and a tool
error also prints `error: NAME returned a tool error`, where NAME is the saved
call's title, or the tool name for `--tool`. With `--json` each step is one
JSON object per line on stdout, with a `type` of `server`, `tools`,
`resources`, `prompts`, `result`, `checks` or `error`; a tool error is a
`result` with `is_error` set. A run that only lists prints one `checks` line
with `title` and `tool` null when its session scripts logged or tested, and
also when the request has a before-request script, which the line reports as
not run. Errors
from resolving, refusals, the command
block and a failed connect stay plain lines on stderr, even with `--json`.
Secret values of four or more characters are replaced by `[redacted]` on either
stream, so a server that echoes a secret back does not print it. Ctrl+C at any
point stops `mcp-call`, ends the session (stopping a stdio command) and exits
130. The codes are in the [exit code table](#exit-codes).

```sh
apinata mcp-call ./my-api/tools.yml --env local
apinata mcp-call ./my-api/tools.yml --call 'Search issues' --json
apinata mcp-call ./my-api/local.yml --allow-stdio --tool echo --args '{"text":"hi"}'
```

### Code generation

`apinata gen` prints one request as code for curl, HTTPie, wget, Python
requests, Python http.client, JavaScript fetch, Node axios, Node http, Go,
PowerShell, PHP, Ruby, Rust, Java, Kotlin (OkHttp), C# or Swift, without
sending it. The `raw-http` target prints the
HTTP/1.1 message itself, as it goes on the wire, which is handy in a bug
report:

```sh
apinata gen ./my-api/users/get-user.yml --target python-requests --env local
```

For a [Unix socket](#unix-sockets) URL, the curl target, like the app's Copy as
curl, names the socket with `--unix-socket` and puts the request path on a
`http://localhost` URL.

### GraphQL schema

`apinata graphql schema` fetches a GraphQL request's schema by introspection,
resolving the request as `run` would send it, and prints the answer as JSON or,
with `--format sdl`, as an SDL document. `--output` writes it to a file:

```sh
apinata graphql schema ./my-api/graphql/users.yml --env local --format sdl --output schema.graphql
```

### GraphQL queries

`apinata graphql fmt` formats a query file (`.graphql` or `.gql`) or a GraphQL
request's query in place; `--check` writes nothing and exits 1 if the file
would change. `{{variables}}` in the query are kept as written:

```sh
apinata graphql fmt ./my-api/graphql/users.yml --check
```

`apinata graphql validate` checks a query and prints one line per finding:
its position, `error`, `warning` or `info`, and the message. Without
`--schema-file` only syntax is checked; with it, given as SDL or an
introspection JSON answer, fields, arguments and types are checked too, and
uses of deprecated fields and enum values are warned about. It exits 1 when
any finding is an error:

```sh
apinata graphql validate ./my-api/graphql/users.yml --schema-file schema.graphql
```

### OAuth 2.0 and scripts

OAuth 2.0 requests with the client credentials or password grant fetch their token on the first run and reuse it from an encrypted cache while it is valid; `--refetch-tokens` fetches new ones:

```sh
apinata run ./my-api --env staging --refetch-tokens
```

An expired token is refreshed first when automatic refresh is on and it came with a refresh
token. If the provider refuses the refresh token, for example with `invalid_grant`, it is
dropped: a new token is fetched, or, with automatic fetching off, the expired token is sent with
a warning. If the refresh fails for another reason, the request is not sent, the error says why
and the refresh token is kept, so the next send tries again. That covers a variable that is not
defined, an address that cannot be reached, a provider that is down or busy (429 or 5xx),
wrong client credentials (`invalid_client`) and an answer that is no token answer at all, such
as a 404 page or a redirect. If that last one keeps coming back, correct the refresh token URL
or turn automatic refresh off. To skip the refresh once, use Get token in the app or
`--refetch-tokens`.

`apinata oauth2 status` lists the cached tokens of a collection, one line each: where the auth
is defined (a request, a folder or the collection), the grant, when the token expires or that it
has, its scope and whether a refresh token came with it. Token values are never shown.
`apinata oauth2 clear` forgets them, so the next run fetches new ones; clearing nothing is not an
error. Both take a request or folder path to act on just that item's auth, `--env` and
`--global-env` for tokens fetched with an environment or a global environment, and
`--format json`:

```sh
apinata oauth2 status --collection ./my-api --env staging
apinata oauth2 clear users/get.yml --collection ./my-api --env staging
```

Collection, folder and request scripts run by default, and their `test()` results
and `console` output appear in the report; `console.table` prints its first 100 rows as an
aligned table. `--no-scripts` turns them off, and
`--script-timeout <SECS>` sets how long one script phase may take (default 30):

```sh
apinata run ./my-api --no-scripts
```

A `queueMicrotask` callback that throws does not end the script: the error appears as a
console error line, `Uncaught <error>`, and the script carries on. A callback that runs out of
time or memory, or builds a string past its maximum length, still ends the script.

`try`/`catch` stops most errors the script engine raises, a stack overflow included. It does
not stop a string growing past its maximum length, and it usually does not stop running out
of memory: both end the script. Two cases of running out of memory can be caught. With no
memory left to describe the failure, `catch` receives a plain `null`, and a regular expression
too large to compile throws `SyntaxError: out of memory`. In a promise that nothing handles,
either one is dropped like any other rejection. A script that carries on after one is still
held to its memory limit.

Scripts can `require("crypto")` for Node's hashes and HMACs, random bytes, `pbkdf2` and `scrypt`, AES-CBC, AES-CTR and AES-GCM ciphers, RSA (PKCS#1 v1.5 and PSS), ECDSA (P-256, P-384 and P-521) and Ed25519 signatures, and `KeyObject`s made from PEM, DER or JWK keys (RSA, P-256, P-384, P-521 and Ed25519; `export({ format: "jwk" })` too). RSA-PSS keys open from PEM or DER, encrypted or not, and report their hash, MGF1 hash and salt length in `asymmetricKeyDetails`; they sign and verify only within those parameters, as in Node, and have no JWK form. Encrypted PKCS#8 private keys open with `passphrase`, if they use PBES2 with PBKDF2 (SHA-1 or SHA-224 to SHA-512) or scrypt and AES or 3DES (DES-EDE3-CBC); other schemes, including Camellia and legacy `Proc-Type` PEM, are refused by name. `export({ format: "pem", type: "pkcs8", cipher, passphrase })` writes encrypted PKCS#8 with PBES2, PBKDF2-HMAC-SHA256 and AES-128, AES-192 or AES-256 in CBC mode, as Node does; other ciphers are refused by name. Key derivation cannot be stopped by the script timeout once it starts, so it is capped: PBKDF2 takes at most 10,000,000 iterations, and iterations x ceil(key length / digest length) must be at most 16,777,216; scrypt needs N x r x p at most 33,554,432 and `maxmem` at most 256 MiB; derived keys are at most 65,536 bytes. An encrypted key whose file asks for more is refused before any derivation. RSA-PSS signatures made with a plain RSA key and no `saltLength` use a salt as long as the digest; RSA-PSS keys salt as Node does. Other members throw an error that names them, and `require("crypto-js")` covers more algorithms.

Requests that scripts send can carry and read binary data. `fetch`, `axios` and
`bru.sendRequest` take an `ArrayBuffer`, a typed array or a `Buffer` as the body;
`node-fetch` responses have `buffer()`, `arrayBuffer()` and `blob()`, and `axios` and
`bru.sendRequest` return a `Buffer` with `responseType: "arraybuffer"` (`"stream"` is
refused). A body over 10 MiB is refused either way.

### Packages and files in scripts

Scripts cannot load the collection's own packages or touch its files until you
allow it for that collection. In the desktop app, a collection's Script trust
settings have Load packages from node_modules and Read files in this
collection. With file access on, Write folder's Choose folder picks the one
folder scripts may write in, and Clear takes it away. `apinata run` grants the
same for one run with `--allow-packages`, `--allow-fs` and
`--allow-fs-write <DIR>`:

```sh
apinata run ./my-api --allow-packages --allow-fs-write data
```

With packages allowed, `require("name")` loads a CommonJS package from the
collection's `node_modules` folder; a package that ships only ES modules is
refused. The modules Apinata bundles, such as `crypto`, `lodash`, `path`, `fs`
and `node-fetch`, always load the bundled copy, even when `node_modules` holds a
package of the same name.

With file access allowed, `require("fs")` reads any file in the collection
except names starting with a dot, with paths relative to the collection root.
Scripts may create, change and delete files only inside the write folder. That
folder must already exist inside the collection, and it cannot be the collection
root. It cannot be, or sit inside, a folder whose name starts with a dot, nor
`node_modules` or `environments`. No folder on its path inside the collection
may be a symbolic link. `--allow-fs-write <DIR>` takes the folder relative to
the collection root and refuses an absolute path. The folder is checked again
whenever scripts run, so one that was deleted or replaced by a link since it was
chosen leaves scripts able to read only. A write that would put a secret value
in a file is refused, as is one that would put it in a file or folder name or
complete it across appends. Writes are also refused in parallel runs and load runs,
where a refused write errors its request even if the script catches it; reading
still works there. `apinata run --users` warns when `--allow-fs-write` is given,
since it has no effect there.

When a script is refused something it was not allowed, the app shows a notice
under the response with a Script settings link that opens the collection's
Script trust settings, and `apinata run` names the flag that would allow it.
Over the MCP server scripts get neither packages nor file access, whatever the
collection's settings say.

The app gives a script packages and file access only once you have accepted its
exact text: by typing and saving it in the app, or by answering a question
before a send. When a script, or a module it loaded before, has changed since,
the app lists what changed and asks before the send. Run with packages and
files accepts it; Run without them runs the scripts with neither, and is the
default. A module loaded for the first time is accepted without asking and
remembered. `apinata run` keeps using its flags and never asks.

### JWT Bearer auth

A request, folder or collection with `type: jwt` auth signs a fresh token on every send and
sends it as a bearer token:

```yaml
auth:
  type: jwt
  algorithm: RS256            # HS, RS and PS 256 to 512, ES256, ES384 or ES512
  secret: "{{jwt_secret}}"    # HS only; secretBase64: true decodes it first
  privateKey: {type: text, value: "{{jwt_key}}"}   # RS, PS and ES; type: file reads a PEM file
  headers: '{"kid":"k1"}'     # optional extra header keys
  payload: '{"sub":"{{user}}"}'
  expiresIn: 300              # optional; adds iat and exp when the payload has neither
  placement: header           # header or query
  headerPrefix: Bearer
  queryParamKey: token
```

Variables are filled into every field before anything is signed, so `apinata check` names each
one a request needs. The payload must be a JSON object once filled. The token's `alg` always
comes from `algorithm`. Keys are PEM: PKCS#8, PKCS#1 or SEC1, and a `type: file` path is
relative to the collection root. In the header the token replaces any `Authorization` header the
request has; in the query it replaces a parameter with the same name. An empty secret or key, a
key that does not match the algorithm, an unknown algorithm or a payload that is not a JSON
object stops the request before it is sent, and the error never shows the payload, key, secret
or the value an `algorithm` variable held. The token, the secret and the key are hidden in
history, reports and the Timeline.

`apinata item request` and `item folder` set it with `--auth-json`, and MCP's `update_request`
and `update_folder` take the same shape, which `read_request` and `read_folder` show. Keys are
snake_case and every one is given, with `null` for no key and for the default prefix:

```sh
apinata item request users/get.yml --auth-json '{"type": "jwt", "algorithm": "HS256",
  "secret": "{{jwt_secret}}", "secret_base64": false, "private_key": null, "headers": "",
  "payload": "{\"sub\":\"me\"}", "expires_in": "300", "placement": "header",
  "header_prefix": null, "query_param_key": "token"}'
```

`private_key` is `{"type": "text", "value": "{{jwt_key}}"}` or `{"type": "file", "value":
"keys/k.pem"}`. Values are written into the file as given, so keep the secret and key in an
environment (`apinata env set --secret`) and refer to them as `{{name}}`.

### Hawk auth

A request, folder or collection with `type: hawk` auth signs every hop with a Hawk
`Authorization` header:

```yaml
auth:
  type: hawk
  authId: dh37fgj492je
  authKey: "{{hawk_key}}"
  algorithm: sha256           # sha256 or sha1
  ext: ""                     # optional application data
  app: ""                     # optional; dlg is sent only with app
  dlg: ""
  nonce: ""                   # blank makes a fresh one per hop
  timestamp: ""               # blank uses the current time
  includePayloadHash: false   # true also signs the body and its Content-Type
```

The MAC covers the method, path and query, host and port, so a redirect is signed again; a hop
to another origin is signed only when `forwardAuthorizationHeader` is on. A blank id or key, an
unknown algorithm, a timestamp that is not a whole number or an attribute outside printable
ASCII stops the request before it is sent, and the error never shows the key. The key, the
header and its MAC are hidden in history, reports and the Timeline. Postman, Insomnia and
Hoppscotch Hawk auth import as this kind, and Postman export maps it back.

`--auth-json` and MCP take every field in snake_case:

```sh
apinata item request users/get.yml --auth-json '{"type": "hawk", "auth_id": "dh37fgj492je",
  "auth_key": "{{hawk_key}}", "algorithm": "sha256", "ext": "", "app": "", "dlg": "",
  "nonce": "", "timestamp": "", "include_payload_hash": false}'
```

### Atlassian ASAP auth

A request, folder or collection with `type: asap` auth signs a short-lived token on every send
and sends it as `Authorization: Bearer <token>`:

```yaml
auth:
  type: asap
  algorithm: RS256            # RS, PS or ES with 256, 384 or 512
  issuer: svc/client
  audience: svc/server
  keyId: svc/client/key1      # blank takes the kid of a data URI key
  subject: ""                 # blank sends the issuer
  expiresIn: ""               # seconds; blank is 3600
  additionalClaims: ""        # JSON object text; its claims win over the standard ones
  privateKey: "{{asap_key}}"
```

The token's header carries `alg` and `kid`, and its claims are `iss`, `sub`, `aud`, `iat`,
`exp` and a fresh `jti`. The private key is PEM text (PKCS#8, PKCS#1 or SEC1, with line breaks
or literal `\n`), a `data:application/pkcs8;kid=...;base64,...` URI or bare base64 DER. It is
always inline, never a file path, so keep it in an environment secret and refer to it as
`{{name}}`. One hour is the longest lifetime most ASAP servers accept, so a server with a
skewed clock may want a shorter `expiresIn`.

A blank issuer, audience, key id or key, an unknown algorithm, an expiry that is not a whole
number or claims that are not a JSON object stop the request before it is sent, and the error
never shows the key. The key and the token are hidden in history, reports and the Timeline, and
a redirect to another origin drops the header unless `forwardAuthorizationHeader` is on.
Postman and Insomnia ASAP auth import as this kind (Insomnia's as RS256 with a ten-minute
expiry), an imported key goes to the keychain, and Postman export maps it back.

`--auth-json` and MCP take every field in snake_case:

```sh
apinata item request users/get.yml --auth-json '{"type": "asap", "algorithm": "RS256",
  "issuer": "svc/client", "audience": "svc/server", "key_id": "svc/client/key1",
  "subject": "", "expires_in": "", "additional_claims": "", "private_key": "{{asap_key}}"}'
```

### Team servers

`apinata team` signs in to a self-hosted team server the way the desktop app
does, and both share the sign-in: the token is kept in the system keychain and
the account in the same team file, so signing in from either works for both.

```sh
printf '%s\n' "$TEAM_PASSWORD" | apinata team sign-in https://team.example.com --username ada
apinata team sign-in https://team.example.com --sso
apinata team status
apinata team status https://team.example.com --format json
apinata team sign-out https://team.example.com
```

The password is read from stdin, or from a hidden prompt in a terminal, and is
never taken from the command line or an environment variable. `--sso` prints
the address to open in a browser and the local port it waits on, opens the
address in your default browser, then waits up to five minutes. If no browser
can be started it says "could not open a browser; open the address above" and
keeps waiting. It only prints the address, opening nothing, with
`--no-browser`, when `CI` is set, on Linux and BSD when neither `DISPLAY` nor
`WAYLAND_DISPLAY` is set, and on macOS and Windows when `SSH_CONNECTION` is
set; an empty variable counts as unset. Ctrl+C at the password prompt or
during the sign-in cancels it, exits 130 and keeps nothing. Signing in
on another machine over SSH, forward the printed port first, for example
`ssh -L 53682:127.0.0.1:53682 build-box`, then open the address in your local
browser.

When the browser cannot reach the waiting port, for example because it runs on
another machine, paste the address the browser ended on (it starts with
`http://127.0.0.1:`, or `http://[::1]:` on a machine without IPv4 loopback, and
ends in `/callback?...`) into the terminal within a minute and press Enter; the
first valid answer, pasted or from the browser, signs you in. A pasted address
must be this sign-in's own: the same scheme, host, port and path, and the state
it was started with. Otherwise the command says why, for example "that address
belongs to another sign-in", and keeps waiting. Lines over 8 KiB are refused,
and the end of input stops only the pasting, not the wait. Run as a background
job (`&`), the command does not offer the paste and waits for the browser only.
The pasted text is shown as you type; the code in it is single-use, expires
after a minute and only works with a key that never leaves the command.

`status` checks each kept sign-in with its server and exits 1 when one is
signed out or has expired; an expired sign-in is reported without asking the
server, as `the sign-in to <server> has expired; run "apinata team sign-in
<server>"`. As in the app, a token the server no longer accepts is forgotten,
while the account stays listed as signed out, and the name the server gives
is kept. `sign-out` revokes the token on the server, then forgets it.
With `--no-keychain`, `sign-in` and `sign-out` refuse to run, so a token is
never forgotten here while it still works on the server, and `status` shows
only the kept account and its expiry. Tokens and token ids are never printed,
and hidden characters in what the server sends are shown as `\u{...}` escapes.

A CI job has no keychain, so it passes a team token in two environment
variables instead:

```sh
export APINATA_TEAM_SERVER=https://team.example.com
export APINATA_TEAM_TOKEN="$CI_TEAM_TOKEN"   # from the CI system's secret store
apinata team status --no-keychain
```

The token goes only to the server whose address equals
`APINATA_TEAM_SERVER`, and for that server it wins over the keychain, which is
not opened for it; other servers use their kept sign-ins as before. `status`
needs no sign-in on the machine, reports the user as `(token from
APINATA_TEAM_TOKEN)` (`"source": "environment"` in JSON), and a token the server
refuses exits 1 without changing the keychain or the team file. `sign-out`
refuses for that server, since the token comes from the environment, and
`sign-in` ignores both variables. An empty variable counts as unset. A token
without `APINATA_TEAM_SERVER`, a value that is not a token or an address, or a
plain `http://` address to another machine, exits 3 before any request, naming
the variable but never its value; use `https://`. The token is kept out of
`{{process.env.*}}` and scripts in any letter case, so
`{{process.env.APINATA_TEAM_TOKEN}}` is an undefined variable, and out of every
program the CLI starts, git included. The desktop app never reads either
variable, but if it is started from a shell that holds the token, the browser
or system app it opens a link or file with can inherit it.

To get a token for CI, have a server admin create a dedicated user with only
the grants the job needs, sign in as that user, and mint a personal access
token with the server's `POST /api/v1/tokens` (`{"name": "ci", "expires_at":
...}`). The token is shown once; store it in the CI system's secrets, and
revoke it on the server when the job no longer needs it.

### Timeouts, streams and body size

`--timeout <SECS>` caps every request's timeout for the run. The lower of the
request's own `timeout` setting and the flag wins, so a request with a shorter
timeout of its own keeps it, and a request with none gets the cap. A request that
hits the cap fails with an error that names the run-wide timeout, and the run exits
with code 2:

```sh
apinata run ./my-api --timeout 10
```

An event-stream response (`text/event-stream`) is read as it arrives and shown as received.
`--stream-max-time <SECS>` (default 30) and `--stream-max-events <N>` (default 10000) bound it,
and 0 means no limit. Reaching a bound is a normal end: the run continues, a note goes to stderr,
and assertions run on what arrived. The JSON report gains `streamEnd` (`closed`, `time_limit`,
`event_limit`, `idle_timeout`, `body_cap` or `error`) for a streamed response:

```sh
apinata run ./my-api --stream-max-time 5 --stream-max-events 100 --format json
```

A response body is cut after `--max-body-bytes <BYTES>` (default 10 MiB, 0 means no limit); a
cut body prints one note on stderr and assertions run on what was kept. In the desktop app the
notice for a cut response offers `Download full response`: it sends the request again (its
scripts run again, and a method other than GET, OPTIONS or HEAD asks first) and saves the whole
body to a file you pick. Cancel stops it and removes the partial file.

### Reading responses

To read a response, as with `curl -i`, add `-i` (`--show-response`): each response prints its
status line, headers, a blank line and the body on stdout, and the verdicts move to stderr. On a
terminal JSON is indented; piped, the bytes are left as received. `--body` prints only the
bodies, so it pipes into `jq`; with several requests the bodies follow one another unseparated.
`-o <PATH>` writes the body bytes exactly as received to a file (the last request's), or one
`NNN-<request>.body` per request when the path is an existing directory or ends in `/`. The file
is complete even past `--max-body-bytes` (stdout stays capped), and a failed transfer leaves no file. `-o -` is not stdout; it names a file called `-`. A
binary body never reaches a terminal; a size line stands in for it. Secret values are scrubbed
from what prints, but not from `-o` files. With `--format json`, `-i` adds a `response` object
(`status`, `headers`, `body`, `body_size`, `truncated`) to each result instead. Exit codes do not
change (see [exit codes](#exit-codes)).

That JSON also goes to a `--reporter-json` file, so a CI artifact can carry what the server
sent. `--report-omit-headers` removes the `headers` key, `--report-omit-header <NAME>` (repeatable,
matched in any case) removes one header, and `--report-omit-body` removes the `body` key while
`body_size` and `truncated` stay. Secrets are still scrubbed from what is left. The JUnit and HTML
reports never hold headers or bodies, and the plain `-i` and `--body` output is unchanged. An empty
or malformed header name exits 3. Assertion values, console lines and error messages can still
quote parts of a body:

```sh
apinata run ./my-api -i --format json --reporter-json report.json --report-omit-body --report-omit-header x-request-id
```

`--filter <EXPR>` narrows what `--body` or `-i` prints (also on `apinata send`): a JSONPath
(RFC 9535) for a JSON response, an XPath 1.0 for an XML one, chosen by the content type. A path
that can match only one value, such as `$[0].name`, prints that value; any other JSONPath prints
the matches as an array (`[]` for none), and an XPath prints one node per line. The filter runs
after secrets are scrubbed and leaves `-o` files whole. A bad expression, or `--filter` with
`--format json`, exits 3 before any request; a body that is neither JSON nor XML fails that
request's output with exit 3:

```sh
apinata run ./my-api/users/list.yml --body --filter '$[0].name'
apinata run ./my-api/users/get.yml --body | jq .id
apinata run ./my-api/users/get.yml -i
apinata run ./my-api/avatar.yml -o avatar.png
```

## Mock server

`apinata mock` serves the saved examples of every request in a collection over
HTTP, so a front end can be built before the real API exists:

```sh
apinata mock ./my-api --env staging
apinata mock ./my-api --port 4010 --delay 200
```

The first line on stdout is `Listening on http://127.0.0.1:<port>`. The server
listens on loopback only, unless `--allow-non-loopback` is given with `--bind`.

When a request matches a route, the example is chosen by the
`x-mock-response-name` or `x-mock-response-code` header, then by the query
parameters recorded in the example, then the first example is used. A request
that matches nothing answers 404 with a JSON trace of what was tried.

A route with path parameters fills them into the example: for `/users/:id`, each
`{{id}}` in the example's body and header values becomes the matched segment
(percent-decoded); when a route repeats a name, the first segment's value is
used. Other names stay as written, and environment variables are never filled
in, so secrets cannot leak into a response. Binary bodies are served unchanged.

Random values such as `{{$guid}}`, `{{$randomEmail}}` or `{{$timestamp}}` in an
example's header values or text body get fresh values on every hit.

### Fault scenarios

A fault scenario (a fault profile) makes the mock slow, flaky or rate limited,
or has it drop the connection, so a front end can be tried against those cases. Declare them in
`opencollection.yml`:

```yaml
extensions:
  apinata:
    mockScenarios:
      - name: flaky
        latency: {min: 100, max: 800}      # milliseconds, drawn evenly; min = max is fixed
        errors: {status: 503, percent: 20} # status 400 to 599, percent 0 to 100 (decimals allowed)
        rateLimit: {limit: 10, window: 60} # requests per window of seconds
        disconnect: {percent: 5, mode: reset, afterBytes: 10} # see below
        routes: ["GET /users/:id"]         # optional; leave out to cover every route
```

Every part is optional. `latency` is at most 300000 ms, and `window` runs from
1 to 86400 seconds; a scenario with a value outside these limits, an unknown
key or a repeated name is invalid, reported as a warning at start, and cannot
be selected. `routes` entries are written as the route list shows them, a
method and a path template.

`apinata mock ./my-api --scenario flaky` runs every request under `flaky`; a
request's `x-mock-scenario: <name>` header picks another one for that request.
A header that names an unknown or invalid scenario, or is empty, gets 400 with
the usable names. `--seed <N>` makes the random draws repeat from run to run.

Each request goes through the rate limit first, then one draw that decides
between an error, a dropped connection and the normal answer, then the
latency, which is added to `--delay`. Past the limit the answer is 429 with a
`Retry-After` header in whole seconds until the window ends. An injected error
replays the route's own example with that status when it has one, and
otherwise answers a JSON body naming the scenario. The log line ends with what
the scenario did, for example `[flaky: 503 injected, +420ms]`.

`disconnect` ends the connection instead of answering, for `percent` of the
requests (0 to 100, decimals allowed). `mode: close` closes it the ordinary way
and `mode: reset` resets it, which clients report as "connection reset by
peer". Without `afterBytes` nothing is sent at all. With it, the status line
and headers go out with the full `Content-Length`, then that many bytes of the
body, and then the connection ends. The count stops one byte short of the
body's end, so the answer is never whole. An answer with no body to cut (an
empty example, a HEAD request, a 2xx answer to CONNECT, a 204 or 304) is sent whole and the connection
closed after it, in either mode. A client that reads so slowly that the bytes
cannot be handed over within five seconds is dropped then, with fewer bytes
than asked for. `errors.percent` and
`disconnect.percent` share the requests, so together they may be at most 100.
A request past the rate limit gets its 429, not the drop, and the latency
still comes first: latency with a disconnect stalls and then drops, and
latency alone is the way to answer very late. The log line says
`closed before answering`, `reset before answering` or, for a cut body,
`reset after 10 of 512 body bytes`, next to the status that would have been
sent.

Three things to know when testing against a dropped connection. Apinata's own
client, like curl and browsers, sends a GET or another idempotent request a
second time when a connection it was reusing drops before any answer, so one
send can show as two calls in the log, and with a `percent` under 100 the
second may succeed; a POST is never sent twice. After a reset, a client may
have received fewer body bytes than the log says were sent, since a reset
lets the system throw away bytes that were still on their way; on Windows
this can turn a cut body into a plain connection error. And a client that
pipelines requests may see a reset where a close was asked for, and may lose
the end of an earlier answer it had not read yet.

Rate-limit counters live in memory, so restarting the server resets them. The
desktop app's reload keeps a scenario's counter while its definition is
unchanged; if the reload removes the selected scenario, the selection is cleared
with a warning.

Examples are read once at start, so restart the server to pick up edits. Press
Ctrl+C to stop it. The desktop app's mock server reloads edits on its own (see
[Desktop app](#desktop-app)).

### Connection limits and timeouts

The server keeps at most 1024 connections open at once; `--max-connections <N>`
(at least 1) changes that for `apinata mock`, while the desktop app and `mock_start` always
use 1024. A connection past the limit is accepted and closed at once without an
answer, so the client sees the connection closed or reset right away rather
than a hang. On stop, `apinata mock` prints `N connections refused at the limit
of M` on stderr when any were.

A connection that has not sent a complete request head within 30 seconds is
closed without an answer. The same 30 seconds apply between requests on a
kept-alive connection, so an idle one is closed too. A request body that has
not arrived in full within 30 seconds is answered 408 and the connection
closed; the log line reads `408 (body timed out)`. Neither wait cuts a delay:
an answer that `--delay` or a scenario's latency holds back still goes out.

An answer the client stops reading is given up on. Once the server has not been
able to send a single byte of it for 60 seconds, it closes the connection, so a
client that asks for a large answer and never reads it cannot hold a connection
for good. A client that reads slowly but keeps reading gets the whole answer,
and a delay never counts toward the 60 seconds. On stop, `apinata mock` prints
`N answers dropped because the client stopped reading` on stderr when any were.

## Capturing traffic

`apinata capture` runs a recording proxy on your machine, prints what passes
through and, on Ctrl+C, saves it as a HAR file you can import as a collection.
It has two modes. As a forward proxy it records plain HTTP; HTTPS passes
through as a tunnel and is not recorded unless intercepted (`--intercept`,
below). As a reverse proxy in front of one API (`--upstream`) it records that
API in clear, HTTPS included:

```sh
apinata capture
apinata capture --upstream https://api.example.com --port 9000
apinata capture --intercept api.example.com,auth.example.com
```

Forward mode: set `http://127.0.0.1:8888` as the client's HTTP proxy. Reverse
mode: point the client's base URL at the printed address. The first line on
stdout is `Capturing on http://<addr>`; `--port 0` picks a free port and prints
it there. The proxy listens on loopback by default. `--bind` with an address
that is not loopback needs `--allow-non-loopback`, and even then only clients
on local network addresses are served.

Each recorded exchange prints one line, `METHOD URL -> STATUS (N ms)`,
followed by `: ERROR` when forwarding failed (the status is then 502). A closed tunnel
prints the bytes it carried and is marked not recorded, and a request the proxy
refuses, such as one aimed back at the proxy itself, prints `refused PEER:
REASON`. Warnings go to stderr.

The file is `capture.har` unless `--out` names another. `capture` stops with
exit code 3 when `--out` exists, unless `--force` replaces it, and it writes an
empty file at the start so an unwritable path fails at once. The file is
rewritten at most every 5 seconds while traffic arrives and again on Ctrl+C,
with mode 0600 on unix. A failed save warns once on stderr and is retried.
`--insecure` accepts any TLS certificate from the `--upstream` server or an
intercepted host.

`--intercept HOST,...` decrypts and records the HTTPS of the hosts it names,
in forward mode only; other HTTPS still passes through as a tunnel. The hosts
are comma-separated and the flag can be repeated. Each is a plain DNS name: an
IP address, a port, a path or a wildcard is refused with exit code 3, as is
`--intercept` together with `--upstream`. The capture makes its own CA for
this, written beside the HAR file as `<out stem>.ca.pem` (`capture.ca.pem` by
default). The client must trust that file, and the start lines print its path
with the setting to use for OpenSSL tools, Node.js, Python requests, curl,
Chromium and Firefox. The CA signs for the named hosts only, expires within a
day and is deleted when the capture stops. An existing CA file stops `capture`
with exit code 3 unless `--force` replaces it.

Three caps bound a long capture: `--body-bytes` (default `1MiB`) cuts each
body, `--max-entries` (default 5000) stops recording further exchanges, and
`--max-bytes` (default `64MiB`) keeps later bodies as their size only and stops
recording exchanges that no longer fit. The last two warn on stderr when they
are reached. Sizes are whole bytes or a whole number with `KiB`, `MiB` or
`GiB`. Capped exchanges are still forwarded, and an unrecorded one prints no
line.

Credentials are redacted by name, not by looking at values: authorization and
cookie headers, credential-named query, form and JSON fields and similar become
`[redacted]` in the file. A secret under another name is not found, so review
the file before sharing it.

The last line printed is the next step, with your `--out` path:

```text
Next: apinata import collection capture.har
```

Every `[redacted]` credential of one kind and host becomes one secret variable
of the `Capture` environment, with no value in the file. Supply it with
`--env-var` when you run the imported requests (see
[Environments and secrets](#environments-and-secrets)).

## Desktop app

Start `apinata-app`, or pass it one or more collection folders to open. From its menu or command palette you can Open collection,
New collection, Import collection and Import environment; the menu keeps the
imports in its Import submenu, as Collection, curl command and Environment. The
app menu folds each family into a submenu so that it fits a short window: New
request lists HTTP, GraphQL, WebSocket, Socket.IO, gRPC and MCP, Export
collection lists the exports, and Help holds Check for updates, Open logs
folder, Copy diagnostic info and About. Manage environments and Manage globals
are in the environment picker, Switch branch on the chevron beside the branch
name in the title bar, and Generate code on the request bar's code button. Show
changes is the changed-file count beside the branch name; with nothing changed
there is no count, and Open changes in the Switch branch dialog opens the same
Changes dialog. All of them stay in the command palette. Open recent collection
(Ctrl+Alt+O, or Cmd+Alt+O on macOS) and the app menu's Open recent submenu reopen
a collection you used before. A recent entry's remove button, or Shift+Delete in
the picker, takes it off the list, and Clear recent collections empties the list;
the collections themselves stay on disk, and open ones stay recent. In the picker
and the empty window's list, an entry whose folder is gone shows "Folder not
found". The values of secret variables are kept in the system keychain, never in the
YAML files; a collection's proxy password or certificate passphrase goes to its
git-ignored `.env`. Check for updates looks for a newer release.

The icon strip along the left edge has Requests, Search, Environments, History,
Cookies, Preferences and Theme. Point at an icon, or move to it with the keyboard,
to see its name and shortcut; Escape hides them. Other buttons that show only
an icon also show their name when you move to them with the keyboard. The buttons
an editor draws itself, such as its fold arrows and its find bar, and the button
that closes a notice do not.
Requests hides and shows the request list, and Environments opens the current
collection's environments; each is lit while what it opens is on screen. Theme
switches between System, Light and Dark, and its tooltip says which is on. Search
and Environments wait until a collection or a scratch request is open; History
works with only the scratch pad listed too. Tab reaches the strip once, and Up,
Down, Home and End move inside it. The strip stays when you hide the sidebar and
goes when the window is narrow; the title bar then has a Manage environments
button in its place. The command palette has the strip's entries at any width,
Search collection and Manage environments only once a collection or scratch work
is open.

Show names in the icon strip, on the Appearance page of Preferences, puts each
name under its icon in a wider strip, and turning Show the icon strip off hides
all of it. Toggle icon strip names and Toggle icon strip in the command palette do
the same. The request list keeps its width whichever you choose, unless it is
wider than the window allows: the strip and the list together take at most two
fifths of the window. In a narrow window a sidebar you open by hand is 200 px wide
by default at 100% zoom.

New, above the request list, makes an HTTP, GraphQL, WebSocket, Socket.IO, gRPC or
MCP request, a folder or a collection. A new request or folder goes into the selected
folder, or the folder of the selected request, and otherwise to the top level of the
collection. Import beside it takes a collection, a curl command or an environment;
a curl command always lands at the top level of the current collection. With nothing open,
new requests and curl commands go to the scratch pad, and Folder and Environment wait
until a collection is open. In a slim sidebar the two buttons show only their icons.
The filter has the row below to itself, right above the list it filters.

Ctrl+Enter sends the open request from anywhere in its tab, and cancels it while
it runs. Enter in the URL field sends it too, but leaves a running request alone;
when the variable list is open, Enter picks the variable instead.

Holding Enter or Space while a dialog opens or closes does not answer it: let go
and press again.

A hidden or direction-changing character in what you edit, such as a zero-width
space or a right-to-left override, is shown where it sits and named by its code
point (`U+202E`), so a pasted value cannot read differently from what is sent.
Every single-line field draws it as a small tag: the URL bar, the cells of the
tables, the auth fields (OAuth 2.0 addresses, client id and scope among them),
the proxy fields of a collection and of Preferences, names you type for a
request, folder, environment or branch, and the number fields. A tag names at
most two code points of one character and counts the rest (`a U+200D U+200D +6`);
rest the pointer on it for the full list. A field marks at most 64 characters,
fewer in a very long value, and a `+N hidden` badge at the end of the field says
how many it left unmarked, control characters included. A masked value shows
neither a tag nor a badge, and no count either, so nothing describes a secret
while it is hidden. Show it with its eye button and it is marked like any other
field, which is how to check a pasted token or password for a stray character;
hide it again and the marks go at once. That covers secret variable values and
the secret fields of the auth editors, the collection's proxy password and a
certificate passphrase. The password fields of Preferences and of the team
sign-in form have no eye button and are never marked. A search or filter box
shows neither as well, since its text is never saved or sent. The code editors
(body, scripts, GraphQL query and variables, docs, WebSocket, Socket.IO and gRPC
messages, Socket.IO auth, a table's bulk editor, MCP tool arguments, the Import
curl box and a response body, and the read-only views of generated code, a file
that could not be loaded, an MCP result and an MCP tool's input schema) draw the
name right after the character, inside a red outline around both, and keep the
text after it in its own order. A
response body too large for the editor is shown as plain rows, which draw each
such character as a replacement character (`U+FFFD`) instead, as the console,
the compare and changes dialogs and the History palette do. A note counts the
hidden characters, and its Show next button selects each in turn, so Delete
removes it where the text can be edited. The note comes and goes without moving
the editor you type in, except in a script pane too narrow to hold it beside the
snippet buttons, where it takes one row of its own. It sits in the editor's own
toolbar where there is one
(request body, scripts, GraphQL, a WebSocket message, a table's bulk editor and
the response body's corner controls), and in a row kept free under the editor
where there is none (Socket.IO and gRPC messages, Socket.IO auth, MCP tool
arguments and schema, docs and the Import curl box). Where there is no room for the whole note its end is cut short, and
pointing at it shows all of it. A read-only view (generated
code, a file that could not be loaded, an MCP result) shows it as a line of its
own only when there is something to count. The marks
are only drawn: the text, a copy, undo and the saved file keep the exact
characters. A zero-width joiner or non-joiner is left alone where it does a job:
between the pictures of an emoji, or after a letter of a script that joins or
stacks its letters, such as Arabic, Persian, Devanagari, Bengali or Sinhala.
After any other letter (Latin, Greek, Cyrillic, Hebrew, Chinese, Japanese or
Korean) it is marked, and so is a second joiner in a row. A Hangul filler is
marked unless it completes a syllable written in separate jamo; where a
replacement character is drawn in place of a mark, every filler is replaced. An
editor names at most 256 characters, direction-changing ones first. On a line of
2048 bytes or more a character gets a thin red bar and no name, and the text
after a direction-changing one may then show out of order. The note still counts
every character, says how many are not marked, and says so when such a line may
show out of order.

Such a character can also arrive where no editor shows it: through a variable, a
`.env` file, a secret or a script. So a send of an HTTP or GraphQL request checks
the URL and each header name and value after variables are filled in, and lists
one warning per place, such as `hidden character U+200B in the value of header
"X-Token", from variable "token"`. The warning names the place, the code point of
the first such character and the variable that holds it, never the value; a
header whose name holds a secret is not named either, whether the name spells
the secret as it is, percent-encoded, in base64 or in hex. A plain ASCII value
shorter than 4 characters is in too many names to count, unless a script read
it or the header's name is that value whole. A character that reached the
URL through a path parameter is traced to its variable in the same way. A send
lists at most 8 places, each once, and then one line such as `hidden characters in
3 more places are not listed`; a header name longer than 64 characters is cut
short in its warning. It is the same line in the
app's response pane, in `apinata run` output and reports, and in the MCP server's
`send_request` warnings. The request is still sent exactly as written and the
exit code does not change. A joiner or filler that does its job, as described
above, is not reported.

The same send checks five more kinds of place:

- **Auth inputs.** The username and the password of basic auth, and the name and
  the value of an API key placed in the query, where the encoding would otherwise
  hide the character: `hidden character U+200B in the password of basic auth, from
  variable "pw"`. The place is named by its field and never by what the field
  holds. A bearer token and an API key placed in a header are reported as their
  header.
- **OAuth 2 settings.** The token URL, the refresh URL, the client id, the scope,
  the username, the client secret, the password, and each name and value of an
  additional parameter (such as `audience`): `hidden character U+200B in the
  client id of OAuth 2, from variable "cid"` or `in the value of OAuth 2 parameter
  "audience"`. The client secret and the password are named by their field only,
  and a parameter whose name holds a secret is not named. Every send that uses the
  auth reports them, also one that never went out because its token could not be
  fetched, where a hidden character in the client id is a likely cause of an
  `invalid_client` answer. Get token and Refresh in the token panel list the same
  warnings under the token's status, whether or not a token came back, and so does
  the MCP `oauth2_token` tool for a `fetch` or `refresh`: in its `warnings` field, or
  after the error as `; warning: ...`.
- **OAuth 2 sign-in.** For the authorization code and implicit grants, the
  authorize URL, the callback URL, the state and each name and value of an
  additional parameter of the authorization request, where a look-alike address
  sends the login to the wrong place: `hidden character U+200B in the authorize
  URL of OAuth 2, from variable "auth"`, `in the callback URL of OAuth 2`, `in
  the state of OAuth 2` or `in the value of OAuth 2 authorization parameter
  "audience"`. A parameter whose name
  holds a secret is not named. The app lists them before the browser opens: in
  the sign-in dialog, beside the address it is opening, whether Get token or a
  send started the sign-in, and under the token's status as soon as Get token
  starts. The sign-in is not held back. A sign-in that was cancelled keeps
  these lines in the token panel, and lists nothing of the token request that
  never went out. Sends that use the auth report them like the other OAuth 2
  settings, and so does the MCP `oauth2_token` tool, which has no browser and
  refuses such a grant with the warning after the error.
- **Form fields.** Each name and value of a form-urlencoded body, and each name,
  text value and file path of a multipart body: `hidden character U+200B in the
  value of form field "note"`, `in the name of form field "note"` or `in the file
  path of form field "upload"`. A field is named as the request file spells it,
  cut at 64 characters, and a field whose name holds a secret is not named.
- **Bodies.** A JSON, text, XML or SPARQL body and a GraphQL query with its
  variables are checked for the nine direction-changing characters only (U+202A
  to U+202E and U+2066 to U+2069), also inside string literals: `hidden character
  U+202E in the body`. Those make text read differently from what is sent. A
  zero-width character, a direction mark or a byte order mark is ordinary in body
  text, so a body is not warned about for one.

An MCP tool call checks its arguments in the same way as a body, for the nine
direction-changing characters only, after variables are filled in: `hidden
character U+202E in the tool arguments, from variable "note"`. The warning is
under the call's result in the app's MCP tab, on the call's row in `apinata run`
and `apinata mcp-call` output and reports, and in the MCP server's results. A
prompt you get from the app's MCP tab checks its argument values the same way:
`hidden character U+202E in the prompt arguments, from variable "note"`, shown
under the prompt's result.

The messages of a WebSocket, Socket.IO or gRPC session are checked when sent,
whether saved in the item or typed, after variables are filled in. A Socket.IO
event name is checked for every hidden character, and the text of a message, the arguments of
an event and the JSON of a gRPC message for the nine direction-changing
characters only: `hidden character U+202E in the message, from variable
"note"` or `hidden character U+200B in the event name`. The warning belongs to
the message that held the character. In the app the message's row in the tab's
log carries a warning mark, and opening the row lists the warnings under its
text; `apinata ws`, `socketio` and `grpc` print each as an indented `! ` line
under the sent line, or with `--json` as a `warnings` list on the sent event,
and the MCP server's `ws_exchange` and `grpc_call` list them on the sent event.
A gRPC row in a run, in the app's runner and in `apinata run`, lists what its
messages held among the row's own warnings. Each problem is reported once per
session: sending the same message again does not repeat it, while a message
with a new problem warns again. A message lists at most 8 places and one line
that counts the rest, and once a session has met 4096 different problems a
message with a new one gets only that counting line. The metadata of a gRPC
call is its item's headers, checked when it connects.

A placeholder is checked as well. When a variable is not defined and the name
between its braces holds a hidden character, as `{{token}}` can after a paste
from a chat or a web page, the error's hint names the character instead of
offering a place to define the variable: `to�ken holds hidden character
U+200B; retype the placeholder`, with `and 2 more` after the code point when
the name holds three. It reads the same wherever a placeholder is filled in:
the URL, headers, auth and body of a request, and the saved messages of a
WebSocket, Socket.IO, gRPC or MCP item. Text typed for one send, which no file
holds, gets no hint. `apinata run` prints it as the row's `hint:` line
and in the JSON `hint`; `apinata ws`, `socketio`, `grpc` and `mcp-call` print
it as a `hint:` line on stderr, or after the error on the line of a message
that did not resolve; the MCP server ends its error with it; and the app shows
it in the error block, which then offers no variable to add, and under the
composer of a session tab. A secret with
no value, and a name another environment defines exactly as written, keep
their own hints, and a name read from inside a secret value gets none.

The opposite case is hinted too. When the placeholder is plain but a variable
is defined under a name that holds a hidden character, so that `{{token}}`
finds nothing although a `token` row is in plain sight, the hint names where
that name is defined and the character it holds: `environment dev defines a
name that looks like token but holds hidden character U+200B; retype that
name`. The place is the selected environment, the collection's variables, a
folder's or the request's variables, the global environment, the data file, a
runtime variable, another environment, or the collection's `.env` file; the
variables of the computer's own environment are never searched. The hint never
carries a value, and it is shown in the same places as the one above; the
app's error block offers no variable to add, since the remedy is to retype the
name where it is defined, and the environment editor marks the character in
the name. Names are compared only after hidden characters are taken out, so
letters that merely look alike are not matched, and an emoji held together by
a joiner is left as it is. A placeholder that holds a hidden character itself,
a name another environment defines exactly, and a name another request
captures keep their own hints. `apinata check` and the MCP `check_collection`
tool end the undefined-variable message with the same words.

A send that is refused before anything goes out names the character that
broke it, where the error can tell. When JSON does not parse because the parser
stopped at a hidden character, the error says which and where, after variables
are filled in: ``message `first` is not valid JSON: hidden character U+200B at
line 1 column 9`` for a gRPC message, the same after `are not valid JSON` for
the arguments of an MCP call, and `, which is hidden character U+200B` after
the parser's own position for GraphQL variables, a Socket.IO connect auth and
the arguments of a Socket.IO event. The column counts bytes of the filled-in
text, as the parser does, so it can be further right than the editor shows. A
space that is not the plain one, such as a no-break space pasted from a web
page, breaks JSON the same way and is named as `non-ASCII space U+00A0`. A
URL that does not parse says so when its scheme, host or port holds such a
character: `is not a valid URL (hidden character U+202E before its path)`.
The user name and password are not looked at. A character that came from a
secret is never named, and a URL a secret was filled into is shown as written,
with its `{{name}}`. These errors read the same in the app, `apinata run`, the
session commands and the MCP server. Nothing is named inside a JSON string:
a hidden character there is valid JSON and is reported by the warnings above
instead, and a raw tab or line break there is named by the parser's own
`control character` message.

The requests a script makes are checked too, and what is found is listed on the
row of the request whose script made them, after that request's own places:

- **A request a script sends** with `bru.sendRequest`, `axios` or `fetch` is
  checked in its URL and in each header name and value, and its text body for
  the nine direction-changing characters: `hidden character U+200B in the URL of
  a request a script sent`. No variable is named, since the script built the
  text, and a header whose name holds a value the script read is not named.
  Such a request has no form fields or auth inputs of its own, so a form-encoded
  body is checked as text only, and an `Authorization: Basic` header the script
  encoded itself hides what it holds. A body sent as bytes is not read.
- **A request a script runs** with `bru.runRequest` is checked like a direct
  send, in every place listed above, and named by its path: `hidden character
  U+200B in the URL of request "users/get.yml" that a script ran, from variable
  "id"`. What that request's own scripts send reads `... of a request the
  scripts of request "users/get.yml" sent`, and a request run from deeper down
  is named alone. A path that holds a secret is left out: `... of a request a
  script ran`. Its other warnings reach the row too, after the row's own, each
  naming the request that gave it: `from request "users/get.yml": encodeUrl:
  false is not supported; the URL is normalized`. A request run from deeper down
  is named alone, and a path that holds a secret reads `from a request a script
  ran: ...`. A proxy auto-config message that holds a value the scripts read, or
  one the row hides other than a plain ASCII value shorter than 4 characters,
  reads `[redacted]` in place of the message. These warnings have a limit of their own:
  each is listed once however often the script ran the request, at most 8 are
  listed, and one closing line such as `1 more warning of requests a script ran
  is not listed` counts the rest. Only HTTP requests' scripts can run a
  request, so gRPC and MCP rows never carry these.

The script is never told: the object it gets back and the error it catches
carry no warning, and nothing it does removes one. The row still lists at most 8
places in all, its own first, and one closing line counts the rest, whatever
number of requests its scripts sent or ran. A place met again is not counted
again, as long as the row has met no more than 4096 different places; the places a request ran in a loop left unlisted are counted once for
each run that listed other places or counted another number. A name in a warning is quoted on one line, with a quote or a
backslash in it escaped and a line break drawn as a replacement character, and
is cut at 64 characters. A name a script built is left out when it holds a
value the script read or one the row hides, such as a secret or a value of the
`.env` file, in any of the forms above; a plain ASCII value shorter than 4
characters that the script did not read is in too many names to count. A
name a script gave a header it sent is judged whole up to 256 characters, so a
cut never shows the start of such a value. A longer one, and a name that was
already cut when a later value is learnt, is left out whenever there is a value
to hide, since what followed the cut is not kept. A
failed or refused request of a script is reported like any other.

The places are listed in this order, under the one limit of 8: the URL, auth
inputs, the body, headers, form fields, then what the scripts sent and ran.

Not checked:

- the bytes of a file, whether it is a file body or a file part of a multipart
  body, and the path of a file body;
- the fields of digest, NTLM, WSSE, AWS, Hawk, EdgeGrid, OAuth 1.0 and JWT auth;
- a form-encoded body and a hand-encoded `Authorization: Basic` header of a
  request a script sends, beyond the text and header checks above.

A request that was never sent is checked too. When the host is refused or the
connect fails, the failed row keeps its warnings. When an OAuth 2.0 token cannot
be fetched, the request is checked without the token and its hidden-character
warnings are listed; the other send-time warnings are left out, since nothing
else was decided about a request that did not go out. A fetch that was cancelled
lists none. The app shows them in the error block, under Retry, `apinata run`
and `apinata send` under the failed row, and the MCP server's `send_request`,
`run_folder`, `mcp_call` and `grpc_call` after the error text, each as
`; warning: ...`.

WebSocket, Socket.IO, gRPC and MCP requests get the same check, and the other
send-time warnings of an HTTP send, when they connect or call. The app lists them
above the tab's log (for MCP, above its status row). `apinata ws`, `socketio` and
`grpc` print each as a `! ` line on stderr before connecting, or with `--json` as
one `{"warnings": [...]}` line first on stdout (`grpc --list` keeps them on
stderr). `apinata mcp-call` and `apinata
run` print them under the call's row, and the MCP server's `ws_exchange`,
`grpc_call` and `mcp_call` results list them in `warnings`, and a failed connect
or call names them after its error. An MCP request with several saved calls
connects once, so a run lists them once, on the first call's row. Scripts and
actions are not part of this: each of these kinds says what it runs in its own
notes.

New collection opens a dialog with a Name and a Location (type it or use
Browse…). The collection goes into a new folder named after it inside the
location; a folder of that name that already exists is refused in the dialog.
"Create a git repository", ticked by default, makes the new collection a git
repository with `.env` ignored, as Initialise git repository does. It shows only
when git is turned on and found and the location is in no repository. If git
fails, the collection is still created and opened, and a message says why.

To start a collection in a folder that already exists, use Open collection: it
offers to create one there when the folder is empty, or holds only `.git`, `.gitignore`,
`.gitattributes` or `.DS_Store` (what a fresh repository or a file manager leaves
behind). A folder with any other entry is refused. `apinata init` follows the
same rule and writes the same files. Otherwise the
CLI never fills an existing folder: `import collection` makes a new folder named
after the collection inside `--into`, and `convert --out` and `git clone` need a
folder that does not exist yet.

In the Import dialog, Update refreshes a collection from a newer OpenAPI link, shows a preview of what changes and can move requests whose operation vanished to the trash. Open tabs show the result at once.

Clone repository fetches a collection from a git URL into a folder you pick, and Switch branch (the chevron beside the branch name in the title bar) lists a git collection's local and remote branches and switches to the one you pick. Fetch refreshes the remote branches, and New branch from the current branch creates one.
The same dialog has Pull, which fetches and fast-forwards the current branch,
and Push, which pushes it to its upstream; the command palette has them as Pull
from remote and Push to remote. A branch that is not on the remote yet offers
Publish to followed by the remote's name instead.
If a switch can't write or remove a file here, for example because another program
has it open, the app shows the new branch and a notice that names the file and stays
until you close it. The next commit, pull or switch then writes or removes the file
first. If the file is `opencollection.yml` itself and it is missing now, the
collection closes; opening it again finishes the switch.

Switch and Pull wait until your unsaved work is saved or discarded. When it is a
secret in a request or settings that is not stored yet, edits held back because a
file changed on disk, or text still typed in a box, the dialog names the item.

Each local branch in Switch branch, except the current one, has a delete
button, and Delete or Backspace on a focused row does the same. It asks first;
a branch with commits that are on no other branch asks again, since those
commits would be lost, with Cancel as the default. After a delete the dialog
shows the branch's old commit with a Restore button, which puts it back with its
upstream. When the list has both local and remote branches, All, Local and
Remote above it narrow the list, together with the text filter a list of more
than eight branches gets.

When a pull renames a secret variable, its stored value stays under the old
name, and a notice offers Review (a team collection lists them in its Team sync
dialog). Check for renamed secrets in the command palette looks again. The Renamed secrets dialog lists each one: Move carries
the value to the new name, Enter again lets you type it afresh, and Dismiss
drops a row whose new name already holds a different value.

A file that fails to load is listed last in its collection, in red with the
reason. Clicking it opens a read-only tab with the reason and the file's text (the
first 256 KiB of a longer file), and Open with system app, Show in file manager and
Copy path. A request file also offers Rename, which renames the file only, and
Delete, which moves it to the trash with the usual Undo; a broken `folder.yml`,
environment or collection file does not, since that would change more than the
file. Once the file loads again, for example after you fix it in another editor,
the tab turns into the request's own tab, and a request tab whose file breaks on
disk turns into the read-only tab instead of closing. A tab with unsaved edits keeps
its banner. A folder that cannot be read is listed too, with Show in file manager.

A single click on a request in the sidebar opens it in a preview tab, with its name in
italics, and the next request you click takes its place. Double-click the request or
press Enter on it to keep the tab. Editing it, typing in one of its boxes or starting a
session in it keeps it too. To keep every tab you open, turn off Single clicks open
preview tabs on the General page of Preferences.

Save changes automatically, on the same page, saves a file about a second after your
last edit. It is off by default. A new request you never saved, a file that changed on
disk, a file with edits held back and one with text still typed in a box wait for you.

When a file that changed on disk is reloaded while you type in it, the app holds
those edits back and shows a banner with Apply mine and Discard. Saving does not
answer it: the edits stay until you choose.

A dot on a tab or a sidebar row means something there is not saved yet: an edit,
edits held back, text still typed in a box, or a secret that has not reached the
keychain or `.env`. On a collection's row it stands for the collection's settings.
A new value typed over a saved secret in an environment shows no dot; the app stores it
when you press Enter or leave its box.
A paler dot on a closed folder or collection means that something inside it is not
saved yet or has changed in git.

In a request or settings, some boxes keep what you type until you press Enter, leave
them or save: the title of a message or call, a tag, a custom method, an OAuth 2.0
secret, the proxy password, a certificate's passphrase and the link to an API
description. The dot shows from the first key you type there. For a certificate you
are adding, it shows once its other boxes are filled in.

Closing asks about edits, about secrets of requests and settings, and about text still
typed in one of those boxes; Cancel leaves the text where it is. A secret typed in an
environment is stored first; if that fails, the close stops once and says why, or the
question for other unsaved work mentions it. A new request you never saved is kept for
next time when you close the window, unless it has a secret that is not stored. Save all
saves what it can and keeps the window open when edits are still held back or a secret
could not be stored; an environment's secret keeps it open once.

In the sidebar list, Up, Down, Home and End move the selection, Right opens a folder and
Left closes it. Left on a request or a closed folder selects the folder it is in. A menu
that shows the current choice opens with that row highlighted, and Home and End go to
its first and last row.

Drag requests and folders in the sidebar to arrange them. A line or a filled row
shows where the item lands. Near the top or bottom edge of the list, hold the drag
still and the list scrolls, faster the closer you are to the edge. Hold it over a
closed folder for half a second and the folder opens, so you can pick a place inside.
It stays open when you drop something in it, and closes again when you don't.
Drop an item on the empty space below the list to move it to the end of the
collection's top level. Escape
cancels the drag, and so does hiding the sidebar or switching to another window.

Delete in the sidebar moves the selected items to the system trash, and Undo on the
notice that follows, or in Recent notices, puts them back. When unsaved edits or text
still typed in a box would go with an item, the app asks first, even when the filter
hides the item: Undo brings the item back, but not that work. Where there is no
trash, the question first says the delete is permanent, and Cancel is its default, so a
stray Enter keeps the files. On Windows, an item the Recycle Bin can never hold, such as
one on a network drive or one that is too large, stays where it is, and the app asks
whether to delete it for good. Cancel is the default there too, and a permanent delete
has no Undo. Any other refusal leaves the item in place and the notice says why.

An item cannot come back while something is in its way: another file has its name, or
its folder is gone, is a link now or cannot be opened. It then stays in the trash, and
the notice says what is in the way and offers Undo again. Once the way is clear, that
Undo puts the item back, whatever you did in between. If only some of the items could
come back, it is about the rest. Ctrl+Z in the sidebar (Cmd+Z on macOS) tries again
too, but it undoes your newest step first. If you cleared the way in the sidebar, for
example by renaming the other file, Ctrl+Z takes that back, so use the notice's Undo
there. While an item has to wait, Ctrl+Z passes over it to older steps, except those
that involve the same item or folder.

Items cut in one collection and pasted into another are copied first, and an original
goes only once its copy is written. An item stays as it is when its files hold anything
the copy lacks, such as old auth settings that differ from the current ones, a name that
is not text, or a comment that could not be copied. If a copy would not read back
correctly, the paste fails and the original stays. A folder that holds anything that was
not copied, such as a file that fails to load, your notes or a `.env`, stays too, and so
does an item that changed after it was copied or has unsaved edits. A notice says that
originals stayed, names those that stayed for a reason other than unsaved edits, and
names what was not copied.

A pasted or duplicated request or folder keeps the text of its files, with their layout
and comments; only its own name and position change. That holds for Duplicate in the
sidebar, `apinata item cp` and the MCP clone tools, but Duplicate on a tab makes an
unsaved request, which has no comments. The app writes a file of the copy afresh, without
its comments or a `%YAML` line, when the original has unsaved edits and is duplicated,
changed on disk since the app read it, is a request that holds old auth settings beside
the current ones, or has a name or position that can't be replaced in its text. A copy or
a duplicate gives no notice of that, and the original keeps its comments. The app's
editors don't show comments, so when some reach another collection a notice asks you to
check them for secrets.

Saving an edit writes the whole file of a request or folder afresh, without its comments.
A new name or position doesn't: the app replaces that one value in the file, and all else
in it stays as it was. So a rename, a move, a cut, a delete and Sort by name keep the
comments, also in the other items of the folder that get a new position, and so does
undoing a rename, a move or a delete. Only where the value can't be replaced in the text,
such as an empty `seq:` or a name over several lines, does the app write the file afresh,
without a notice. A name or position set with `apinata item request`, with MCP's
`update_request` or by a replace counts as an edit, so it does drop the comments.

When you paste several items cut from one folder, each original that goes can give those
still waiting a new position. Where the app has to write such a file afresh, that drops
comments, old auth settings, YAML tags and the exact digits of a number. If the copy lacks
any of these, the original stays, with a notice, but what was dropped is gone from both. A
comment added to such a file outside the app while the paste is running, or just before
it, can then be gone from both without a notice. An original can also stay though it had
nothing to lose.

A request's sidebar menu has Copy path, which copies the file's full path, and
Copy relative path, which copies its path from the collection folder. The
environment editors' "…" menu has Show in file manager, which opens the folder
that holds the environment files.

Check collection, in a collection's sidebar menu or the command palette, runs
the same checks as [`apinata check`](#check) and lists the findings, errors
first. Choosing a finding opens the tab for its file, or shows the file in the
sidebar when no tab can show it. Re-run checks again after you fix something.

Start mock server, in a collection's sidebar menu or the command palette, or
the Mock button in the status bar, serves that collection's saved examples on
127.0.0.1, as [`apinata mock`](#mock-server) does. While it runs, the status
bar shows its address with a copy button and the number of examples. Click the
number to see the routes served and, under Received, the latest calls, newest
first, each with the example it got; choosing a call opens that example. Once
the server has closed connections past its [limit](#connection-limits-and-timeouts),
a warning under Received counts them while it runs, for example
`12 connections refused at the limit of 1024`. Another warning there counts
answers dropped because the client stopped reading them, for example
`1 answer dropped because the client stopped reading`. The
server picks up saved edits by itself, and Stop mock server (or the Mock
button again) stops it.

When the collection declares [fault scenarios](#fault-scenarios), the same
panel shows a Fault scenario row: None and one button per scenario. Choosing
one applies it to the running server at once and to later starts, and each
received call then ends with what the scenario did, for example
`[flaky: 503 injected, +420ms]` or `[flaky: reset before answering]`. A
scenario that breaks a rule is listed under
the row with the reason and cannot be chosen. If an edit removes the chosen
scenario, the server goes back to None and a notice says so.

Capture traffic, in a collection's sidebar menu or the command palette, opens
a Capture tab that runs the same recording proxy as
[`apinata capture`](#capturing-traffic). Listen address and Port say where it
listens, and Allow non-loopback permits an address that is not loopback. A
blank Upstream runs a forward proxy; an http or https URL there puts the proxy
in front of that one API. Body limit, Most exchanges and Most bytes are the
three caps, Skip upstream certificate checks is `--insecure`, and Decrypt HTTPS
for hosts with its host list is `--intercept`. Start capture starts the proxy
and locks the options. The tab then shows the address with how to point a
client at it, the path of the capture's CA with a Copy path button and the
trust settings when hosts are decrypted, and one row per exchange, with
credentials redacted by name and the collection's secret values masked. Stop
ends the capture. Import into the collection then saves what was recorded as
requests in the folder named under Into folder; a blank folder imports into the
collection root.

Run collection and Run folder open a runner tab. Its Cookies choice says which
cookie jar the run uses: Shared jar (the default) uses the jar every
send shares, Empty jar gives the run a jar of its own that starts empty, and Copy
of the shared jar gives it its own copy. With a jar of its own, Keep cookies
after the run puts the cookies the run set or changed into the shared jar;
cookies it deleted stay there. Keep variable values set by the run is on by
default; off, the run works on a copy of the variables and drops the values it
set when it ends. A collection or folder runner remembers these choices.
Only requests with tests leaves out the requests `--tests-only` would, for
that tab only; the list shows what will run, and a finished run notes how many
it left out.
Parallel sends up to that many requests of each iteration at once, with the
same rules and limits as `--parallel`. A run that cannot go in parallel stops
before anything is sent and names the request; Delay is locked while Parallel
is above 1, and a row whose cookie changes the requests sent alongside it could
not see says so.

A WebSocket request opens in its own tab. Connect, Ctrl+Enter, or Enter in the
URL field opens the connection, and Disconnect, or Escape, closes it. While it is open, Send sends the
selected saved message, Send all sends every message in order, and the box under
the log sends the text you type. The log keeps the most recent messages, with a
search field above it. A row expands to the message, pretty-printed when it is
JSON, and a binary message shows as hex. A badge beside the search shows the
connection's state, and the status bar repeats it as "WebSocket: <state>". While
it is open, Ctrl+Enter sends the selected message again; Enter in the URL field does
not. New request, then WebSocket, in a collection's or folder's menu or the app
menu, or New WebSocket request in the command palette, opens a new one, with one
empty JSON message.

A gRPC request opens in its own tab. Its Method section picks where the schema
comes from: one of the `.proto` files listed in the Protobuf section of the
collection settings, read with the import paths listed there, or Server
reflection. Reflect asks the server for its methods, and Reload loads the schema
again. The method picker lists the schema's methods and shows the chosen one's
example message. Under Messages, each saved message is a card with a title and a
JSON body; Add message adds one, and Use example fills a card with the method's
example. A unary or server-streaming method sends the first message that is not
blank, and Send makes the call. A client-streaming or bidirectional method opens
with Start; while the stream is open, each card's Send sends that message, and
End stream in the log closes the sending side. Cancel stops the call at any
time. The log shows the call's status in a badge and one row per event, which
opens to its full text, and Clear empties it. The Scripts section has a Before
call start and an After call end editor, with the tests under the second, and
the Assertions section holds the assertions. They run when the request is part
of a collection run, as [gRPC hooks and checks](#grpc-hooks-and-checks)
describes.

An MCP request opens in its own tab too. Connect opens a session over HTTP, or
over stdio by starting the request's local command, whose arguments, working
directory and environment are set in its Process section; Disconnect ends it.
Pasting a whole command line over the command, such as `npx -y @scope/server`,
fills in the program and each argument, asking first when arguments are already
set. A line that needs a shell, such as one with a pipe or `$HOME`, is pasted as
text with a note instead.
Before a stdio request starts its command, the app shows the whole command line
and asks: Allow once or Don't run, or Always allow, which remembers that command
line for the collection. While the session is open, the Tools section lists the
server's tools with each one's description and input schema, and Call calls the
selected tool with the arguments you enter. Resources reads the selected
resource with Read, and Prompts gets the selected prompt with Get after you fill
in its arguments. The Calls section keeps saved calls: Run runs the selected
one, Save arguments as call saves the current arguments, and Delete removes one.
While a call, read or get is running, its button turns into Cancel; Cancel or
Escape stops it and leaves the session open. The Scripts section has Before
connect, After call and After close editors, with the tests under After call,
and the Assertions section holds the assertions. A tool call made from the tab
runs the After call script, the assertions and the tests, and the Tests tab
beside Result shows how they went. Before connect and After close run only in a
collection run.

A Socket.IO request opens in its own tab, as a WebSocket request does, with the
namespace in a field beside the URL. Connect, Ctrl+Enter, or Enter in the URL
field connects to that namespace, and Disconnect, or Escape, closes it. Under
Messages, each saved event is a card with a title, an event name, JSON
arguments and an Expect ack box; Add event adds one. While the session is open,
each card's Emit emits its event, and Emit all emits every saved event in order,
stopping at the first one that is refused, such as arguments that are not a
JSON array. The log shows each event by name with a preview of its arguments,
and an ack row names the emit it answers; an ack that times out shows in red
and leaves the session open. The Settings section holds the path (`/socket.io/`
when blank), the connect auth as JSON, the connection timeout and the ack
timeout. The status bar shows the state as "Socket.IO: <state>". New request,
then Socket.IO, in a collection's or folder's menu or the app menu, or New
Socket.IO request in the command palette, opens a new one.

An MCP request with no transport the app can use is listed in the sidebar, but
cannot be sent from the app: opening one says so, and the file is kept as it is.
The app's runner calls gRPC requests with their saved messages, showing each
call's status name, time and message counts, and runs their call hooks,
assertions and tests as `apinata run` does; a single send from the request's
tab runs none of them. It runs MCP requests one at a time, each saved call as
its own row with its scripts, assertions and tests, as `apinata run` does, and
before a stdio request starts its local command the runner shows the command
line and asks. A run with Parallel above 1 skips MCP requests with a note. The
runner skips WebSocket and Socket.IO requests with a note. Load runs skip gRPC
requests.
From the command line, `apinata grpc` calls gRPC methods, as the MCP server's
`grpc_call` tool does, and `apinata grpc --list` lists them, as `grpc_methods`
does. `apinata run` runs gRPC requests with the rest of a collection, and
`apinata mcp-call` calls MCP servers. `apinata socketio` connects to Socket.IO
requests.

The bottom dock has Console, Network and Variables tabs. Variables lists the
variables the active request sees, grouped by the scope that defines them, after
the names a send would refuse as undefined. A value a higher scope overrides is
dimmed, struck through and labelled with the scope that wins, and a secret shows
a mask. Runtime and environment values, and undefined
names, are edited in place; any other row opens its scope's own editor. Show
variables in the command palette, or the variables button in the title bar,
opens the tab. While the request uses an undefined variable, a warning badge
before Send shows how many; its tooltip names them, and clicking it opens the
Variables tab.

The response status line shows the status, the time, the size and the address
reached, each with a hover card. The status card says what the code means, the
time card breaks the time down, and the size card splits headers from body. The
address card shows the connection: the remote address (or the proxy's), the
local address and the HTTP version, and over TLS the TLS version and the
server certificate's subject, issuer and expiry date, with a "not verified" line
when the request skipped the certificate check. A response with no
recorded connection, such as one restored from history, shows only the address.

The response body's format menu shows text as Pretty (indented and
highlighted) or Raw, and an HTML body also as Preview, a simple layout of its
headings, text, lists, quotes, tables, code and images. The app has no web
engine: Preview leaves out the page's scripts, stylesheets, title, SVG and
embedded media, shows links as plain text, shows only PNG, JPEG, GIF, WebP and
BMP images embedded as `data:` URLs, and is always the redacted copy. Lists and
quotes nested more than six deep are flattened, and a very large or deeply
nested page shows its start with a note. A page the parser fails on shows as
text, with a note.
For the full page, Open in browser hands your browser a copy that blocks
scripts, network loads and forms, with secrets redacted. The copy is a private
temporary file that a later start of the app removes.

A script can lay the response out its own way with `bru.visualize(html)`. The
response then gets a Visualize tab right after Body, which shows that HTML with
the same layout and redaction as Preview, values the scripts read included. The
last call wins, `bru.visualize(undefined)` clears it, HTML over 2 MiB is refused,
and a send whose scripts make none has no Visualize tab. Scripts can render a
template with `require("handlebars")` (handlebars.js 4.7.8) first. Neither the tab
nor its Open in browser copy runs scripts, so tables work but charts drawn by
JavaScript do not; when the HTML holds a script, the tab says so. The
visualization belongs to that one response and is not kept in history.

Preferences has a page for each group of settings, listed on the left. Click one, or use
Up, Down, Home and End in the list. A narrow window hides the list and shows every page in
one column. The Editor page holds the editor font, the font sizes of the editor and the
response, line wrapping, line numbers and the editor key map. The notes on a request's
timeout, on a collection's scripts and on a collection's proxy while it follows Preferences
have an Open in Preferences link, which opens the page with that setting marked.

Preferences opens ready to type in its search, which shows results from every page and,
in the list, a count beside each page that has any. It looks through each setting's
name, its help text and the names of its choices, and through every command's name and
keys. Type several words in any order, such as `font editor`, or a key such as
`Ctrl+Shift+P`. A setting that is hidden right now is found too: "bypass" shows the
Proxy row with the line "Bypass: shown when Proxy is Manual". What you typed into a
field is never searched.

Interface font, on the Appearance page of Preferences, picks the typeface of the
app's text, and Editor font, on the Editor page, that of the code editors and
the response body, from the fonts installed on your computer; type in the list
to search it. A choice applies at once and stays across themes and light or dark
mode, and its reset button goes back to the theme's font, Inter and JetBrains
Mono in the built-in themes. A font that is no longer installed is kept as your
choice, but the theme's font is drawn in its place and the row says "Not
installed" until the font is back.

Density, on the Appearance page, sets the row height in the sidebar, the tabs
and the tables: Compact, Default or Comfortable. Compact fits the most rows but
gives the smallest targets to click. Text and form fields keep their size; Zoom
changes those.

Show line numbers, on the Editor page, shows or hides the line numbers of the
code editors and the response body. It is on by default, and Toggle line numbers
in the command palette switches it.

In an editor you can type in, a caret beside a bracket outlines it and its partner.
When an editor shows a list of suggestions, Tab or Enter takes the highlighted one.

Editor key map, on the Editor page, sets the keys of the body, script and docs
editors: Default, Vim, Emacs or Sublime. Vim has Normal and Insert modes, with
the mode shown under the editor. Emacs moves with Ctrl+A, E, F, B, N and P and
Alt+F and B; Ctrl+K cuts to the line's end, and kills in a row collect on the
clipboard for Ctrl+Y; Ctrl+W, Alt+W, Ctrl+/ and Ctrl+G cut, copy, undo and
cancel. Sublime adds Duplicate line (Ctrl+Shift+D), Delete line (Ctrl+Shift+K),
Move line up and down (Ctrl+Shift+Up and Down), Join lines (Ctrl+J), Select
line (Ctrl+L) and Select next occurrence (Ctrl+D). On macOS these take Cmd in
place of Ctrl, except Delete line, and lines move with Ctrl+Cmd+Up and Down.
Inside an editor these keys win over the app's shortcuts on the same chord,
which still work everywhere else; Save keeps its chord. Emacs search, the mark and Sublime's toggle comment
are not offered.

### Recent notices

Most notices in the corner close after a few seconds. The bell in the status bar, or
Recent notices in the command palette, lists the last 100, newest first: the kind, the
time, the text as the notice showed it and how many times in a row it came. A text longer than
8 KiB is cut and marked, and very long texts make the list keep fewer. The command has no
shortcut until you give it one in Preferences.

A row keeps the notice's buttons for as long as they work, so you can still undo a delete
after its notice has closed. The notice and its row share each button: once used, the
row says "Undo used", and when it can no longer work, such as after its collection
was closed, "Undo no longer available". Only the ten newest notices with buttons keep
them. If undoing a discard or a conversion is refused, you can try again once the cause
is gone. An undo of a discard that stopped midway can't go on: its notice names what is
still in the system trash. When an item cannot come back from the trash yet, the new
notice has an Undo of its own.

Up, Down, Home and End move through the list and Page Up and Page Down scroll it.
Enter presses the selected row's first button, Tab reaches its others, and Escape
closes the list. Clear empties it. The list is kept in memory only: it is never
saved or logged, and it is empty again when the app restarts.

### Logs and diagnostic info

The app writes warnings, errors and crash notes to a log file. The app's own
error messages, such as a draft or the cookie file that could not be saved, are
in it too. It is not a record of what you send. On Linux it is
`~/.local/share/apinata/logs/apinata.log`, on macOS
`~/Library/Application Support/apinata/logs/apinata.log` and on Windows
`%LOCALAPPDATA%\apinata\logs\apinata.log`. With a profile directory
(`APINATA_PROFILE_DIR`) it is `<profile>/logs/apinata.log`.

The file holds up to 1 MiB. When it fills, it becomes `apinata.1.log` beside
it, replacing the older one, and a new `apinata.log` starts. Request and
response bodies, headers and variable values are never written. URLs lose their
credentials, query string and fragment, and any known secret value is masked.

Open logs folder shows the folder in your file manager. Copy diagnostic info
puts the app version, build commit, UI kit version, operating system, CPU
architecture, display server, scale factor, GPU and driver, and the log file's
path on the clipboard, ready to paste into a bug report. GPU and driver read
"unknown" where the platform does not report them. Both are in the command palette and the app
menu's Help submenu. For the command-line runner, `apinata --version --verbose` prints the
same kind of facts.

### Team workspaces

Join team server in the command palette signs in to a self-hosted
[Potluck](https://github.com/PhongGuy/potluck) server. Enter its address; when
you leave the field or press Enter, the app asks the server how it takes
sign-ins. With a password, enter your username and password. When the server
offers single sign-on, a Sign in with button naming its provider appears
under the password fields, or replaces them when the server takes single sign-on
only. It opens the sign-in page in your browser and shows its address with
Copy URL, in case the browser did not open; the dialog waits up to five minutes
for the browser to come back. The password is sent once and never stored; the
sign-in is kept in the system keychain. The Team workspaces dialog then opens,
and Team workspaces in the command palette brings it back. It lists each
server's workspaces: Open clones one and opens it as a collection, a server
admin can create a new one, and Sign out leaves that server.

A team collection syncs by itself: saved changes are committed and pushed, and your
teammates' changes are pulled in, so its Switch branch dialog has no Pull or Push.
The status bar shows each team collection's sync state, and clicking it opens the
Team sync dialog, which says what holds the sync up and how to clear it. When two
people changed the same request, Compare shows both sides, and Keep theirs or Use
mine settles it. When you deleted a file that a teammate changed, Delete again moves
it to the trash; without a trash it asks before deleting it for good. If you renamed
a file and your new name clashes, the old file stays until you delete it again. When
one of you deletes a file that the other renamed, the renamed file stays and nobody
is told. Delete it as well if you don't need it. If a teammate changed the text of a
file that you renamed, and another file clashes, both files stay: theirs under the
old name, listed as a clash, and yours with the older text. If the name of the file
or of a folder above it is spelled differently on disk by then, even only in
capitals, Delete again and Use mine change nothing and say so. Use mine does the
same when a file now has the name of the folder your side was in: rename that file
first, then choose Use mine again. Offline, changes are committed and pushed once
the server is back. When a teammate's changes meet commits of yours that aren't
pushed yet, sync may put yours into one new commit, and messages that you wrote
yourself are then gone from the branch. Syncing needs git 2.31 or newer.

Automatic sync never sends a new `.env`, since it may hold secrets; to share one
on purpose, commit it by hand with `git add -f`.

In a team collection the app tells git on this computer to ignore every `.env`,
in `.git/info/exclude`. Saving a secret there therefore doesn't change
`.gitignore`, and your teammates don't get that rule from you.

With read-only access, the app takes no edits. In a request or settings, text typed in
a box that waits for Enter, such as a tag or an OAuth 2.0 secret, stays there and the
dot stays with it. Save it once you are allowed to edit, or drop it with Discard
changes or by closing the tab.

With read-only access, files you changed hold back updates. Discard in the Team
sync dialog undoes your edits and deletes your new files, without the trash. It
keeps every `.env` that your team doesn't share; one that your team shares goes
back to the team's version. When Discard can't keep a `.env`, or would delete the
file that a `.env` links to, it stops and names that file. Move the file itself,
not the link, out of the collection, choose Retry, then Discard again. It asks the
same when it would remove or change a link on the way from a `.env` to a file your
team doesn't have, even if git ignores that file: say you put the link in place of
your team's `.env`, or `.env` leads to the file through a second new link. If a
`.env` links to a file your team shares, edits in that file are undone like any other.
When `.git/info/exclude` is the file it names, make that one writable, or replace the
link there with a copy, and leave it where it is.

Windows and most Macs take `Foo.yml` and `foo.yml`, or a folder `A` and a file
`a`, for the same file. When a teammate's change would put two such names side by
side, sync stops, changes nothing and names both. Rename your own file and choose
Retry, or ask a teammate to rename theirs. With read-only access, ask a teammate
to rename it: your own rename is not sent. Changing only the case of a letter
such as É is refused too; choose another name.

When both names are already in the repository, don't rename or delete them in the
app. If you edited one of them, copy it somewhere else first, since these steps
put back the committed text. Then rename one in a terminal, in the collection's
folder:

```sh
git mv Foo.yml Foo-2.yml
rm Foo-2.yml
git restore Foo-2.yml foo.yml
git commit -m "Rename Foo.yml"
```

Don't leave out the second line (`del Foo-2.yml` in Command Prompt): the file can
hold the text of `foo.yml`, and git doesn't always notice. For a file and a
folder, `git mv` takes the one you see on disk. Delete it under its new name,
then `git restore` that name and the other one. Then choose Retry in the Team
sync dialog. If a teammate already renamed one, and you have no changes that aren't
saved and pushed, close Apinata, run `git fetch` and then
`git reset --hard "@{u}"` twice, and open Apinata again: the first run can leave
one of the files missing.

The same steps help when sync says that both names are in git's index, which a
merge, a squash or a cherry-pick in a terminal can do. Here, close Apinata before
the first step and open it again after the last, since an automatic commit in
between would leave out a file. In a rebase, run `git rebase --continue` instead
of the `git commit`. Resolve any open conflict and `git add` that file before
this last step. Don't just abort: git then deletes the one file on disk, and
automatic sync would delete it for everybody. Even if another message says to
abort, close Apinata first and restore afterwards: after `git merge --abort` run
`git restore Foo.yml`, and after `git rebase --abort` restore the file that
`git status` lists as deleted. If no merge or rebase is open and you staged your
own `foo.yml` by mistake, `git restore --staged -- foo.yml` takes it out again.
Run the same command with the new name when sync says that git's index could not
be corrected. Put a name with special characters in single quotes, or in Command
Prompt in double quotes.

A name can't be a file on one side and a folder on the other either. When you add
a folder `a` and a teammate adds a file `a`, or the other way round, sync stops,
changes nothing and names it. Rename yours and choose Retry; both are kept. A file
that the sidebar doesn't show can be renamed in your file manager. With read-only
access, ask a teammate to rename theirs.

Sync also stops when your copy and the team's have no commit in common. This can
happen when the team replaced its whole history and Apinata never saw the old one.
It changes nothing then. To go on, close Apinata and copy the whole collection
folder to another place. Run `git reset --hard "@{u}"` in the collection's folder,
which replaces your saved work with the team's. Put back only what you changed
yourself, since the team may have removed the rest on purpose, and open Apinata
again. Keep the copy until you have checked that nothing of yours is missing.

A pull never replaces a file of yours that git doesn't track, such as your own
`.env`, when a teammate shares one with the same name. If you have no `.env`, or
the same one, the shared one arrives and git tracks it from then on. If yours
differs, sync stops and the Team sync dialog names the file; Show in file
manager opens the collection's folder. Move your file out of the collection
folder and sync goes on by itself; choose Retry if it doesn't. Renaming isn't
enough: automatic sync may send the renamed file to your team.

From then on the shared `.env` belongs to the team. What you change in it is
sent to everyone, also a secret that the app saves there. If you can only read
the workspace, a change pauses sync and Discard brings the team's version back.
When the team removes the file, it is deleted here too. So keep personal values
in secret variables instead. A shell variable doesn't help, because `.env` wins
over it.

When a teammate deletes or renames a file that another program holds open here,
or whose folder is read-only, the pull goes through but the old file stays.
Apinata then commits, pulls and switches nothing in that repository until the
file is gone, so it doesn't come back for everyone. The Team sync dialog, or the
message after a pull, names it. Close the program that uses it and choose Retry,
or pull again, or delete the file yourself. If you want to keep it and can write
to the workspace, rename it or change something in it: then it counts as yours,
and automatic sync sends it to your team as a new file. With read-only access,
move it out of the collection folder instead: a renamed or changed file pauses
sync, and Discard deletes it.

After a branch switch that could not write a file here, automatic sync commits,
sends and fetches nothing until the file is written, so its old text never goes to
your team. The Team sync dialog names the file. Make its folder writable or close
the program that uses it, then choose Retry; the next change to a file of the
collection starts sync again too.

If you can write to the workspace, automatic sync sends and fetches nothing
while a file has a conflict from a merge, rebase, cherry-pick or stash of your
own, or no branch is checked out, and the Team sync dialog says what it waits
for. Resolve the file, then stage it in Changes or run `git add`, and sync goes
on by itself.

A folder in the collection that is a git repository of its own, and that git doesn't
track yet, is not committed or sent to your team, for example a submodule a teammate
removed while your copy still holds its files. The app tells you once each time it
runs, and the Team sync dialog lists the folder as long as it is there. Your copy
stays on your disk. To share it on purpose, use `git submodule add`. With read-only
access nothing of yours is sent, so the app doesn't name these folders.

A submodule that your branch moved past, for example because a teammate updated it, is
left out too, and the Team sync dialog says how to get the branch's version. One that
you moved yourself is committed and sent, and the app tells you when your version may not
include your team's last update of it. If it isn't clear that you moved it, it is left
out, and you can commit it with `git add` and its name. Before you get the branch's
version, copy the files in the submodule that git ignores to a folder outside your
collection's git repository, since the command may replace them.

If your team puts files or a submodule in the same place, sync stops and changes
nothing, so that the two are not mixed. The dialog says what to move. If git tracks
files of your team in the folder, move only its `.git` to a folder outside your
collection's git repository, and leave the other files where they are. Otherwise move
everything in it there, hidden files too and `.git` last, and leave the folder itself
empty. A submodule of this repository may come back to the copy it left there, unless git
tracks files in the folder or can't read the copy's commit.

If your team puts files in the place of a submodule that you still have, sync stops when
the folder may hold commits that your branch's version lacks. Don't move that folder:
commit and push what you changed in it, copy the files there that git ignores to a folder
outside your collection's git repository, and run `git submodule update --init
--recursive --checkout` with its name in the top folder of your git repository.

Sync also stops when a tracked folder or submodule seems to have been moved into such
a folder, for example because you renamed a folder with a `.git` in it: going on would
delete it for your team. If you renamed a folder, rename it back, or move its `.git`
to a folder outside your collection's git repository. Either way, everything in the
folder is then sent to your team, so first move out what should stay yours. If you
moved files into a repository of your own, move them back and leave its `.git` alone.
Move a submodule back, then use `git mv` to move it. If your team should lose the files,
stage the deletion in Changes. Changes lists no submodules: if your team should lose one,
run `git rm --cached` with its old path in the top folder of your collection's git
repository. If git asks you to stage `.gitmodules`, do that first. Sync then goes on by
itself.

When the server refuses a push, the dialog says "The server refused the push"
and lists each finding with its file and git ref; when it found secrets, it says
so. Remove the secrets or fix what it names, save, then choose Retry.

If the workspace itself is no longer on the server, or you no longer have access to
it, sync stops. The Team sync dialog says so and counts the local commits that were
never sent. The files in the folder stay as they are. Ask your team whether the
workspace was replaced; Team workspaces in the dialog leads to the list, where you can
open the new one. Keep the old folder until you have what you need from it, and make
your changes again in the new workspace instead of copying whole files: an old file can
bring back what your team removed, such as a leaked secret.

### When a team replaces its history

A team sometimes replaces the history of its repository, for example to take out
a secret that was committed by mistake. A server restored from a backup looks the
same: the newest changes are gone. Apinata notices, and does not send the removed
commits back.

A team collection goes over to the new history by itself. What you had not sent
yet is kept, but several commits become one, and a file that both sides changed is
settled as usual. The app says how many files changed or went away, and the Team
sync dialog repeats it.

In any other collection, pull and push stop, change nothing and name a command. If
nobody fetched here since, a push only asks you to pull first; the pull then names
the command. Run it in the collection's folder, while that branch is checked out and
before you commit or fetch again. If the message first asks you to move a file of
your own, do that before you run the command, or the file is replaced. After that,
pull or push once more: Apinata looks again and names a new command if one is needed.

- `git rebase --onto` takes over the new history and puts your own commits on top.
  If git reports a conflict, `git rebase --abort` takes you back. When you solve
  it instead, don't keep a file that the team removed. What you changed only inside
  a merge commit is not carried over; get it back as described below.
- `git reset --keep` goes back to a state without the removed commits. Apinata names
  it when it can't tell which commits are only yours, for example because you had
  merged the new history or another branch by hand. Your commits are kept aside,
  and you copy back what you had not sent, as described below. A team collection
  stops with this command too when several histories were replaced; press Retry
  after you ran it.

A push also stops when your branch still holds commits that were removed from
another branch, even if you replaced that history yourself. This happens when you
merged the other branch into yours, or made yours from it, before it was replaced or
amended. The other branch can also be one of another remote, such as the project you
made a fork of; the message then names it as `upstream/main`. A team collection
stops in the same way, with the command in the Team sync dialog; press Retry after
you ran it. If a teammate pushed while you have such work unsent, and the main branch
of a remote still has that work, team sync stops and names a `git merge` instead. It
keeps all your commits; press Retry after it. With the Read role this can come back
after the next push of a teammate. If the server refused a secret and Retry would
fold such work into one commit, team sync stops too and names the reset. A pull by
hand still works. Pushes go on stopping until the removed commits are out of your
branch, however long ago they were removed. Git itself doesn't check this, so
`git push` in a terminal sends the branch as it is.

You can use a branch again after it was merged into the main branch: set it back,
push it by force in a terminal, and later merge the main branch into it. Its old
commits don't stop you while the main branch has all of them. Before such a push,
Apinata asks the server whether that is still so. If the main branch has moved on,
pull first. If the server has another main branch now, the message names two
commands that tell Apinata. If a teammate pushed to your branch meanwhile, a pull
names a `git merge`. Use that and not a rebase: a rebase copies the old commits, and
Apinata can't recognize the copies if they are removed later.

Know these limits:

- **Replace the secret.** It is still in older clones and backups.
- A secret can still be sent again when you had renamed or copied its file, when
  you had edited the file and choose Use mine, or when you copy the file back.
  With `merge=union` in `.gitattributes`, git keeps both sides without asking, so a
  removed line right beside one that you had edited can be sent again.
- Apinata knows only what was fetched. If nobody fetched here since a branch was
  replaced, or the branch was deleted or renamed after that, its removed commits
  can still go along with another branch.
- If Apinata doesn't know the main branch of the remote, a branch that you use again
  after its merge goes on being stopped, also after you ran the named command. This
  can happen in a repository that wasn't cloned. `git remote set-head <remote> --auto`
  tells it.
- The same goes for a branch of your fork that was merged only into the original
  project. Bring the main branch of your fork up to date, fetch, and push again.
- If the main branch lost those commits once and has them again, for example because
  a merge was undone and repeated, Apinata can go on stopping your branch, for 90 days
  or longer. When you are sure that nothing was removed on purpose, `git push` in a
  terminal sends it.
- With more than one remote, a push also stops when a teammate sets the main branch
  of their fork back. Work that was merged into another remote's main branch doesn't
  stop it, once Apinata knows the main branch of both remotes;
  `git remote set-head <remote> --auto` for each of them tells it.
- For the same reason, a removed commit can still be sent while another remote's main
  branch has it. For example, the main project removed it too, but that wasn't fetched
  here; or it was removed from a side branch that a fork had merged into its main
  branch. The same happens when a project made another branch its main one and Apinata
  still knows the old one. Fetching doesn't update that; run
  `git remote set-head <remote> --auto` for each remote.
- If a team collection has merged a branch and that one is replaced before your
  changes have reached the server, its removed commits can go along too.
- If you push to another address than you fetch from, Apinata only notices a
  rewrite once Apinata itself has pulled or fetched there.
- Git forgets a removed commit about 30 days after the fetch that brought it. If no
  pull, push or publish of Apinata ran since the history was replaced, Apinata can
  miss the rewrite. Fetching alone, in the branch picker or a terminal, doesn't look.
- After 90 days, Apinata may no longer recognize removed commits that you hold only
  in a tag, a stash or a detached HEAD.
- When the clocks of your team's computers disagree and you have a merge among your
  own commits, git's rebase can in rare cases bring a removed commit back.
- In a clone made with `--depth`, a replaced history can go unnoticed.
- Older versions of Apinata, and git itself, don't check for this. Ask everyone to
  update.

**Getting your old files back.** Apinata keeps the old commits on your computer for
90 days. The team's old commits stay longer while one of your branches still holds
some of them. List them:

```sh
git for-each-ref refs/apinata/rewritten refs/apinata/dropped
```

Names that end in `/team` are the last commit you shared with the old state, and
those in `/mine` are your own old state. The last part before that starts with the
time and an id of your old state; names that share that id belong together. Names
under `refs/apinata/dropped` are the last commits of the team's old state.

This lists the files that you had changed and not sent, except changes made only
inside a merge commit. It also leaves out a commit of yours that had been on another
branch or remote and was removed there; `git log` with the `/mine` name shows
everything. With several `/team` names, give them all:

```sh
git log --no-merges --name-only --format= refs/apinata/rewritten/.../mine --not refs/apinata/rewritten/.../team --remotes
```

Put the files of one into a folder beside the collection's repository, copy
what you need, and remove the folder again:

```sh
git worktree add --detach ../old-files refs/apinata/rewritten/.../mine
git worktree remove ../old-files
```

Copy back only what you changed yourself, and check it for the secret first: in a
team collection, a file that you copy back is sent to everyone.

**After a server was restored by mistake or from an old backup,** someone who may
write to the branch can put the old state back, as long as nobody has added
anything since. Look at each name under `refs/apinata/dropped` with `git log -1`
and send the one you want back:

```sh
git push origin refs/apinata/dropped/...:main
```

Everyone else gets it with their next pull.

Apinata never sends these kept commits to the server. They do go along when you run
`git push --mirror` or push `refs/*` yourself, clone the folder with
`git clone --mirror`, or copy the whole folder. To delete them earlier, first
take the removed commits out of your own branches, then run `git update-ref -d` with
each name; otherwise Apinata may keep them again.

## Importing and exporting

Collections come in from Postman v2.0 and v2.1, OpenAPI 3 and Swagger 2.0,
Insomnia v4 and v5, Thunder Client, Hoppscotch and HAR 1.2 captures (record one
with [`apinata capture`](#capturing-traffic)). The format is detected, or name
it with `--from`:

```sh
apinata import collection postman.json --into ./collections
```

Postman scripts are translated to Apinata's script API, and a call with no
translation is kept as written and listed in the import report.
`pm.visualizer.set(template, data, options)` renders its template with the
bundled handlebars.js and hands the result to `bru.visualize`, and
`pm.visualizer.clear()` clears it.

Bring environments along with `--env`, and for OpenAPI choose folders by path
segment instead of by tag with `--group-by path`:

```sh
apinata import collection openapi.yaml --into ./collections --group-by path
apinata import collection postman.json --into ./collections --env staging.postman_environment.json
```

When an OpenAPI description changes, `--update` refreshes a collection
imported from it: fields you have not edited are rewritten, new operations are
added, and requests whose operation vanished are listed as orphaned. `--prune`
also removes the orphans that are still as generated, and `--dry-run` only
reports. A request you restore after a prune is yours from then on: later updates
leave it alone and never delete or overwrite it. To track it again, delete it and
update from the description. `--into` is then the collection's own directory:

```sh
apinata import collection openapi.yaml --into ./collections/Shop --update --dry-run
```

A collection set up for OpenAPI sync in another app records its spec's link or
file in `opencollection.yml`. Leave the description out and `--update` uses that
source, grouped as recorded, and names it on stderr (a link is fetched like any
other; in the app, Update fills in the recorded source). The recorded source
updates the whole collection, so updating a folder still needs the description. The first update of such a collection does not know
which values were generated, so it adds new operations, keeps every request that
already differs from the description as it is and lists it under "differs", and
removes nothing. From then on updates work as above.

```sh
apinata import collection --into ./collections/Shop --update
```

An update never overwrites a request you edited, or one listed under "differs".
To take the description's version anyway, name the request with `--take-spec`,
using the path the update printed. It overwrites every field that differs from
the description; add `:FIELD,FIELD` (`target`, `headers`, `body`, `docs`,
`tags`, `vars`, `method`, `examples`) to take only those. The flag may be
repeated, works with `--dry-run`, and a path the update does not match stops it
before anything is written. Afterwards later updates treat the request as
generated again. In the app, the update preview has a Take from spec box on
each edited or differing request, and MCP's `import_collection` takes the same
paths as `take_spec`.

```sh
apinata import collection openapi.yaml --into ./collections/Shop --update --take-spec people/getUser.yml
apinata import collection openapi.yaml --into ./collections/Shop --update --take-spec people/getUser.yml:docs
```

Insomnia template tags are converted where Apinata has an equivalent. Faker
names that match a dynamic value become `{{$name}}`, `uuid` becomes
`{{$randomUUID}}`, and `now` in ISO 8601 or Unix seconds becomes
`{{$isoTimestamp}}` or `{{$timestamp}}`. A `base64` or `hash` tag on literal text
is computed during the import. A `response` tag that reads a plain JSONPath
(`$.data.token`, `$.items[0]`) or a header of another request in the same
collection becomes a post-response variable on that request, named like
`res_log_in_data_token`, and the value refers to it. Send the source request
first or run the folder in order, since it is never sent again on its own. Any
other tag becomes a variable named after the tag, and the import report says
why and asks for a value, so sending stops instead of sending the tag as text.

A Thunder Client collection export, or the single `tc_col_*.json` file its git
sync writes, imports with its folders, bodies and auth. Its test rows become
assertions: status, response time, JSON query, header and "is JSON" checks with
equal, not equal, contains, count, the comparisons and the type checks.
A JSON query compared with a number, such as `json.code` equal `11`, keeps the
number, so a JSON string `"11"` does not match it; the report notes each such
row. Collection and folder tests are copied onto each request below them, and a
`set-env-var` row that reads the body or a header becomes a post-response
variable, which sets a runtime value rather than the environment. A collection
base URL becomes the `baseUrl` collection variable that relative URLs start
with (or that variable itself, when the base URL is a single `{{variable}}`).
System variables such as `{{#guid}}`, `{{#email}}` and `{{#dateISO}}` become the
matching dynamic values; any other is kept, listed in the report and never sent
as text. Scripts use Thunder Client's own API and are left out with a note, as is
request chaining. File paths in multipart and binary bodies are kept and listed
for you to check. The old `thunder-tests/` database files are refused; export
the collection from Thunder Client instead.

To keep several descriptions in one collection, import each into its own folder
with `--folder`. The folder is created when missing and must not hold requests
yet. The imported collection's own auth, headers, variables, scripts and docs go
on that folder, its environments are added to the collection (one whose name is
taken gets a new name and a note), and `--update --folder` refreshes just that
folder later:

```sh
apinata import collection openapi.yaml --into ./my-api --folder Shop
apinata import collection openapi.yaml --into ./my-api --folder Shop --update
```

Environments from Postman, Thunder Client and Hoppscotch go into an existing
collection. A Thunder Client secret goes to the keychain like any other; an
encrypted value cannot be read, so it comes in empty with a note to enter it,
and a global or local Thunder Client environment is better imported with
`--global`:

```sh
apinata import environment staging.json --collection ./my-api
```

With `--global` each file becomes a new global environment instead. A Postman
globals file is named after its `name`, or `Globals` when it has none; a name
that is taken gets a suffix and a note, and nothing is merged into an existing
environment. Secret values go to the keychain, and disabled variables stay
disabled. In the app, use Import… in the global environments dialog's "…" menu:

```sh
apinata import environment workspace.postman_globals.json --global
```

A Postman data export (Settings, Export data) comes in whole. Give the zip, the
folder it unzips to, or that folder's `archive.json`; in the app, choose it in
Import collection or drop it on the window. Each Postman collection becomes its
own collection, and each gets a copy of every exported environment, with secret
values kept in the keychain. The export's globals become a new global
environment, as `import environment --global` adds one, and `--no-globals`
leaves them out; without a profile directory they are listed as not imported.
The zip is read in memory and never unpacked; one over 256 MiB, with more than
10,000 files or 512 MiB of content, is refused. An entry that cannot be read is skipped, the rest is still
written, and each skipped entry is listed on stderr as `not imported:` with its
reason; the command then exits 3:

```sh
apinata import postman-export ~/Downloads/postman-export.zip --into ./collections
```

One curl command becomes a request. Give it a file, or leave the file out to
read stdin; in the app, paste the command into the URL bar instead:

```sh
apinata import request command.txt --from curl --collection ./my-api
```

Anything that did not carry over as is gets a note on stderr. Credentials in a
HAR capture become valueless secret variables of a `Capture` environment.

A collection also goes out as a Postman v2.1 file, with `--out -` for stdout.
`--env-dir` writes each environment beside it with secret values left empty,
and whatever the file cannot carry, such as assertions, is noted on stderr:

```sh
apinata export ./my-api --format postman --out my-api.postman_collection.json --env-dir ./envs
```

Scripts are translated to Postman's script API on the way out, each call
becoming its `pm` counterpart. A call with no Postman translation is kept as
written and noted. `--keep-scripts` exports every script
unchanged instead; in the app, "Export collection to Postman, keeping scripts as
written…" in the Export collection submenu of the app menu or a collection's
sidebar menu does the same:

```sh
apinata export ./my-api --format postman --keep-scripts --out my-api.postman_collection.json
```

In the app, "Export all to Postman…" in the environment editor's "…" menu, or
"Export all environments to Postman…" in the command palette, writes the same
files to a folder you pick, and the global environments dialog has the same
button for the global set. Saved files are
exported, secret values stay empty, and a file of the same name is replaced.

`--format openapi` writes an OpenAPI 3.1 description instead, with environments
as servers, so it takes no `--env-dir`:

```sh
apinata export ./my-api --format openapi --out my-api.openapi.json
```

With `--format openapi`, an output file ending `.yaml` or `.yml` gets YAML with
the same keys in the same order; any other name, and `-` for stdout, gets JSON.
`--format openapi-yaml` writes YAML whatever the name. In the app, name the file
`.yaml` in the save dialog:

```sh
apinata export ./my-api --format openapi --out my-api.openapi.yaml
```

`--format html` writes one self-contained documentation page that opens
offline. Environments are left out unless you pass `--include-environments`,
and credentials from auth are never written:

```sh
apinata export ./my-api --format html --out my-api.docs.html
```

`--include-scripts` adds each request's assertions and scripts as escaped code
(never run), and `--include-environments` adds a section with every
environment's variables as written, unresolved; secret variables show a mask
instead of their value.

## Legacy .bru collections

A collection in the legacy .bru format converts to YAML, into the new folder
`--out` names, leaving the original untouched. The desktop app offers the same when
you open one:

```sh
apinata convert ./old-api --out ./my-api
```

`--in-place` converts where the collection is and deletes the .bru files only
after every YAML file is written, and needs `--yes`; `--dry-run` lists what would change and
writes nothing. A request whose file name is kept for settings, such as `workspace.bru` in
the root, gets a number, and a `note:` line names both files.

## MCP server

`apinata mcp` serves a collection to an AI agent over stdin and stdout:

```sh
apinata mcp --collection ./my-api
```

Tools that resolve variables use the `environment` they are given, else the server's
`--env`, else the collection's preset default environment while it exists; `--no-env`
starts the server with no default environment.

A client config looks like this:

```json
{"command": "apinata", "args": ["mcp", "--collection", "/path/to/my-api"]}
```

The agent can read, search, create, edit, move and delete requests, folders and
environments (and the global environments, with the `_global_environment`
tools under the same secret rules), import a request, send a request, run a folder, list and clear
cookies, set or delete one cookie, list the trusted hosts, and read the git status and one file's
diff since the last commit, and commit collection changes locally with
`git_commit` (the repository's hooks run; nothing is pushed). It can also find and replace text across the
requests and folder and collection scripts with `replace`, which only previews the hits until `dry_run` is set
to false.

Every result is scrubbed of the secret values the session knows, which show as `<secret>`;
credential headers and cookie values show as `<redacted>` or `[redacted]`. Those markers are
never written back as values. `update_request`, `update_folder` and the environment update
tools keep the stored value of an entry sent back exactly as it was read, also when the
entry moved in its list or only another of its fields changed. A marker in a new or changed
value is refused and nothing is written, and so is one in the text of any other tool that
stores what it is given (a name, a URL, a replacement, a cookie, a runtime variable, a
hand-written example or the text of an import): give the value as a `{{variable}}` instead. A marker a file already
holds stays as it is, and `replace` can still search for one.

These are all the tools the server offers.

Reading the collection:

- `get_collection`: the collection's name, root, environments, default environment and any files that failed to load.
- `list_items`: the folders and requests as a tree, one folder or one page at a time on a large collection.
- `search`: find text in requests' names, URLs, headers, bodies, scripts and docs, and in folder and collection scripts, never in secret values.
- `check_collection`: the `apinata check` report, without sending anything.
- `read_request`: one request file, with its saved examples; for a WebSocket, Socket.IO, gRPC or MCP request, its own section with its saved messages or calls.
- `read_folder`: the headers, auth, variables and docs a folder (or the collection root) shares.
- `list_trusted_hosts`: the hosts this collection may reach without approval, and the denied ones.

Changing requests and folders:

- `update_request` and `update_folder`: change only the fields sent. A WebSocket, Socket.IO, gRPC or MCP request's own section is sent whole, and a gRPC proto file must stay inside the collection. An MCP request's local command is written here but never run by the server: the app asks before running it, and the result's `notes` say so when the command line was written or changed. When the saved calls of such a request change, `notes` say that the app sends them to a command you may already have allowed, without asking again; a request over HTTP gets neither note.
- `create_request` and `create_folder`: add a new HTTP, GraphQL, WebSocket, Socket.IO, gRPC or MCP request, or a folder. A new MCP request starts as a local command with no URL.
- `import_request`: create a request from a curl command, without sending it.
- `import_collection`: add a Postman, OpenAPI, Swagger, Insomnia, Thunder Client, Hoppscotch or HAR collection as a new folder, or refresh an earlier OpenAPI import with `update`.
- `clone_request` and `clone_folder`: copy an item beside itself under a new name.
- `rename_item` and `move_item`: rename an item, or move it into a folder or next to a sibling.
- `delete_item`: move an item to the trash; one the trash cannot take stays where it is. If the Recycle Bin can never hold it, you can delete it for good in the app, but this tool cannot.
- `restore_item`: put back the item the newest delete moved to the trash.
- `restore_pruned`: put back the requests one pruning `import_collection` update moved to the trash.
- `replace`: find and replace text across the requests and folder and collection scripts, previewing until `dry_run` is false.

Sending, examples and exports:

- `send_request`: send one request and return its response. `contract` checks the response against the collection's OpenAPI description; see [Contract checks](#contract-checks). It refuses MCP requests: an HTTP one is pointed at `mcp_call` and `run_folder`, and a stdio one is not run.
- `ws_exchange`: open a WebSocket request, send its saved messages or text, and return what arrives until a count, an idle gap, a time limit or a close; at most two at once, closed before it returns, and a host other than a local or trusted one needs approval as for `send_request`.
- `grpc_call`: call a gRPC request's method with its saved messages or `data`, and return the events and the final status; at most 100 received messages, a deadline of 30 seconds by default (60 at most), at most two at once, and a host other than a local or trusted one, for the call or for reflection, needs approval as for `send_request`.
- `grpc_methods`: list a gRPC request's services and methods with their kinds, and one method's example input (the request's own method by default), from its proto file or by reflection; the list is capped at 256 KiB, a proto file reaches no host, and reflection to a host other than a local or trusted one needs approval as for `send_request`.
- `mcp_call`: call one saved call or one named tool of an HTTP MCP request, and return its result row with its tests and assertions and the tool's answer, cut at 32 KiB by default (1 MiB at most); arguments are at most 1 MiB, scripts run once approved, a stdio request is refused, and a host other than a local or trusted one needs approval as for `send_request`.
- `run_folder`: run every request under a folder; `parallel` sends up to that many of each iteration at once, as `--parallel` does, and every send still needs a trusted host. `contract` checks each HTTP response against the collection's OpenAPI description, and a failed check fails its request; see [Contract checks](#contract-checks). gRPC requests are called with their saved messages; their call hooks, assertions and tests run as in `apinata run`, the hooks once approved like other scripts, and a request whose checks gave no verdict passes on status OK. Each result whose call started carries `grpc` with the method, status, status name, message, message counts and duration. MCP requests over HTTP run each saved call as its own result, in order on one session, with their scripts, assertions and tests; a call passes unless the tool reports an error, or by its checks when any gave a pass or a fail, and its result carries `mcp` with the call, title, tool, error flag and duration. They run only one at a time, so a run with `parallel` above 1 skips them, and an MCP request that runs a local command is skipped and never started. A skipped result carries `skipped_by` with what skipped it: `bail`, `script_stop`, `script` or `cancel`.
- `run_load`: a load test of local hosts only, 1 to 64 users for at most 300 seconds; it returns the same JSON report as `apinata run --users` with `--format json` and the same settings. A remote host is refused and no approval is filed, even for a trusted host.
- `generate_code`: write a request as code, sending nothing.
- `oauth2_token`: show, fetch, refresh or clear a request's or folder's OAuth 2.0 token, never returning the token.
- `save_example`, `rename_example` and `delete_example`: keep the last response as a saved example, or rename or remove one.
- `add_example`: write a response example by hand, sending nothing, for `mock_start` to serve.
- `scrub_example_userinfo`: remove usernames and passwords from the URLs saved examples recorded, previewing until `write` is true.
- `export_har`: the last exchange of a request as HAR, with secrets and credentials replaced by `[redacted]`.
- `export_openapi` and `export_postman`: the whole collection as OpenAPI 3.1 or Postman v2.1 text, without secret values.
- `graphql_schema`, `graphql_format` and `graphql_validate`: fetch a GraphQL schema, and format or check a query.
- `mock_start`, `mock_hits` and `mock_stop`: run the mock server on `127.0.0.1`, optionally under a fault scenario (`scenario`, `seed`), read what it answered, stop it.
- `capture_start`, `capture_read`, `capture_stop` and `capture_import`: record an app's traffic through a proxy on `127.0.0.1` after you approve it, read it, stop it, and add the recording as requests.

Session state:

- `list_cookies`, `set_cookie`, `delete_cookie` and `clear_cookies`: read and change this session's cookie jar.
- `list_runtime_variables`, `set_runtime_variable` and `clear_runtime_variables`: read and change the variables responses captured this session.

Environments:

- `read_environment`: one environment's variables, secrets by name only.
- `create_environment`, `duplicate_environment`, `rename_environment`, `update_environment` and `delete_environment`: manage the collection's environments.
- `list_global_environments`, `read_global_environment`, `create_global_environment`, `duplicate_global_environment`, `rename_global_environment` and `update_global_environment`: the same for the global environments, which cannot be deleted from MCP.
- `list_secret_renames`: stored secrets that renames since `ORIG_HEAD` left under an old name, names only; `apinata env renames --move` or the app moves them.

Git:

- `git_status` and `git_diff`: the changed files, and one file's changed sections and line diff since the last commit.
- `git_commit`: commit collection changes locally. A folder is refused while a file in it has a conflict, and a git repository of its own inside it is left out and named in `left_out`. So is a submodule at another commit than the branch has, unless you moved it there. `note` names submodules committed at a version that may not include your team's last update.
- `git_branches`, `git_switch_branch`, `git_pull` and `git_push`: list and switch branches, and sync with the upstream.

The agent can also work with branches and the remote. `git_branches` lists the
local branches and the remote branches as of the last fetch, and never fetches.
`git_switch_branch` switches to a local branch, or to a remote one as
`<remote>/<name>`, and is refused while a tracked file has uncommitted changes.
Untracked files are carried over, unless the branch holds one of them; then the
switch is refused with the files named. A switch or pull that would put files or a
submodule into an untracked folder that is a git repository of its own, and that git
does not ignore, is refused too, and changes nothing. A submodule of this repository
may come back to the copy it left there, unless git tracks files in the folder or
can't read the copy's commit. `git_pull`
fast-forwards the current branch to its upstream, and `git_push` pushes it to
its existing upstream, never forced and never setting a new upstream. Both stop
when the team replaced the history of the branch. `left` in the answer of
`git_pull` and `git_switch_branch` names files that could not be removed or
written here yet and says what to do. Commits, pulls and switches wait until that
is done. Pull and push follow the same
trust rule as sends: a remote on a host other than a local path, a `file://` URL,
`localhost` or a loopback address needs that host trusted for the collection, and
an untrusted one is refused before git runs and waits for your approval in the
desktop app.

The desktop app and the MCP server share a lock on the repository, `apinata.lock`
in its git dir. The app holds it while it pulls or switches branch, and every
MCP tool that writes collection files or git state (edits, imports, deletes and
restores, the collection's environments, `git_commit`, `git_switch_branch`,
`git_pull` and `git_push`) holds it for the whole call, so neither lands half
way through the other. The lock belongs to the repository, so two collections in
one repository share it, and a linked worktree has its own. A tool that finds
the lock taken waits up to 2 seconds, then changes nothing and returns an error
result (`isError` true) with this text:

```text
a pull or branch switch is running in the app, or another tool is changing this collection; try again
```

Read-only tools never wait for the lock, and outside a git repository there is none.

`send_request` takes `body_filter`, a JSONPath for a JSON response or an XPath for an XML one,
and returns only the matched text, so an agent can read a large list in parts. `total_bytes`
stays the whole body's size, `truncated` says whether the matches were cut to `max_body_bytes`,
and a bad expression is an error that sends nothing.

The agent can check the collection with `check_collection`, which returns the same
report as `apinata check --json` (undefined variables, missing files, script syntax
errors) and sends nothing; `env` limits it to one environment.

`set_cookie` stores one cookie as if a response from its `url` had set it, so later sends to
that domain and path carry it; setting one contacts no host. `domain` widens it to a parent
domain of the URL's host, and a domain the URL could not set is refused. `delete_cookie` takes
the `domain`, `path` and `name` a `list_cookies` entry shows and says whether anything matched.
Neither tool ever repeats a cookie's value.

`set_runtime_variable` gives a session variable a value, so the next
`send_request`, `run_folder` or `mcp_call` resolves `{{name}}` to it, and
`clear_runtime_variables` removes some or all of them. They touch no file and no
secret, and their results never repeat a value.

The agent can write a request as code with `generate_code`, in any
target `apinata gen` knows. Secret values come out as `<secret>`, and nothing
is sent.

`graphql_schema` fetches a GraphQL request's schema by introspection, as
`apinata graphql schema` does, and returns it as SDL or as the JSON answer. It
sends like `send_request`, so a host other than a local one needs the same
approval.

`graphql_format` and `graphql_validate` format and check a GraphQL query, as
`apinata graphql fmt` and `apinata graphql validate` do. Each takes either a
GraphQL request's `path` or raw `query` text. `graphql_format` rewrites a
request's saved query in place, only when it changes; `graphql_validate` checks
syntax, and with a `schema` (SDL or an introspection answer) the query against
it. Nothing is sent and no approval is needed.

The agent can also start the same mock server `apinata mock` runs from the
collection's saved examples with `mock_start`, read what it was asked with
`mock_hits`, and stop it with `mock_stop`. The mock always listens on
`127.0.0.1`, only one runs per session, and it stops when the session ends.
Starting it needs no approval because nothing leaves your machine.
`mock_start` takes `env`, `port`, `delay_ms`, a
[fault scenario](#fault-scenarios) as `scenario` and a `seed` for its random
draws. Its result lists the usable scenario names, and an unknown or invalid
name is an error that lists them. A request can still pick another scenario
with its `x-mock-scenario` header; to change the default, stop the mock and
start it again. Each `mock_hits` entry carries the `scenario` it ran under and
the `fault`: its `kind` (`error`, `rate_limited`, `closed`, `reset`, `other`,
or null when the scenario only added latency), the `delay_ms` it added and,
when the body was cut, `body_sent`, the body bytes that were to go out first. A
`closed` or `reset` fault without `body_sent` ended the connection before any
answer; `status` is then the status that would have been sent. An answer that
had no body to cut and so went out whole shows as `closed` with a `body_sent`
of 0, also under a `reset` scenario. The `mock_hits` result also carries
`refused_connections`, how many connections were closed unanswered at the
[connection limit](#connection-limits-and-timeouts), and `unread_answers`, how
many answers were dropped because the client stopped reading them.
The agent can record another app's traffic the way `apinata capture` does.
`capture_start` names the hosts the proxy may reach, a time limit of 1 to 60
minutes (10 by default) and, for a reverse proxy, the `upstream` URL. The first
call only files a request: you approve it once in the desktop app with **Allow
once**, and the agent calls `capture_start` again with the same arguments. The
proxy listens on `127.0.0.1`, refuses every host you did not approve, passes
HTTPS sent to it as a forward proxy through unrecorded, and stops at its time
limit.
`capture_read` pages through the recorded exchanges with credentials and secret
values masked, `capture_stop` closes it, and `capture_import` adds the stopped
recording to the collection as a new folder of requests, as `import_collection`
does for a HAR file. A request sent to the capture's own port is refused.
`save_example` keeps the last response `send_request` got for a request as a
saved example, with every secret value the request knew replaced by its
placeholder, and `read_request` lists a request's examples. `rename_example` and
`delete_example` rename or remove a saved example by name, refusing as `apinata item
rename-example` and `rm-example` do.

`add_example` writes a response example by hand without sending anything: a
`status` from 100 to 599 with an optional status text, at most 100 headers and a
body under 2 MiB. The name takes at most 256 bytes and the description at most
16 KiB. As on every tool, a path takes at most 4096 bytes and an environment name
at most 256; a longer one is refused before the tool runs.
The body is saved as written, its kind (JSON, XML, HTML or
text) taken from the Content-Type header, and a binary Content-Type with a body
is refused. Secret values, cookies and credential headers are masked as for
`save_example`: each secret value the request knows under the chosen environment
becomes its placeholder, in the name, description and status text too, so
`mock_start` serves the masked text, and `masked` names the headers that
changed. A request whose variables do not resolve under that environment is
refused, since its secret values cannot be checked. A call refused for its
path, name, values or a size says that nothing was written, and a save that
cannot write the file says that the request file was not changed.

Every other text a tool takes is size limited as well, nested ones included (a
file path inside a request's body, a header name, a message title). A name,
title, tag or method takes at most 1024 bytes; a URL, description, commit
message, search query or pattern at most 64 KiB; a body, docs text, message or
any value at most 2 MiB; and one call at most 8 MiB of text in all. A refusal
names the argument, its size and the limit, and nothing is written. The text
given to `import_collection` and `import_request` has no limit of its own, and
neither has an argument that only picks something stored, such as the example
`delete_example` names. A request, folder or environment that already holds a
longer value still opens with the read tools, and `update_request`,
`update_folder` and `update_environment` accept that value sent back unchanged
beside other edits; only a new or changed value is measured.

`update_environment` and `update_global_environment` take an `extends` field: a
name sets the environment's parent, `null` clears it, and leaving it out keeps it.
They refuse the same parents `apinata env extends` does, with the same message, and
the read tools report the parent as `extends`.

The server also lists the collection's requests, folders and environments as MCP
resources (`apinata://<collection>/<path>`, read-only JSON, secret values never
shown) and offers three prompts: `write_tests`, `document_folder` and
`explain_failure`. Prompts and resources never send anything.

Clients can subscribe to a resource with `resources/subscribe` and stop with
`resources/unsubscribe`. When a file changes outside the server, such as an
edit in your editor or a `git pull`, a subscribed resource sends
`notifications/resources/updated`, and an added or removed request, folder or
environment sends `notifications/resources/list_changed`. A tool call that
writes collection files also sends `list_changed`; the read-only tools never
do. Change notifications are debounced, so a burst of edits arrives as one
after about 250 ms.

The agent may edit collection files freely, since git tracks them. Global
environments live outside git, so the agent cannot delete one; delete it with
`apinata env rm --global` or in the app. Sending to a
host other than `localhost` or a loopback address, or to any
[Unix socket](#unix-sockets), needs approval: the request waits for you to
approve it in the desktop app, or you can trust the host beforehand. Denied
hosts are refused outright. Under a PAC proxy the same goes for the host the PAC
file is downloaded from and any host its download redirects to, for sends and
link imports alike.

```sh
apinata trust add api.example.com --collection ./my-api
apinata trust list --collection ./my-api
```

`apinata trust list` prints the trusted hosts, then the denied ones;
`apinata trust deny` and `apinata trust remove` change the lists. Each takes a host or a
pasted `http` or `https` URL, which keeps only its host, or a socket as `unix:/path/to.sock`. In the desktop app the same lists
are on a collection's AI access settings tab, and Preferences has an AI agents (MCP) page
with the connect command. A host on both lists is denied. Each entry names one host;
ranges and patterns are not supported. A denied range or pattern that Apinata can't read as a
host, such as `*.example.com` or `10.0.0.0/8`, pauses the collection's trusted hosts until it
is removed. The list shows it with a warning, and `apinata trust remove '*.example.com'`
removes it.

`apinata trust list` also prints the name this collection is stored under and the file, for
editing by hand: paste the name, quotes included, as the entry's key. Entries that spell the
same folder with doubled or trailing slashes or `/.` count as one, and so do `C:\work\api` and
`c:/work/api` on Windows. A refusal in any of them wins, and what it overrides is removed at the
next save. Trusted hosts that are only paused, as above, stay and count again once the entry that
pauses them is removed. A name that goes through a symlink or `..` counts as another folder. So
does one that differs in letter case, except that on Windows the case of a drive letter, and of
the server and share in a network path, makes no difference.

The desktop app and the MCP server run a collection's scripts only once you approve them.
Over MCP, scripts never get packages or file access, even when the collection allows them in
the app; such a refusal comes back with a note to run the request from the app or the CLI.
`apinata trust scripts` prints every script text in the collection not yet approved (scripts,
script variables and assertion expressions), asks once, and on `y` approves exactly those and
allows scripts for the collection; `--yes` skips the question. `apinata run` does not ask.

```sh
apinata trust scripts --collection ./my-api
```

While another program is changing the trusted hosts or the script approvals, Apinata waits up
to two seconds, then says `another program is changing this file; try again` and changes
nothing. The command exits with 3. In the app, an approval request stays open, so you can
answer it again.

## Updates

```sh
apinata update --check
apinata update
```

`apinata self-update` is the older name and still works the same way.

`--check` only reports, and exits 2 when an update is available (see the [exit codes](#exit-codes)). It lists
what changed in every release newer than yours, newest first, grouped into new
features, fixes and so on. A change that closed two or more issues lists each of
them under it, by name and number; in JSON they are the change's `issues`. When
the list does not reach back to your version, it points at the download page for
the older ones; when the notes cannot be loaded it says so and still offers the
update. `--check --format json` prints
`current`, `available`, `notes` (the releases, or null), `older_not_listed`
(true when the list stops short of your version, so older notes are on the
download page) and `notes_error`.
In the app, use Check for updates, in the command palette or the app menu's Help
submenu; View notes in the update notice shows the
same lists, and installing stays a separate step. Later hides the notice; the
status bar then shows Update to and the version, and a click there brings the
notice back until you close the app. Otherwise the status bar shows your
version, which opens About Apinata. A narrow window hides both; Check for updates and
About Apinata stay in the command palette. The app also checks by itself when it
starts, at most once a day; turn that off with Check automatically under
Updates in Preferences. The updater replaces a standalone CLI binary, an
AppImage, a macOS `.app` or the Windows installer's install. It leaves a `.deb`
install to the package manager and the CLI that ships with the app to the
app's own update, and says why. A build without an update source never checks;
it says "Update checks are not configured for this build".

## Release files

The app and CLI files in a release keep the version in their names. The download links in
the [README](README.md#download-and-install) are copies of the app files under
fixed names, and they are not in `SHA256SUMS`, so check the versioned files.

Each release holds these files, where `<v>` is the version:

| Platform | Desktop app | Command-line runner |
| --- | --- | --- |
| Linux x86_64 | `apinata-app_<v>_amd64.deb`, `apinata-app_<v>_x86_64.AppImage` | `apinata-<v>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `apinata-app_<v>_arm64.deb`, `apinata-app_<v>_aarch64.AppImage` | `apinata-<v>-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Apple silicon | `Apinata_<v>_aarch64.dmg` | `apinata-<v>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `Apinata_<v>_x86_64.dmg` | `apinata-<v>-x86_64-apple-darwin.tar.gz` |
| Windows x64 | `apinata-app_<v>_x64-setup.exe` | `apinata-<v>-x86_64-pc-windows-msvc.zip` |

The `.deb` installs both `/usr/bin/apinata` and `/usr/bin/apinata-app`. A
release also carries the raw CLI binaries and `Apinata_<v>_<arch>.app.tar.gz`
files, which the updater downloads. When the release has an update source, it
also carries `notes.json`, the updater's release notes, and `latest.json` with
`latest.json.sig`, the signed update manifest. One `SHA256SUMS` file covers the
versioned files and `notes.json`; check your downloads with:

```sh
sha256sum -c --ignore-missing SHA256SUMS
```

To check that this project's release workflow built a file, run
`gh attestation verify <file> --repo PhongGuy/apinata`. The macOS and
Windows signing notes are in the [README](README.md#signing-and-checksums) and
[RELEASING.md](RELEASING.md).

### Container image

Each release also publishes the command-line runner as a container image for
Linux x86_64 and arm64, `ghcr.io/phongguy/apinata`. It is tagged with the
version (`0.7.1`), the minor line (`0.7`) and `latest`; a prerelease gets only
its own version tag. Mount a collection at `/work`, the image's working
directory:

```sh
docker run --rm -v "$PWD:/work" ghcr.io/phongguy/apinata run .
```

The image holds the static `apinata` binary, a CA bundle of the Mozilla root
set and the licence texts under `/usr/share/licenses/apinata`, and nothing
else. It has no shell and no `git`, so the `apinata git` commands do not work
in it. Check that this project's release workflow built an image with
`gh attestation verify oci://ghcr.io/phongguy/apinata:<v> --repo PhongGuy/apinata`.
Images carry an attestation from 0.5.0 on.

- **Secrets:** a container has no keychain. Pass a secret through the
  environment and name it in `--env-var` without a value, so it never appears
  in the command line or your shell history (`docker inspect` still shows a
  container's environment, which `--rm` removes with the container):
  `docker run --rm -e API_KEY -v "$PWD:/work" ghcr.io/phongguy/apinata run . --env prod --env-var API_KEY`.
  A secret with no value fails the run with an undefined-variable error.
- **Local services:** the container's `localhost` is not your machine's. To
  reach a server on your machine, add `--network host` (Linux). The requests
  can then reach everything your machine can, so use it only with collections
  you trust.
- **File ownership:** the image runs as user 65532, and `/tmp` and its home
  directory are writable by any user. For reports owned by you in the mounted
  folder, run as yourself with `--user "$(id -u):$(id -g)"` under Docker, or
  `--userns=keep-id` under rootless Podman.
- **Private CAs:** mount your own PEM bundle over
  `/etc/ssl/certs/ca-certificates.crt` with
  `-v ./ca.pem:/etc/ssl/certs/ca-certificates.crt:ro`.

## Building and packaging

Building needs Rust 1.100 or newer and, on Linux, the packages listed in
[Requirements](CONTRIBUTING.md#requirements). Run the checks (format, lint,
tests, docs), then build:

```sh
make check
cargo build --release
```

The binaries land in `target/release/`. To build the Linux `.deb`, AppImage
and CLI tarball into `target/dist/linux/`, install cargo-packager and run:

```sh
cargo install --locked cargo-packager --version 0.11.8
make package
```

`make demo` builds the app and opens a sample collection that talks to
jsonplaceholder.typicode.com:

```sh
make demo
```

It runs on a copy under `~/.cache/apinata-demo` with its own profile there, so
your real settings and the repository stay untouched. The collection copy is
reset on every run; the demo profile is kept until you delete that folder.

`make install` builds and installs the app and the CLI for the current user,
and `make uninstall` removes them; where the files go is in
[Build from source](CONTRIBUTING.md#build-from-source).
