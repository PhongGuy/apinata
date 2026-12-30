# <img src="assets/icon/apinata-32.svg" alt="" width="40" height="40" align="top"> Apinata

Apinata is a native API client for HTTP, REST, GraphQL, WebSocket, Socket.IO
and gRPC, written in Rust. It also streams server-sent events, calls the tools
of MCP servers and records an app's traffic through a local proxy. It is
local-first: your requests are plain YAML files on disk that
live in git next to your code, with no account and no cloud service. A team can
share collections through a server it hosts itself. There is no Electron and no
webview, so it starts fast and stays light. The same core drives a desktop app,
a command-line runner and an MCP server for AI assistants. It is free and open
source under MIT or Apache-2.0.

![Apinata showing a collection, a request and its response](assets/screenshots/hero.png)

## Features

- **Collections are plain files.** One YAML file per request, one folder per
  folder, environments beside them, all readable in a diff and meant for git.
  Changed requests are marked in the sidebar.

  ![A collection open in the sidebar with a request and its response](assets/screenshots/collection.png)

- **HTTP, GraphQL, WebSocket, gRPC, MCP and server-sent events.** GraphQL
  requests fetch the schema by introspection, build queries from it in a
  builder panel, check queries against it as you type and run subscriptions
  over WebSocket. From the command line, `apinata graphql` fetches a schema and
  formats or checks a query. Event-stream responses show each event as it
  arrives. A WebSocket request connects and disconnects from its tab, sends a
  saved message, all of them or typed text, and keeps a searchable log of what
  was sent and received, with a connection badge; `apinata ws` does the same
  from the command line.

  A gRPC request picks its method from the server's reflection or from `.proto`
  files set in the collection's Protobuf settings, and keeps its messages as
  cards. Its tab makes unary, server-streaming, client-streaming and
  bidirectional calls, with a live log of events and a Cancel button.
  `apinata grpc` calls gRPC methods from the command line, and `apinata run`,
  the app's runner and the MCP server's `run_folder` tool run gRPC requests
  with the rest of a collection. A gRPC request has scripts that run before
  the call starts and after it ends, plus tests and assertions, which can
  check the status, the messages, the metadata and the trailers.

  An MCP request connects to an MCP server over stdio or HTTP. Its tab lists
  the server's tools, resources and prompts, calls tools, reads resources, gets
  prompts and keeps saved calls, and asks before it starts a local program.
  `apinata mcp-call` lists what a server offers and calls its tools from the
  command line. `apinata run` and the app's runner run an MCP request's saved
  calls with the rest of a collection, each with its scripts, tests and
  assertions. An AI assistant talks to WebSocket servers, gRPC methods and
  HTTP MCP servers through the MCP server's `ws_exchange`, `grpc_call`,
  `grpc_methods` and `mcp_call` tools.

  A Socket.IO request connects to a namespace from its tab, with JSON connect
  auth, and keeps its events as cards: each emits its event with JSON
  arguments, optionally waiting for an ack, and Emit all sends them in order.
  The log shows named events and matches each ack to its emit;
  `apinata socketio` does the same from the command line. On Linux and
  macOS, a URL such as `http://unix:/var/run/docker.sock:/info` sends over a
  Unix socket. HTML responses can be previewed, with secret values masked, and
  the body, script and docs editors offer Vim, Emacs and Sublime key maps.
  Preferences pick the interface and editor fonts from those installed, set the
  Density of the sidebar, tabs and tables, and show or hide line numbers; a
  search there finds any setting or shortcut.

- **Everything within reach.** A strip on the left opens the search,
  environments, history, cookies and Preferences, each with its name under its
  icon; you can hide the names or the whole strip. New and Import sit above the
  request list, with a filter below them. Drag requests and folders to put them
  in order. The status bar shows the version and any update.

- **Traffic capture.** `apinata capture` and the app's Capture traffic run a
  recording proxy on your machine, as a forward proxy or in front of one API,
  and save what passes through as a HAR file with credentials redacted by
  name. HTTPS to hosts you choose is decrypted with a CA made for that one
  capture, which expires within a day. The recording imports as requests, and
  an AI assistant can capture through the MCP server once you approve it in
  the app. Details are in [Capturing traffic](GUIDE.md#capturing-traffic).

- **Proxies and certificates.** HTTP and SOCKS proxies, PAC files, client
  certificates (PEM or PKCS#12) and custom CA certificates, plus a per-request
  choice of certificate check and HTTP version. Details are in
  [Proxy and client certificates](GUIDE.md#proxy-and-client-certificates).

- **Many kinds of auth.** Basic, Bearer, JWT Bearer, API key, Digest, AWS
  SigV4, NTLM, OAuth 1.0, OAuth 2.0 (client credentials, password,
  authorization code with PKCE, and implicit), WSSE, Akamai EdgeGrid, Hawk and Atlassian ASAP. A cookie jar keeps
  cookies between requests, and a single request can leave it out.

- **AI through MCP.** An AI assistant can read and edit your collections and
  send requests through the built-in MCP server, `apinata mcp`. Edits are plain
  git-tracked files, and sending to a non-local host or a Unix socket needs your
  approval in the app, with a trusted-host list per collection.

  ![The approval prompt before an AI assistant sends a request to a remote host](assets/screenshots/mcp-approval.png)

- **Environments and secrets.** Switch environments in one click. The values of
  secret variables stay in the system keychain, and a collection's proxy
  password or certificate passphrase goes to a `.env` file that git ignores.

  ![The environments editor](assets/screenshots/environments.png)

- **Team workspaces on your own server.** Join a self-hosted
  [Potluck](https://github.com/PhongGuy/potluck) team server, with a password
  or the server's single sign-on, to share collections as team workspaces. Saved changes sync in the background, the
  status bar shows the sync state, and when two people change the same request
  the app lets you compare both versions and keep one. When sync can't join
  both sides, it keeps a copy of your version and shows the clash. Sync waits
  while a git conflict is unresolved, and it never sends a new `.env` by
  itself. Your collections stay on
  your machine unless you join a server or push them with git. The app looks
  for a new version when it starts, at most once a day, which you can turn off
  in Preferences.

- **Tests, scripts and a CLI runner.** Assertions and JavaScript scripts run
  in the app and from `apinata run`, with JSON, JUnit and HTML reports for CI.
  Scripts run before and after each request and can hold tests, with chai,
  crypto and JWT helpers, and a collection can let them load its own
  `node_modules` packages and read and write its files. A script can lay a
  response out as HTML for the app's Visualize tab, from a handlebars template
  if it likes, and imported Postman visualizers render there too. Requests that
  scripts send can carry and read binary bodies. Data-driven runs
  repeat a collection once per row of a CSV or JSON file (`--csv-file-path`,
  `--json-file-path`), and `--parallel` sends the requests of an iteration at
  once. The app's runner can use the shared cookie jar, an
  empty one or a copy, and can drop the variable values a run sets.

  ![A test run in which one response doesn't match the OpenAPI description](assets/screenshots/tests.png)

- **Checks against your OpenAPI description.** Check each HTTP response against
  an OpenAPI 3 description, either the one the collection was imported from or
  a file or link you name: the status code, the content type, the required
  headers and the JSON body. Turn it on in the collection settings or with
  `apinata run --contract`, and a response that doesn't match fails its
  request. The results show in the Tests tab, the runner and every report, and
  an AI assistant can ask for them too. Anything that can't be checked is
  reported as skipped, never as passed. Details are in
  [Contract checks](GUIDE.md#contract-checks).

- **Load testing.** Run a collection with many virtual users from
  `apinata run --users`, the app's runner or the MCP server's `run_load` tool,
  and read throughput, error rate and latency percentiles. Shape the load as
  a ramp, a spike or a peak, or list your own stages from the command line or
  over MCP. A spike, a peak and your own stages also give a table of each
  stage's requests, errors and latency. The app charts the target users, the
  active users and the p95 latency as the run goes. On the command line,
  `--max-p95`, `--max-p99`, `--max-avg`, `--max-error-rate` and `--min-rps` set
  limits that fail the run when it misses them, for CI.

  ![A load test with its target and active users and the p95 latency over time](assets/screenshots/load-test.png)

- **Import and export.** Bring in collections from Postman (v2.0 and v2.1, or
  a whole Postman data export at once),
  OpenAPI 3 and Swagger 2.0, Insomnia (v4 and v5), Thunder Client, Hoppscotch
  and HAR 1.2 (or record an app's traffic with `apinata capture` and import the
  HAR, see [Capturing traffic](GUIDE.md#capturing-traffic)), environments from
  Postman, Thunder Client and Hoppscotch,
  Postman globals as global
  environments, and single requests from curl.
  Export to Postman v2.1, OpenAPI 3.1 (JSON or YAML) or one HTML page, and
  record a run as HAR (`apinata run --har`). Details are in
  [Importing and exporting](GUIDE.md#importing-and-exporting).

  ![The import report after importing a collection from another tool](assets/screenshots/import.png)

- **A log file and diagnostic info.** The app writes warnings, errors and
  crash notes to a log file, never request or response bodies, headers or
  variable values. Copy diagnostic info puts the version, system and GPU facts
  on the clipboard for a bug report, and `apinata --version --verbose` prints
  the same kind of facts. See
  [Logs and diagnostic info](GUIDE.md#logs-and-diagnostic-info).

- **Notices you can go back to.** Recent notices, from the bell or the command
  palette, keeps what the app told you, with its Undo while it still applies.
  Notices are read out by screen readers, and the layout stays left to right
  under any system language.

- **Hidden characters made visible.** Zero-width and direction-changing
  characters are shown where you edit, and a send warns when one arrives
  through a variable, a secret or a script, so a pasted token that looks right
  but isn't is easy to spot.

- **Mock server.** `apinata mock`, or the app's Mock button in the status bar,
  serves your saved examples, with fresh random values such as `{{$guid}}` on
  every hit. Fault scenarios you declare in the collection make it slow,
  failing, rate limited or prone to dropping the connection, so you can see how
  your own app copes. Pick one in the app, with `--scenario`, or per request
  with a header. Details are in [Fault scenarios](GUIDE.md#fault-scenarios).

- **Code generation.** `apinata gen` prints a request as code: curl, HTTPie,
  wget, raw HTTP, Python requests, Python http.client, JavaScript fetch, Node
  axios, Node http, Go, PowerShell, PHP, Ruby, Rust reqwest, Java, Kotlin, C# or
  Swift.

## Download and install

The links below always download the latest release. To build it yourself
instead, see [Build from source](CONTRIBUTING.md#build-from-source).

| Platform | Download |
| --- | --- |
| Linux x86_64 | [AppImage](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-linux-x86_64.AppImage), [.deb](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-linux-amd64.deb) |
| Linux arm64 | [AppImage](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-linux-aarch64.AppImage), [.deb](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-linux-arm64.deb) |
| macOS Apple silicon | [.dmg](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-macos-aarch64.dmg) |
| macOS Intel | [.dmg](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-macos-x86_64.dmg) |
| Windows x64 | [installer (.exe)](https://github.com/PhongGuy/apinata/releases/latest/download/apinata-windows-setup.exe) |

Each release on the [releases page](https://github.com/PhongGuy/apinata/releases)
also carries the command-line runner on its own for every platform, and a
`SHA256SUMS` file. The `.deb` installs both `apinata` and `apinata-app`. Every
file in a release is listed in [Release files](GUIDE.md#release-files).

The command-line runner also comes as a container image for Linux x86_64 and
arm64, `ghcr.io/phongguy/apinata`; see [Container image](GUIDE.md#container-image).

### Signing and checksums

The macOS app is ad-hoc signed and not notarised, the Windows files are not
code-signed, and Linux has no OS signing; how this works is
in [RELEASING.md](RELEASING.md). `SHA256SUMS` lists the versioned file names,
not the fixed names the links above use, so check the versioned files:

```sh
sha256sum -c --ignore-missing SHA256SUMS
```

Every file also carries a build attestation, which proves this project's
release workflow built it. Check one with the GitHub CLI:

```sh
gh attestation verify <file> --repo PhongGuy/apinata
```

**macOS:** Gatekeeper blocks the first open. Click Done, open System Settings,
choose Privacy & Security, scroll down to Security and click "Open Anyway" next
to the message about Apinata. Click "Open Anyway" again and enter your password.
Or clear the quarantine flag in a terminal:

```sh
xattr -dr com.apple.quarantine /Applications/Apinata.app
```

**Windows:** SmartScreen warns before the installer runs. Choose "More info",
then "Run anyway".

The macOS and Windows packages have not yet been tested on those systems.

## Quick start

### The desktop app

Start `apinata-app`, or pass it a collection folder: `apinata-app ./my-api`,
or from the command line `apinata ./my-api`.
From its menu or command palette, choose Open collection for an existing one,
New collection to create one (with its own git repository if you like), Import
collection (Import, then Collection, in the menu) to bring one in from another
tool, or Clone repository to fetch one from git. To open your
team's workspaces, choose Join team server in the command palette. Pick an
environment in the title bar, open a request in the sidebar and send it.

To look around first, `make demo` builds the app from source and opens a
sample collection that talks to jsonplaceholder.typicode.com, on a copy under
`~/.cache/apinata-demo`, so your real settings stay untouched:

```sh
make demo
```

### The command line

Run every request in a collection with one of its environments, and supply a
secret from the shell:

```sh
apinata run ./my-api --env staging
TOKEN=abc123 apinata run ./my-api --env staging --env-var TOKEN
```

Run one folder or one request, print a response body, write reports for CI,
check responses against an OpenAPI description, or serve the saved examples
under a [fault scenario](GUIDE.md#fault-scenarios) the collection declares:

```sh
apinata run ./my-api/users --env staging --bail
apinata run ./my-api/users/get.yml --body | jq .id
apinata run ./my-api --reporter-junit results.xml --reporter-html results.html
apinata run ./my-api --contract=openapi.yaml
apinata mock ./my-api --scenario flaky
```

Load test a collection with 20 virtual users for a minute, then read throughput, error rate
and latency percentiles. A host that isn't on your machine must be named with `--load-host`:

```sh
apinata run ./my-api --users 20 --duration 1m --load-host api.example.com
```

Start an empty collection, look around one and check it without sending anything:

```sh
apinata init ./my-api
apinata ls ./my-api
apinata check ./my-api --env staging
```

Send a one-off request, or bring in a collection from another tool:

```sh
apinata send https://api.example.com/users -X POST -H 'Content-Type: application/json' -d '{"name":"Ada"}'
apinata import collection openapi.yaml --into ./collections
```

Connect a saved WebSocket or Socket.IO request, send its messages and print
what arrives, or record an app's traffic through a local proxy and import it as a
collection:

```sh
apinata ws ./my-api/chat.yml --env staging --follow
apinata socketio ./my-api/chat.yml --emit-ack 'join=["lobby"]'
apinata capture --upstream https://api.example.com --port 9000
```

Sign in to a team server from a terminal or CI; the password comes from stdin:

```sh
printf '%s\n' "$TEAM_PASSWORD" | apinata team sign-in https://team.example.com --username ada
apinata team status
```

The exit code is `0` on success, `1` when an assertion or check failed, `2`
when a request errored and `3` for a usage or setup error. Every
command, flag and code is in the [guide](GUIDE.md#command-line).

To run a collection in GitHub Actions or GitLab CI, with a checked download,
secrets from the CI and a JUnit report, see
[Running in CI](GUIDE.md#running-in-ci).

## How it works

### Collections are files

A collection is a directory of OpenCollection YAML: one file per request, a
`folder.yml` per folder, `environments/*.yml`, and `opencollection.yml` at the
root. Collections already saved in this format by other open-source API
clients open as they are, with no import. Collections in the older text
format [convert to YAML](GUIDE.md#legacy-bru-collections).

Because the files live in git, the app and the CLI show what changed since the
last commit (`apinata git status`, `apinata git diff`). Both can also clone a
repository, switch branches, commit, pull and push. An AI assistant can commit,
switch branches, pull and push through the MCP server; pulling from or pushing
to a host that is neither local nor trusted needs your approval first. A
collection not yet in git becomes a repository in one step (`apinata git init`,
or Initialise git repository in the app), with `.env` already ignored.

### One core, three thin shells

All behaviour lives in one UI-free Rust crate, `apinata-core`: reading and
writing collections, resolving variables, sending requests, running scripts
and judging assertions. Three programs sit on top and only call it:

- `apinata-app`, the desktop app, built with GPUI;
- `apinata`, the command-line runner;
- `apinata mcp`, the MCP server, which ships inside the `apinata` binary.

So a request sends, and an assertion passes or fails, the same way in all
three.

### Environments and secrets

Environments are YAML files under `environments/`; global environments shared
by every collection live in your profile directory. A variable marked
`secret: true` keeps no value in the file. The app stores secret values in the
system keychain, and `apinata run` reads them from there when a request needs
one; `--env-var` supplies or overrides a value on the command line, and
`--no-keychain` skips the keychain. `{{process.env.NAME}}` reads a shell
variable, with a `.env` file at the collection root on top; keep that `.env`
out of git. A variable that cannot be resolved is an error: a literal `{{name}}`
is never sent.

### The MCP approval model

`apinata mcp` serves one collection to an AI agent over stdin and stdout:

```json
{"command": "apinata", "args": ["mcp", "--collection", "/path/to/my-api"]}
```

The agent may read and edit collection files freely, since git tracks every
change. Sending a request to a host other than `localhost` or a loopback
address, or to any Unix socket, needs your approval: the request waits until
you approve it in the desktop app, or you trust the host (or the socket, as
`unix:/path/to.sock`) beforehand. Denied hosts are refused outright.

```sh
apinata trust add api.example.com --collection ./my-api
```

An agent can also record an app's traffic with `capture_start`,
`capture_read`, `capture_stop` and `capture_import`. Every capture needs your
approval in the app first; it then listens on `127.0.0.1` for the hosts you
approved only, until its time limit, and the agent can import what it recorded
as requests.

The tools, resources and prompts the server offers are in
[MCP server](GUIDE.md#mcp-server).

## Reference

[GUIDE.md](GUIDE.md) is the full reference:

- [Working with collections](GUIDE.md#working-with-collections): naming the
  collection, git, search, check, list, environments, items and folders, host
  overrides, replace;
- [Command line](GUIDE.md#command-line): exit codes, completions, running,
  [load testing](GUIDE.md#load-testing), variables,
  [contract checks](GUIDE.md#contract-checks), reports, CI, sending, code
  generation, scripts, limits and reading responses;
- [Mock server](GUIDE.md#mock-server), with
  [fault scenarios](GUIDE.md#fault-scenarios),
  [Capturing traffic](GUIDE.md#capturing-traffic),
  [Desktop app](GUIDE.md#desktop-app), with its fonts, line numbers and
  [Logs and diagnostic info](GUIDE.md#logs-and-diagnostic-info),
  [Importing and exporting](GUIDE.md#importing-and-exporting),
  [Legacy collections](GUIDE.md#legacy-bru-collections),
  [MCP server](GUIDE.md#mcp-server), [Updates](GUIDE.md#updates);
- [Release files](GUIDE.md#release-files).

## Licence

MIT OR Apache-2.0

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

The bundled fonts and icons keep their own licences, in `licenses/`.

## For developers

Apinata is written in Rust with [GPUI](https://www.gpui.rs/), so there is no
web view. To build it from source you need Rust 1.100 or newer, and on Linux
the system packages listed in [Requirements](CONTRIBUTING.md#requirements).
Then:

```sh
git clone https://github.com/PhongGuy/apinata.git
cd apinata
make demo
make check
```

`make demo` opens a sample collection on a throwaway profile, and `make check`
runs the formatting, lints, tests and doc checks. Building, installing from source, the
checks, CI, the QA setup and how to send a change are all in
[CONTRIBUTING.md](CONTRIBUTING.md).

Issues and pull requests from anyone are welcome, first ones included; see
[Sending a change](CONTRIBUTING.md#sending-a-change).
