<img src="brand/hullspace.svg" width="96" alt="Hullspace">

# Hullspace

Find and safely reclaim disk space across all your projects: build artifacts, stale git worktrees and global caches. Also scans dependencies for malware indicators.

## Safety model

- **Scans are read-only.** `scan`, `report`, `clean` (without `--apply`), `worktrees`, `migrate-check`, `security` and `caches` never change anything. Git is run with `GIT_OPTIONAL_LOCKS=0`, so `git status` doesn't touch your index.
- **Consent from a human, every time.** Anything that changes the disk needs `--apply` / `--remove` and an interactive terminal (it refuses to run when piped). You approve items one by one or per group, then type `yes` at the end. Anything permanent, and pnpm migration, asks for a fresh word each time (like `delete-4821`), so a canned answer can't approve it. These stop accidents and scripts; a program that drives a terminal and reads the prompt could still answer it, so tell your coding agents to scan and report but never apply (see `hullspace health` for a check they can run).
- **Nothing is deleted directly.** Approved items are *moved* (an instant rename on the same volume) into `~/.hullspace/quarantine`, and `hullspace restore` puts them back. Only `hullspace purge` deletes (and global caches cleaned by their own tool, which say so), and it asks you to type `delete-` plus a fresh number. Moves between volumes are refused rather than done as copy + delete.
- **Scans your whole home folder by default**, so you never have to pick where your projects live. It skips
  `~/Library`, the Trash, tool folders like `~/.nvm` or `~/.ollama` (their caches are under `hullspace caches`),
  app and library bundles (`.app`, `.photoslibrary`...) and other disks mounted inside. Projects Unity Hub lists
  outside your home folder are scanned too. `hullspace scan <folder>` scans one folder only.
- **Archive what isn't build output.** `hullspace offload` lists projects with no activity for 180 days and
  files over 500 MB unused for 90 days (both set in the policy's `[offload]`). Approved items are written as one
  `.tar.zst` each to the `[backup] target` (e.g. your NAS), checked there, and only then moved to quarantine; if
  the archive fails, the item stays where it is. Without a backup target, nothing is offered. Repos with linked
  worktrees, cloud-synced folders and tool folders are never offered. Big tool stores (Ollama, LM Studio,
  Hugging Face) are listed with the tool's own command to shrink them.
- **Protected automatically:**
  - anything inside a cloud-synced folder (Dropbox, iCloud Drive, OneDrive, Google Drive): it's listed, never
    offered, because moving it out deletes it on your other devices too. Checked again right before moving
  - directories with tracked files, unless every one is committed, unmodified and pushed (those are offered with a caution, and asked about one by one)
  - build folders containing a git repo, which may hold commits that exist nowhere else
  - anything with a running process in the project or worktree, checked again right before moving
  - anything used in the last 2 days, or more recently than the policy's idle threshold. "Used" includes any file
    written anywhere inside the folder (benchmark baselines, checkpoints), not just the folder's own timestamp
  - folders git shows as new, uncommitted files (`??`, not in `.gitignore`): they may be work, not build output
  - anything inside a repo where git can't answer (dubious ownership, corrupt index): treated as tracked, so the
    stricter "committed and pushed" check runs and fails safe
  - a Unity `Library` while the editor has the project open (`Library/EditorInstance.json` or `Temp/UnityLockfile`)
  - node_modules or venvs that have no lockfile
  - build folders that a reinstall wouldn't recreate as they are (checked at scan time and again right before moving):
    - **Python venvs:** every installed package must be in the lockfile (uv.lock, poetry.lock, Pipfile.lock) or in
      `requirements*.txt` / `pyproject.toml` / `setup.py` / `setup.cfg`, or be a dependency of something that is. Packages
      `pip install`ed by hand, editable installs of folders outside the project, and git installs the manifest doesn't
      reference all protect the venv. Version drift and a missing original Python are shown as cautions.
    - **node_modules:** packages not in the lockfile or package.json that your code imports (`--no-save` installs,
      hand-copied packages) and `npm link`s to folders outside the repo protect it. Unlisted leftovers that nothing
      imports are a caution. Files changed inside node_modules after the last install (hand edits, an agent
      debugging inside a package) protect it; with a `patches/` folder they're a caution instead.
    - **CocoaPods:** `Pods/Manifest.lock` must match `Podfile.lock`, and no file in Pods may be newer than the install.
    - **dist / build:** package.json must have a build script that recreates it.
    - **Worktrees:** the same checks run on every build folder inside a worktree, and the results are listed with the `.env`-style warnings.
  - pnpm/bun-linked node_modules (deleting them frees nothing)
  - worktrees that are dirty, have untracked files or unpushed commits, have no remote, are locked, or are orphaned
  - worktrees with work `git status` misses: skip-worktree/assume-unchanged edits, a merge or rebase in progress, submodules with unpushed commits, nested repos
- **Worktrees:**
  - Before removing one, it lists ignored files that exist only on this machine (like `.env`).
  - Quarantined worktrees are `git worktree lock`ed, so git can't prune their metadata.
  - `purge` warns again about any of these local-only files.
- **Running programs:** nothing is moved while a process has its working directory anywhere in the same repo, or
  while a running command line points inside the folder (e.g. a job started with `proj/.venv/bin/python`).
- **Purging a worktree** removes only that worktree's own git bookkeeping, never a repo-wide `git worktree prune`.
- **Global caches** are cleaned with each tool's own command (`npm cache clean`, `pnpm store prune`, …) or by quarantine. Docker, Rust toolchains and pnpm stores belonging to other pnpm versions are shown, but hullspace leaves them to you.

## Machine health

`hullspace health` shows free disk, memory pressure, swap and the processes using the most memory (with their
full command lines). It exits 0 when all is well, 1 on a warning and 2 when critical, so agents and scripts can
check before a heavy job: `hullspace health >/dev/null || echo "not now"`. The menu bar item runs the same check
every 30 seconds: it shows a short warning next to the icon while there's a problem and posts a notification
whenever things get worse.

## Backups before purge (optional)

Set a target in `~/.hullspace/policy.toml` and `purge` archives chosen kinds before deleting them:

```toml
[backup]
target = "nas:/volume1/backups/hullspace"   # ssh host:path (e.g. over Tailscale), or a local folder
kinds = ["rust-target", "unity-library", "js-build-output", "gradle-build", "swift-build", "maven-target"]
```

- Each item becomes ONE `<name>@<time>.tar.zst` under the target, mirroring its original path. One file per item
  keeps parity arrays (SnapRAID) happy and makes old backups cheap to prune.
- The SHA-256 is checked on the far side before the quarantined copy is deleted. A backup that fails or doesn't
  verify leaves the item in quarantine. An unreachable target stops the purge before anything is deleted.
- Dependency folders (node_modules, venvs, Pods) aren't in the default list: they reinstall from lockfiles.
- `hullspace backups` lists them; `hullspace backups --restore <id>` unpacks one to its original path (never over
  something that exists), checking the checksum on the way in. Needs `zstd` (`brew install zstd`).

## Moving a project to pnpm: `hullspace migrate`

One project at a time, after a typed confirmation (`migrate`):

1. Refuses if the repo has uncommitted changes, HEAD is detached, pnpm is missing, it's Yarn Berry, or something runs in the repo.
2. New branch `hullspace/pnpm-<time>`. A `packageManager` pin to npm/yarn is switched to the installed pnpm (exact string edit).
3. `pnpm import` converts package-lock.json / yarn.lock, keeping the same versions. `.npmrc` gets `node-linker=hoisted`:
   the same flat node_modules npm gives, so undeclared imports keep working, with files still shared from the pnpm store.
   Workspaces become `pnpm-workspace.yaml`; on pnpm 10+ the deps that already ran install scripts are approved there.
4. Old node_modules → quarantine; `pnpm install --frozen-lockfile`; then the project's `build` and `test` scripts.
5. All pass → commit only the migration's files on that branch (never merged or pushed). Anything fails → the branch,
   files and original node_modules are put back exactly. Logs: `~/.hullspace/migrate/`.

It runs the project's own install/build/test scripts, as `npm install` would.

## Worktrees without the disk cost: `wt`

`scripts/wt` (link it onto your PATH) creates worktrees that don't duplicate heavy folders:

```sh
wt new feat/x [base]   # ../<repo>-wt-feat-x; Unity Library/ and npm node_modules/ cloned from the main checkout (APFS clones, ~0 bytes)
wt seed                # re-seed inside a worktree (e.g. after closing Unity)
wt rm feat/x           # only if clean, every commit pushed or merged, not locked, nothing running inside; never --force
```

pnpm/bun already share a store, so `wt new` just tells you to run their install. Venvs and Rust `target/` aren't
cloned (absolute paths); sccache covers Rust.

## Layout

| Path | What |
|---|---|
| `crates/core` | Scanning, safety rules, and the **consent gate**. The front ends (CLI and app) change the disk only through `consent::ConsentGate` (propose → typed confirmation → execute, single-use, 10-minute expiry). |
| `crates/cli` | The `hullspace` command-line tool |
| `app/` | Desktop app: Tauri 2 + React + Tailwind + shadcn-style Radix components, with a menu-bar item that only shows status |

The CLI and the app call the same core, so they enforce identical rules.

## Building from source

Needs macOS 12+, the Xcode command line tools (`xcode-select --install`), Rust stable via rustup, Node 22 and
pnpm, and `zstd` for backups (`brew install zstd`). The workspace includes the app, so build its web UI once
before any `cargo` command (Tauri embeds `app/dist`):

```sh
(cd app && pnpm install && pnpm build)
cargo build --release -p hullspace      # the CLI → target/release/hullspace
cargo test --workspace
```

### Linux (CLI only)

The CLI runs on Linux (x86_64 and aarch64): `brew install gopher-tech/tap/hullspace` with Homebrew on Linux, or
the static `hullspace-X.Y.Z-linux-<arch>.tar.gz` from a release (check it against `SHA256SUMS`). To build it,
only Rust is needed: `cargo build --release -p hullspace` doesn't build the app, so `app/dist` isn't needed.
Running processes are read from `/proc`; if they can't be, nothing is moved. The desktop app is macOS only.

## Desktop app

```sh
export PATH="$HOME/.cargo/bin:$PATH"    # rustup stable (Tauri needs rustc ≥ 1.90)
cd app && pnpm install && pnpm tauri dev
pnpm dev                                # browser-only UI preview with sample data
```

See [RELEASING.md](RELEASING.md) for signing, notarization, Homebrew and releases.

## Usage

```sh
cargo build --release -p hullspace   # binary: target/release/hullspace  (or: cargo install --path crates/cli)

hullspace scan                # read-only, whole home folder; writes ~/.hullspace/index.json
hullspace scan ~/dev          # or only one folder
hullspace report              # sizes by kind / folder / idle time
hullspace offload             # dormant projects + large old files that could live on your NAS (dry run)
hullspace offload --apply     # review each → archive to [backup] target, verify, then quarantine
hullspace clean               # dry-run plan under the policy
hullspace clean --apply       # review + approve → quarantine
hullspace worktrees           # all worktrees with state; ✓ = safe to remove
hullspace worktrees --remove  # review each removal
hullspace worktrees --prune-metadata   # offer `git worktree prune` for already-deleted dirs
hullspace migrate-check       # estimate npm/yarn → pnpm savings + blockers (never migrates)
hullspace migrate <project>   # move ONE project to pnpm on a new branch; see below
hullspace security ~/dev      # malware indicators (offline)
hullspace security ~/dev --online      # + OSV known-malware lookup (sends only name+version)
hullspace caches [--apply]    # npm/pnpm/yarn/Xcode/simulators/Gradle/Docker
hullspace restore [batch]     # list or restore quarantine
hullspace purge [--all]       # permanently delete quarantine (default: batches older than 7 days); backs up first if configured
hullspace backups [--restore ID]      # list backups made before purges, or restore one
hullspace saved               # total space freed so far (~/.hullspace/ledger.jsonl)
hullspace policy [--init]     # show policy / write ~/.hullspace/policy.toml to edit
```

## Sizes

`du` counts APFS clones and hardlinks at full size. pnpm and bun install packages as clones of their store, so deleting a pnpm project's node_modules frees almost nothing. hullspace measures each file's *private* size (`ATTR_CMNEXT_PRIVATESIZE`) and counts hardlinked files as shared, so "reclaimable" means what you would actually get back.

## Tests

```sh
cargo test -p hullspace-core
python3 tests/e2e.py target/release/hullspace   # drives the real binary through a terminal, in a temp sandbox
python3 tests/accuracy.py target/release/hullspace   # compares predicted sizes with du and the real change in df (writes ~2 GB temporarily)
# Real app window, scripted (test-only build; a window appears briefly):
(cd app && pnpm tauri build --no-bundle --features e2e) && cp target/release/hullspace-app /tmp/hullspace-app-e2e
python3 tests/ui.py /tmp/hullspace-app-e2e sandbox    # full cleanup flow on a temp sandbox
python3 tests/ui.py /tmp/hullspace-app-e2e readonly   # real data; only reads the screen
(cd app && pnpm tauri build --bundles app)           # rebuild the normal app afterwards
```

## Security checks

- Shai-Hulud worm indicators: `setup_bun.js` / `bun_environment.js` in packages, `truffleSecrets.json`, and malicious GitHub workflows
- Dependency install scripts, and the files they run, checked for remote execution (`curl | sh`), exfiltration endpoints, secret access together with network calls, and obfuscation
- `.vscode/tasks.json` tasks that run automatically on folder open (used by fake-job-interview malware)
- Python `.pth` startup code, and git hooks
- `--online`: every installed npm / PyPI / crates.io version checked against OSV `MAL-*` advisories

These are heuristics plus known indicators. They don't replace `npm audit` / `pip-audit` / `cargo audit`, which cover vulnerabilities rather than malware.

## Usage stats

Hullspace sends anonymous usage stats so we can see which features are used. It's on by default and says so the
first time it runs. Turn it off with `hullspace telemetry off`, the switch at the bottom of the app's sidebar,
`DO_NOT_TRACK=1` or `HULLSPACE_NO_TELEMETRY=1`. Turning it off deletes the install id and anything not yet sent.

- **Sent:** command and screen names, which kinds of build folders a scan found, counts and size ranges (like
  "1-5GB"), whether an action finished, the app version, OS and CPU type, and a random install id.
- **Never sent:** paths, file, project, repo or package names, exact sizes, error text, or anything from your files.
- See exactly what is waiting to be sent: `hullspace telemetry show`. The code is in
  [`crates/core/src/analytics.rs`](crates/core/src/analytics.rs).
- Debug builds send nothing. Stats go to our own analytics server and to Amplitude.

## Updates

Release builds of the app check for a new version 60 seconds after launch and about every 6 hours. Each check is
one HTTPS GET of `latest.json` from github.com (the latest Hullspace release); nothing else is sent. Turn it off
with the "Auto-check" switch in the app's sidebar or `HULLSPACE_NO_UPDATE_CHECK=1`; "Check for updates" still
works when you click it.

- An update downloads in the background and is checked twice before it's offered: against Hullspace's update
  signing key (the signature also names the version, so an old release can't be passed off as new), and against
  Hullspace's Apple Developer ID and notarization.
- It installs only when you click **Restart**, and never while a cleanup, restore, purge or migration is running.
  Quitting while one runs (or while the update installs) waits for it ("Quit when done"); quit again within 10
  seconds to stop it anyway.
- Builds from source (`pnpm tauri dev`, local builds), copies run from the DMG, and copies in a folder you can't
  write to don't update themselves; the sidebar says why.
- Installed the app with Homebrew? Version 0.1.x can't update itself: run `brew upgrade` once to get the first
  version that can. After that the app updates itself and `brew upgrade` leaves it alone; if you're still on 0.1.x
  by then, use `brew upgrade --cask --greedy hullspace-app`. The CLI is a formula: `brew upgrade hullspace`. The
  app warns when the CLI is older than it.

## Not built yet (planned)

- Cloud archive before delete: git bundle plus local-only files, encrypted with `age`, uploaded to S3/R2/B2
- Offload to a cloud bucket too (today `offload` archives to a local folder or ssh host such as a NAS): upload to your
  own S3/R2/B2 bucket (encrypted), verify the upload byte-for-byte, then replace the local file with a small stub that records
  where it went and its checksum. `hullspace fetch <stub>` brings it back. Same consent flow: propose, review, typed confirmation;
  the local copy goes to quarantine first, so a bad upload can still be undone. Candidates: `~/.cache/huggingface`, Ollama and
  LM Studio models, `*.safetensors` / `*.gguf` / `*.ckpt`, `.mp4` / `.mov` in project folders. Note: files that tools load by path
  (e.g. a model a script opens) must be fetched before use; the UI should say which project referenced it last.
- Scheduled scans
- Pause and resume for long scans (today: Stop is safe and instant, but the next run starts over)

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE). To report a bug that could lose data, see [SECURITY.md](SECURITY.md).
