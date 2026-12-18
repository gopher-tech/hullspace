# Releasing Hullspace

## How it works

Every release is **one tag, `vX.Y.Z`, and one GitHub release with exactly 9 files**:

| File | What it is |
|---|---|
| `hullspace-X.Y.Z-macos-universal.tar.gz` | The CLI (universal, Developer ID signed, notarized) and `LICENSE`. The Homebrew formula installs it on macOS |
| `hullspace-X.Y.Z-linux-x86_64.tar.gz`, `…-linux-aarch64.tar.gz` | The CLI for Linux (static musl, so no glibc version to match) and `LICENSE`. The formula installs it on Linux. Not signed: Linux has no equivalent, `SHA256SUMS` covers them |
| `Hullspace_X.Y.Z_universal.dmg` | The app (signed, notarized, stapled). The Homebrew cask installs it |
| `Hullspace.dmg` | The same DMG under a fixed name, for the Download button on hullspace.app (`releases/latest/download/Hullspace.dmg`) |
| `Hullspace.app.tar.gz` | The app for the in-app updater |
| `Hullspace.app.tar.gz.sig` | Its signature, made with the updater key. The signature names the version |
| `latest.json` | What installed apps read (`releases/latest/download/latest.json`) to find the update |
| `SHA256SUMS` | Checksums of the other 8 |

Releases are built, signed and notarized **on the release Mac** by `scripts/release`. The Developer ID certificate
and the updater key never leave that Mac, and no GitHub workflow holds signing material. Publishing the release is
what ships it: installed apps start downloading it, and `.github/workflows/tap-bump.yml` updates the Homebrew tap.

Users install with Homebrew or the DMG:

```sh
brew install gopher-tech/tap/hullspace              # CLI
brew install --cask gopher-tech/tap/hullspace-app   # desktop app
```

## What's in the repo

| File | Purpose |
|---|---|
| `scripts/release` | Cuts a release from this Mac: build, sign, notarize, verify, tag, upload a draft, re-verify it, publish |
| `scripts/release-verify` | Fails unless the 9 files are right: Developer ID of team HLGNVK2AMX, notarization, the updater signature and its version, `latest.json`, checksums |
| `scripts/check-release-config` | Fails if the updater key, endpoint, versions or the cask's `auto_updates` rule drift. Pins the signing key (and, during a rotation, the next key). Runs in CI and before every release |
| `scripts/test-release-scripts` | Runs `check-release-config` against throwaway public keys: the pin, a key rotation, the `auto_updates` rule. Runs in CI |
| `scripts/render-homebrew` | Writes the tap's formula and cask for a version from `packaging/homebrew/` |
| `.github/workflows/ci.yml` | Tests, clippy (also with the release-only `updater` feature), the config check, shellcheck, `brew style` |
| `.github/workflows/tap-bump.yml` | On publish: verifies the published files, runs `brew style` on the rendered formula and cask (no token), then commits them to the tap |
| `packaging/homebrew/hullspace.rb`, `hullspace-app.rb` | Source of the tap's formula and cask; the tap holds the released values. The cask has **no `zap`**, so `brew uninstall --zap` never wipes the quarantine |

## One-time setup

1. **Developer ID certificate** in the login keychain: `Developer ID Application: Gopher Tech LLC (HLGNVK2AMX)`.
   Check with `security find-identity -v -p codesigning`.
2. **Notarization:** a notarytool keychain profile, made once with `xcrun notarytool store-credentials <name>` for
   an account on team HLGNVK2AMX, then `export APPLE_NOTARY_PROFILE=<name>`. The credentials stay in the keychain:
   nothing is on a command line or in the environment. Tauri can't use a profile, so it only signs the app and the
   script notarizes the DMG (which notarizes the app in it) and staples both. Alternatively an App Store Connect API
   key (Users and Access → Integrations → Team Keys): `APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_PATH`; then
   Tauri notarizes the app itself. An Apple ID with an app-specific password is not supported: notarytool would get
   the password as a command-line argument, which any local process can read with `ps`. `scripts/release` unsets
   `APPLE_ID`/`APPLE_PASSWORD` for the build so Tauri can't fall back to them.
3. **Tools:** `brew install minisign`, `rustup target add aarch64-apple-darwin x86_64-apple-darwin`, `gh auth login`.
4. **The updater key**, `~/.tauri/hullspace.key` (minisign key id `435E475957A6A7D7`), and its password. Its public
   key is in `app/src-tauri/tauri.conf.json` and pinned in `scripts/check-release-config`. Make the offline backup
   described under [Key custody](#key-custody) before the first release. Another path: `HULLSPACE_UPDATER_KEY`
   (relative paths are taken from where you run the script). Then run **`scripts/release --check-key`**: it signs a
   scratch file with Homebrew's `minisign` (which asks for the password) and verifies it against the pinned key,
   building nothing. Run it again whenever the key, its password or minisign changes.
5. **Homebrew tap token.** A fine-grained personal access token (or a GitHub App token) for **gopher-tech/homebrew-tap
   only**, with Contents: read and write (add Pull requests: write for PR mode), expiring in 90 days. In
   gopher-tech/hullspace, create the environment `tap` (Settings → Environments), limit it to tags `v*`, and add the
   token there as the secret `HOMEBREW_TAP_TOKEN`. Optional: set the repository variable `TAP_BUMP_MODE=pr` to get a
   pull request on the tap instead of a direct push, and protect the tap's `main` branch.
6. **Repository settings** (GitHub web, once):
   - turn on immutable releases, so a published release's files can't be replaced
   - add a tag ruleset so only admins can create, move or delete `v*` tags, and protect `main`
   - require actions to be pinned to a full commit SHA
   - delete the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Nothing uses
     them now, and any workflow on any branch can read a repository secret

## Cutting a release

1. **Release commit.** On a branch, bump the version in `Cargo.toml` (`[workspace.package] version`) and
   `app/package.json`, then run `cargo check` so `Cargo.lock` follows. `scripts/check-release-config` prints the
   new version when all three agree. Merge it to `main`. Feature branches never bump versions.
2. **Release.** On `main`, up to date with origin, with a clean tree:

   ```sh
   export APPLE_SIGNING_IDENTITY='Developer ID Application: Gopher Tech LLC (HLGNVK2AMX)'
   export APPLE_NOTARY_PROFILE=realframe   # or APPLE_API_KEY, APPLE_API_ISSUER, APPLE_API_KEY_PATH
   scripts/release 0.2.1 --notes release-notes/0.2.1.md
   ```

   `--notes` and `HULLSPACE_UPDATER_KEY` are relative to the folder you run it from. Keep notes in
   `release-notes/` (git ignores it) or outside the repo: any other new file in the checkout fails the clean-tree
   check.

   It stops at the first problem. In order:
   - **Preflight**, before anything is built or written remotely: clean tree on `main`, equal to `origin/main`; the
     tag and any release or draft for it don't exist yet; `check-release-config` passes and says this version; the
     Developer ID identity and the notarization API key are there; both Rust targets are installed; 15 GB free;
     `TAURI_SIGNING_PRIVATE_KEY*` is not set. It resolves `minisign` to its real path (it must be outside the repo)
     and records its hash, then runs the `--check-key` test: **the first password prompt**. A wrong password or
     the wrong key stops it here, before the build.
   - **CLI:** builds both architectures, `lipo`, signs with the hardened runtime, notarizes, and packs the binary
     with `LICENSE` (the same layout as v0.1.2).
   - **Linux CLI:** `cargo zigbuild` for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, each packed
     with `LICENSE`. `release-verify` checks each is a static ELF for its CPU that contains its version.
   - **App:** `pnpm tauri build --target universal-apple-darwin --features updater`. Tauri signs the app (and with
     an API key also notarizes and staples it) and makes the DMG; the script then signs, notarizes and staples the
     DMG, and staples the app. Neither the updater
     key's password nor any signing variable is in this environment. pnpm install, vite and their plugins do run
     third-party code as you, though, and nothing they can rewrite (`node_modules`, including the tauri CLI) is
     ever used to sign.
   - **Gate 1:** `release-verify --app-only` on the built app. Only an app that passes gets the updater signature.
   - **Updater bundle:** packs `Hullspace.app.tar.gz` (only `Hullspace.app/` at the top, no `._` files), checks that
     `minisign` still has the hash it had in preflight, and signs with it directly: **the second password prompt**,
     read by minisign itself, so neither this script nor any other process gets the password. The trusted comment
     is `timestamp:…<TAB>file:Hullspace.app.tar.gz<TAB>version:X.Y.Z`, the format `tauri signer sign --app-version`
     writes and the updater's `requireSignedVersion` reads. The `.sig` is that signature, base64-encoded, as Tauri
     writes it.
   - Writes `latest.json` (4 darwin entries, all pointing at the browser URL of `Hullspace.app.tar.gz` on this
     tag, never api.github.com) and `SHA256SUMS`, each once.
   - **Gate 2:** `release-verify out X.Y.Z` on the 9 files. The updater signature is checked against the signing
     key pinned in `check-release-config` (`--signing-pubkey`), which during a key rotation differs from the key
     built into the app.
   - Asks, then pushes the tag and uploads a **draft** (never `--clobber`). Downloads the draft again, checks every
     file byte for byte and against GitHub's digests, and runs `release-verify` on the downloaded copies.
   - Asks **"Publish vX.Y.Z as Latest?"**, publishes, and checks that `releases/latest/download/latest.json` and
     `Hullspace.dmg` now serve this release.
3. **Homebrew.** Publishing runs `tap-bump.yml`. Its `verify` job has no secrets: it downloads the published files,
   checks them against `SHA256SUMS` and GitHub's digests, and runs `release-verify --expect-published`. Its `style`
   job, also without secrets, renders formula and cask and runs `brew style` (which may install RuboCop gems). Its
   `bump` job (environment `tap`) runs no third-party code: it renders the same formula and cask from
   `packaging/homebrew/` with those checksums and makes one commit `hullspace X.Y.Z` on the tap. The tap is checked
   out with `persist-credentials: false`, git hooks are off, and the token reaches only the upload to the tap (as an
   HTTP header) and `gh pr create`. It never moves the tap to an older version. To run it again for a tag:
   `gh workflow run tap-bump.yml --ref vX.Y.Z`.
4. `out/` keeps the released files. Archive it if you want (to the NAS, one `.tar.zst`), then remove it: the next
   release refuses to start while `out/` exists.

### If it fails

- **Before the tag is pushed:** nothing outside this Mac changed. Fix the cause, move `out/` away, run it again.
- **After the tag is pushed, before publishing:** the script prints the commands that delete the draft and the tag.
  It never deletes anything itself.
- **After publishing:** roll forward. Don't delete or replace files on a published release (with immutable releases
  on, GitHub won't let you). Fix it and ship `X.Y.Z+1`. The updater only moves to higher versions, so a bad release
  can only be fixed by a newer one; keep the updater key available for that.

### Rules

- **Never publish a release without `latest.json` and `Hullspace.dmg`.** GitHub's Latest release is what installed
  apps and the Download button read; one without them silently stops updates and breaks the download link. There are
  no CLI-only releases. If one is ever needed, publish it with `gh release create --latest=false` (`make_latest=false`).
- **Roll forward only** (above).
- **Before shipping any change to the on-disk format** (quarantine manifests, `index.json`, backup records), bump
  `FORMAT` in `crates/core/src/compat.rs` in the same release. Older copies then refuse to change data a newer one
  wrote, instead of misreading it. This is a hard blocker for feat/delete-now's `journal.jsonl` quarantine format.

## App updates

The updater is release-only and lives in Rust (`app/src-tauri/src/updates.rs`, cargo feature `updater`, which only
`scripts/release` turns on; it can't be combined with `e2e`). The page has no updater plugin and no `updater:`
permission; it only shows the state and sends clicks.

- **When:** 60 s after launch, then about every 6 hours (±20 min), and when the user clicks "Check for updates".
  Off with the sidebar's Auto-check switch (`[updates] auto_check` in `~/.hullspace/policy.toml`) or
  `HULLSPACE_NO_UPDATE_CHECK=1`. Each check is one HTTPS GET of `latest.json` from github.com.
- **Only in a signed release:** updates are off in debug builds, and in any app whose own signature doesn't meet the
  Developer ID requirement for team HLGNVK2AMX ("Unsigned build · reinstall from hullspace.app to get updates").
- **Only where it can install without a password:** run from `/Volumes/…` (the DMG), from an App Translocation path,
  or from a folder the user can't write to, nothing is downloaded and the sidebar says what to do.
- **Checked before it's offered:** the plugin verifies the minisign signature and that the signed version equals the
  announced one (`requireSignedVersion`). Then the app unpacks a copy into `~/.hullspace/updates/` exactly as the
  installer would and requires `codesign --verify --deep --strict` against the Developer ID requirement, a
  notarization ticket for that code (`codesign --verify -R=notarized`; the updater writes the bundle without a
  quarantine flag, so Gatekeeper never checks it at launch), bundle id `app.hullspace`, and an `Info.plist` version
  equal to the announced one and newer than the running app. The copy is always removed. Downloading needs 1 GB
  free.
- **Install:** only on the Restart click, and only when no consented action (move to quarantine, restore, purge, cache
  clean, backup restore, pnpm migration) is running; the button also waits for scans and other background jobs.
  No new action can start while it installs.
- **Quitting** (menu, Cmd+Q, tray, closing the window) while an action or the update install runs is held, with
  "Quit when done" and "Keep running"; quitting again within 10 s stops it anyway. That 10 s window covers only the
  work the held quit was about: it ends when everything finishes or a new action starts, and the app's own quit
  never counts as the second one. "Quit when done" during an update install waits for the install and then quits
  instead of relaunching. Quit from the Dock, a logout or a shutdown still ends the app at once.
- **Errors** are never shown as "up to date": a missing `latest.json` is an error. `update` usage events record
  available / downloaded / vetted / installed / failed, under the usual usage-stats switch.
- **CLI skew:** the app warns when the Homebrew CLI is older than itself, since they share `~/.hullspace`.

**Getting the first updater release.** 0.1.x has no updater: those users need one manual install, either the DMG or
`brew upgrade`. So the cask does **not** say `auto_updates true` until the release after the first updater release
(Homebrew skips `auto_updates` casks in a plain `brew upgrade` and `brew outdated`, deciding from the tap's current
cask). `scripts/check-release-config` enforces it through `FIRST_UPDATER_VERSION`:

1. The first release with the updater ships with `FIRST_UPDATER_VERSION` empty and no `auto_updates` in the cask,
   so `brew upgrade` moves Homebrew's 0.1.x installs onto it.
2. Once it's published, the next release commit sets `FIRST_UPDATER_VERSION` to that version and adds
   `auto_updates true` to `packaging/homebrew/hullspace-app.rb` (above `depends_on`). From then on the app updates
   itself and `brew upgrade` leaves it alone.

Homebrew users still on 0.1.x after step 2 need `brew upgrade --cask --greedy hullspace-app` (the README says so).
Someone who installed the DMG and wants Homebrew to manage it: `brew install --cask --adopt
gopher-tech/tap/hullspace-app`. A locally built app (ad-hoc signed, like a `pnpm tauri build`) never updates: replace
it with the release DMG once.

## Key custody

The updater key (`~/.tauri/hullspace.key`, key id `435E475957A6A7D7`) is what every installed app trusts.

- **Keep an offline, encrypted backup** of the key file and its password (a password manager, or an encrypted file on
  the NAS; never plaintext on a share). If the key is lost, no installed app can ever update again and every user
  has to reinstall by hand.
- **Never generate a new key casually.** A different key strands every install that trusts this one.
- **Rotation.** `scripts/check-release-config` separates the key releases are signed with (`PUBKEY`/`KEY_ID`, what
  installed apps trust) from the key the new build embeds (`NEXT_PUBKEY`/`NEXT_KEY_ID`, empty except during a
  rotation). `release-verify` checks the `.sig` against the signing key; `check-release-config` checks the embedded
  key. `scripts/test-release-scripts` covers both steps with throwaway public keys.
  1. Make the new key on the release Mac, with a new password, and back it up like the old one.
  2. **Rotation release:** in the release commit, set `NEXT_PUBKEY` and `NEXT_KEY_ID` to the new key and put the new
     public key in `tauri.conf.json` (`plugins.updater.pubkey`). Run `scripts/release --check-key` and
     `scripts/release X.Y.Z` with the **old** key (the default `HULLSPACE_UPDATER_KEY`). Installed apps accept it
     (old key) and from then on trust only the new key.
  3. **Wait** until most installs have it. Any install that skips the rotation release can't verify anything signed
     with the new key and has to reinstall by hand, so keep this window long (weeks) unless the old key is
     compromised; then rotate at once (whoever holds the old key can sign for old installs anyway).
  4. **Next release:** move the new key into `PUBKEY`/`KEY_ID`, empty `NEXT_PUBKEY`/`NEXT_KEY_ID`, and release with
     `HULLSPACE_UPDATER_KEY` pointing at the new key (run `--check-key` first). Retire the old key but keep its
     backup until the next rotation.

## Platforms

| | App | CLI | Updates |
|---|---|---|---|
| macOS (universal) | DMG, Homebrew cask | Homebrew formula, tarball | in-app updater; tap bumped on publish |
| Linux x86_64 / aarch64 | none | Homebrew formula (Linuxbrew), tarball | `brew upgrade`; tap bumped on publish |

**Linux CLI.** Static musl binaries, cross-built on the release Mac with `cargo zigbuild` (one-time setup:
`brew install zig cargo-zigbuild` and `rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl`).
The `linux` CI job runs the core and CLI tests on Ubuntu and the same static builds. What differs on Linux:

- Running processes come from `/proc` (`util::process_cwds`, `process_cmdlines`, `open_by_any`), not `lsof`/`ps`.
  On every platform, a check that can't run means "in use": clean, worktree moves, offload and pnpm migration
  refuse instead of going ahead.
- `health` reads `/proc/meminfo` (memory and swap) and `/proc/<pid>/status` (VmRSS). Linux has no pressure level
  like macOS's, so pressure is warning below 10% MemAvailable and critical below 5%.
- No iCloud detection (macOS only); Dropbox and other sync roots are found the same way.
- The app is macOS only.

**Windows** is out of scope: the core uses Unix-only APIs, so it's a port, not a build.

**Future: releases built in CI.** Once the Apple secrets exist, move to separate jobs in a protected `release`
environment: build with no secrets; sign, notarize and updater-sign in a job that runs only first-party tools
(codesign, notarytool, minisign), never pnpm, vite or anything from `node_modules`; publish with a token that can
only write releases. The checks in `release-verify` stay the gate.

## Dependency pins

Dependabot never bumps these in its bulk PRs (`.github/dependabot.yml`):

- **`tauri-plugin-updater`** (Cargo, pinned `=2.14.1`): ignored by Dependabot; bump by hand. Before bumping, read the
  new version's `src/updater.rs`: the macOS install (`install_inner`: where it extracts, how it drops the first path
  component, how it swaps the bundle), `verify_signature` / `signed_version` (trusted-comment format, that
  `requireSignedVersion` is still honored), and the `Error` variants `updates.rs` maps. Update `rules::strip_first`,
  `updates.rs` `extract` and `release-verify` if any of that changed.
- **`@tauri-apps/*`** (npm): a Dependabot group of its own. The CLI builds, signs and notarizes the release app
  (it no longer signs updates). Read its changelog for bundler, codesign and notarization changes; Gates 1 and 2
  catch a wrong result, but only at release time.

## Merging feat/delete-now

That branch has an earlier updater driven from the page. When it merges, keep this design and drop its version:
`updates.ts` `downloadAndInstall`, the `updater:default` capability, `restart_app`, the `@tauri-apps/plugin-updater`
dependency and `release-linux.yml`. The public key is the same, so nothing changes for installs.

## Why not the Mac App Store

The App Store requires the App Sandbox. A sandboxed app can only touch folders the user picks in an Open dialog, stored as security-scoped bookmarks. It also can't reliably run `git`, `pnpm` or `xcrun` against your repos. hullspace needs to:

- walk `~/dev`
- move folders into `~/.hullspace/quarantine`
- run `git worktree lock`, `git worktree repair` and similar commands

Under the sandbox, those either break or turn into constant permission prompts. Dev tools like this one (DaisyDisk's direct build, Tower, Mole) ship direct for the same reason.

### Full Disk Access

It's only needed to measure other apps' containers, for example Docker's `~/Library/Containers/com.docker.docker`. An app can't request it in code. Link users to System Settings: `x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles`. A future UI tweak could show a "Grant Full Disk Access" button when a size comes back as 0.

## Local builds (unsigned)

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # rustup stable; Homebrew's rustc 1.88 is too old for Tauri
cargo build --release -p hullspace      # → target/release/hullspace
cd app && pnpm install && pnpm tauri build --bundles app   # → target/release/bundle/macos/Hullspace.app
```

These have no updater (no `--features updater`); the sidebar says "Development build · updates off".

## Next steps

- **"Install command line tool" in the app.** Bundle the CLI as a sidecar (`bundle.externalBin`) and offer a button that symlinks it into `/usr/local/bin`, the way VS Code installs its `code` command. One download then gets both.
