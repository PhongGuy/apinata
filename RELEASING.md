# Releasing Apinata

A release is a `v<version>` tag. Pushing it runs `.github/workflows/release.yml`, which checks the tag, builds every platform, writes one `SHA256SUMS` over all artifacts, signs the update manifest when one is configured and drafts a GitHub release. A human reviews the draft and publishes it.

## Signing

### macOS

There is no Apple Developer account and no notarisation. The `.app` inside the `.dmg` and the CLI binary are ad-hoc signed.

On first open, Gatekeeper blocks the app. Click Done, open System Settings, choose Privacy & Security, scroll down to Security and click "Open Anyway" next to the message about Apinata, then click "Open Anyway" again and enter your password. Or run:

```sh
xattr -dr com.apple.quarantine /Applications/Apinata.app
```

For the CLI, run `xattr -d com.apple.quarantine apinata`.

### Windows

The installer and the `.zip` are not code-signed: Authenticode needs a certificate from a trusted CA, and a self-signed one would not quiet SmartScreen either. SmartScreen warns on first run; choose "More info", then "Run anyway". The build attestation below proves where the files came from instead.

### Linux

Linux has no OS signing. Verify downloads with:

```sh
sha256sum -c SHA256SUMS
```

### Build attestations

The `sign` job ends by attesting every release file with `actions/attest`, so anyone can check that this repository's release workflow built a file:

```sh
gh attestation verify <file> --repo PhongGuy/apinata
```

## Stable download names

The draft also carries version-free copies of the installers, so `https://github.com/PhongGuy/apinata/releases/latest/download/<name>` works for every release: `apinata-linux-x86_64.AppImage`, `apinata-linux-aarch64.AppImage`, `apinata-linux-amd64.deb`, `apinata-linux-arm64.deb`, `apinata-macos-aarch64.dmg`, `apinata-macos-x86_64.dmg` and `apinata-windows-setup.exe`. They are copies with the same bytes as the versioned files, built by `scripts/release.sh stable dist stable` and uploaded after everything else. They are not in `SHA256SUMS` (verify the versioned file instead), and the updater and `latest.json` use only the versioned names.

## Updates

The app checks a signed `latest.json` and installs the release it names. The workflow's jobs split the work so no job that compiles holds a secret:

- `build` packages each platform with no secrets.
- `changes` holds `contents: write` and no secrets, which generate-notes needs. It fetches the published releases (drafts and pre-releases are filtered out before anything is saved), this tag's generated notes since the last of them, and the tag's annotation, into an artifact kept for one day.
- `assemble`, read-only, builds `notes.json` from those, then writes `SHA256SUMS` and the unsigned manifest, whose `notes_asset` names `notes.json` by its versioned URL, size and SHA-256.
- `sign` is the only job bound to the `release` environment and the only one that reads the signing key. It downloads the assembled files, checks `notes.json` against the manifest's `notes_asset` and `SHA256SUMS`, installs Ubuntu's `minisign` package at a pinned version, signs `update/latest.json` with it (the key and password are piped in, never written to disk), and uploads the result. It runs nothing from the repository.
- `draft` writes the notes and uploads to the draft after every other artifact, with `latest.json.sig` last.

### Keys

Generate the key pair once on the maintainer's machine. Store the private key online only as a secret of the `release` environment, which admits only `v*` tags and needs the maintainer's approval, and keep the key file itself offline as the backup, since the secret is its only online copy:

```sh
cargo packager signer generate --path apinata-update.key
gh secret set CARGO_PACKAGER_SIGN_PRIVATE_KEY --env release < apinata-update.key
gh secret set CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD --env release
```

Never set them as repository secrets, which reach any workflow on any branch.

Append the public key, the `.pub` line, to `assets/update/keys.txt` and commit it. The app trusts every key listed there, so a build only accepts manifests signed by a key it was shipped with.

### Variables

Set these repository variables. Builds without them are unconfigured and never offer updates:

- `APINATA_UPDATE_BASE_URL`: the public `releases/download` URL, for example `https://github.com/<owner>/<repo>/releases/download`. Artifact URLs in the manifest are this value plus `/<tag>/<file>`. Without it, the manifest is neither built nor signed; with it, only tag runs build and sign one, so a dry run from a branch never produces a signed manifest.
- `APINATA_UPDATE_MANIFEST_URL`: where the app fetches `latest.json`, compiled into the app.
- `APINATA_DOWNLOAD_PAGE_URL`: the page the app opens when it cannot install in place.

### Publishing

Drafts stay private until a human publishes them. When `APINATA_UPDATE_BASE_URL` points at another repository, mirror every update artifact (the AppImage, the `.app.tar.gz`, the installers, raw CLI binaries and `notes.json`) plus `latest.json`, and then `latest.json.sig`, to that repository's release `<tag>`. Upload the signature last, so no client sees a manifest before the files it names.

### Rotation and compromise

To rotate, generate a new pair, append its public key to `keys.txt`, ship a release signed by the old key, and only then switch the secrets to the new key. Remove the old line in a later release. If a private key leaks, every client that still lists it would accept a manifest an attacker signs with it, so ship a release that removes its line from `keys.txt` and is signed by another key those clients already trust. Clients that trust only the leaked key cannot verify releases signed only by the new key, so tell their users to reinstall from the download page.

### Release notes

The release job drafts the notes with `scripts/release.sh notes`, in this order:

1. A one-line intro counting the changes, such as "This release adds 3 features and fixes 5 bugs." For the first release it reads "The first release of Apinata." Reword it in the draft before publishing.
2. `## What's Changed`: the pull requests merged since the previous `v*` tag, as GitHub generates them. `.github/release.yml` groups them by label and leaves out the labels it excludes, such as `chore`, `ci` and `dependencies`. A `**Full Changelog**` compare link follows, except on the first release.
3. `## Downloads`: the versioned file names per platform, and how to check them against `SHA256SUMS` and with `gh attestation verify`.
4. `## Before you install`: SmartScreen on Windows, Gatekeeper and the `xattr` commands on macOS, nothing extra on Linux.
5. `## Updates`: in-place signed updates, and that macOS may ask for keychain access on first launch after one, since the update replaces the app bundle.

Read and reword the draft before publishing it. Preview the notes locally with `scripts/release.sh notes v<version> <owner>/<repo> notes.md`.

The updater shows `notes.json`, rebuilt every release by `cargo xtask notes-json` from all published release bodies plus this tag's generated notes, newest first and at most 20 releases and 48 KiB. Only the text between `## What's Changed` and the next `##` heading is read; `###` titles get their kind from `.github/release.yml`, and bullets outside any `###` form one "Changes" group. A release with no pull requests lists "Maintenance only." The newest release's intro is the tag annotation, without a first line that only names the version; older intros are the text above `## What's Changed`. An edited published body therefore reaches the next release's notes, and a section whose bullets have no readable text fails the job.

## Rehearsal

Dispatch a dry run from `master`. It builds the chosen platforms and drafts nothing:

```sh
gh workflow run release.yml --ref master -f dry_run=true -f platforms=linux,windows
gh run watch <id> --exit-status
```

The `release-<version>` artifact holds every file plus `SHA256SUMS`. A non-dry run must build every platform; the guard refuses a subset.

## Runners

Linux builds natively on `ubuntu-24.04` and `ubuntu-24.04-arm`, Windows on `windows-2025`. Both macOS builds run on the ARM `macos-15` image: the workflow passes the matrix target to `scripts/release.sh package` as `RELEASE_TARGET`, so the Intel build is cross-compiled with `cargo build --target x86_64-apple-darwin` and is never run on Intel hardware. After the build, `lipo -archs` must report exactly the target's architecture for both binaries, or the job fails before anything is packaged. Without `RELEASE_TARGET`, as on Windows and in a local `make package-release`, the script builds for the host.

Packaging writes its cargo-packager config with `cargo xtask-lite packager-config`, an xtask build without the `notes` feature and so without `apinata-core`; `cargo xtask notes-json` needs the default build.

## Tagging

1. Refresh the public suffix list the cookie jar ships with: run
   `scripts/update-public-suffix-list.sh`, which replaces
   `crates/apinata-core/vendor/public_suffix_list.dat` and its `THIRD-PARTY.md` row
   together, then run `make check` and commit both as
   `chore(core): update the public suffix list`.
2. Run `make licenses-check` (needs `cargo install --locked cargo-about --version 0.9.3 --features cli`). It fails when a dependency's licence is outside the allow-list in `about.toml`; review the licence and add it there. The release scripts generate `THIRD-PARTY-CRATES.md` themselves.
3. Set `[workspace.package] version` in `Cargo.toml` and commit.
4. `git tag v<version>`
5. `git push origin v<version>`

The guard fails on a tag that does not match the workspace version, before any build starts.

## Draft review

1. Download the draft's files and run `sha256sum -c SHA256SUMS`.
2. Mount the `.dmg` and run `codesign -v` on the `.app`.
3. Run `gh attestation verify` on one file per platform.
4. Install the `.deb` on stock Ubuntu 24.04.
5. Publish the release in the GitHub UI.

## Actions minutes

Each job is billed in whole minutes; Windows bills 2x and macOS 10x.

- A CI run takes 10 to 12 billed minutes (measured on two pushes).
- A cold Linux release rehearsal measured 24 billed minutes for the x86_64 leg; the aarch64 leg failed in package verify after 16 (since fixed). ASSUMED: a full Linux pair is about 50. Release builds restore no cache, so every run is cold.
- ASSUMED: a full release is about 500: Linux about 50, Windows 25 x 2, macOS 2 x 20 x 10.
- ASSUMED: a `linux,windows` rehearsal is about 100.

Every job's `timeout-minutes` caps what a hung run can cost, in minutes: `guard` 5, `build` 90, `cli-static` 45, `image` 30, `changes` 10, `assemble` 45, `sign` 15, `draft` 15, `image-publish` 20.
