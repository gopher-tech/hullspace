# Releasing Hullspace

## Recommendation

Ship **outside the Mac App Store**:

- a **signed and notarized** universal DMG
- a signed universal CLI tarball

Publish both on GitHub Releases and install them through a **Homebrew tap**. Users run:

```sh
brew install <you>/tap/hullspace          # CLI
brew install --cask <you>/tap/hullspace-app   # desktop app
```

### Why not the Mac App Store

The App Store requires the App Sandbox. A sandboxed app can only touch folders the user picks in an Open dialog, stored as security-scoped bookmarks. It also can't reliably run `git`, `pnpm` or `xcrun` against your repos. hullspace needs to:

- walk `~/dev`
- move folders into `~/.hullspace/quarantine`
- run `git worktree lock`, `git worktree repair` and similar commands

Under the sandbox, those either break or turn into constant permission prompts. Dev tools like this one (DaisyDisk's direct build, Tower, Mole) ship direct for the same reason.

### Full Disk Access

It's only needed to measure other apps' containers, for example Docker's `~/Library/Containers/com.docker.docker`. An app can't request it in code. Link users to System Settings: `x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles`. A future UI tweak could show a "Grant Full Disk Access" button when a size comes back as 0.

## What's already in the repo

| File | Purpose |
|---|---|
| `.github/workflows/ci.yml` | Tests, frontend build and clippy on every push and PR |
| `.github/workflows/release-app.yml` | Tag `app-vX.Y.Z` → universal `.app` and `.dmg`, signed and notarized via `tauri-action`, as a **draft** release |
| `.github/workflows/release-cli.yml` | Tag `cli-vX.Y.Z` → universal CLI (built with `lipo`), signed with hardened runtime, notarized, tarball and SHA256SUMS as a **draft** release |
| `packaging/homebrew/hullspace.rb` | Formula template for your tap |
| `packaging/homebrew/hullspace-app.rb` | Cask template. It deliberately has **no `zap`**, so the quarantine is never wiped by `brew uninstall --zap` |

Releases are drafts, so nothing goes public until you click **Publish**.

## One-time setup

1. **Signing certificate.** A `Developer ID Application` certificate from the Apple Developer account; its name is what Gatekeeper shows users.
   - In Keychain Access, export it with its private key as a `.p12`.
   - Run `openssl base64 -A -in cert.p12 | pbcopy` and save the result as the `APPLE_CERTIFICATE` secret.
2. **Notarization key.** In App Store Connect, go to Users and Access → Integrations → Team Keys, and create a key with the *Developer* role. You download the `.p8` file once.
3. **GitHub Actions secrets:**

   | Secret | Value |
   |---|---|
   | `APPLE_CERTIFICATE` | base64 of the `.p12` |
   | `APPLE_CERTIFICATE_PASSWORD` | the `.p12` export password |
   | `KEYCHAIN_PASSWORD` | any random string (used for the temporary CI keychain) |
   | `APPLE_SIGNING_IDENTITY` | `Developer ID Application: <Name> (TEAMID)` |
   | `APPLE_API_ISSUER` | Issuer ID from App Store Connect |
   | `APPLE_API_KEY` | Key ID |
   | `APPLE_API_KEY_P8` | full contents of the `.p8` file |

4. **Homebrew tap.** Create a repo named `gopher-tech/homebrew-tap`. Copy the two templates into `Formula/` and `Casks/`. After each release, paste the version and `sha256`:
   - CLI: from `SHA256SUMS`
   - DMG: from `shasum -a 256 Hullspace_*_universal.dmg`

## Cutting a release

```sh
# bump version in Cargo.toml (workspace.package) and app/src-tauri/tauri.conf.json
git tag cli-v0.1.0 && git push origin cli-v0.1.0
git tag app-v0.1.0 && git push origin app-v0.1.0
# review the draft releases, publish them, then update the tap with the new sha256 values
```

## Local builds (unsigned)

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # rustup stable; Homebrew's rustc 1.88 is too old for Tauri
cargo build --release -p hullspace      # → target/release/hullspace
cd app && pnpm install && pnpm tauri build --bundles app   # → target/release/bundle/macos/Hullspace.app
```

## Next steps

- **Auto-updates.** Add `tauri-plugin-updater`, then:
  1. Generate a key pair with `pnpm tauri signer generate -w ~/.tauri/hullspace.key`. Back it up; if you lose it, existing installs can't update.
  2. Add the public key to `tauri.conf.json` under `plugins.updater.pubkey`, with this endpoint: `https://github.com/gopher-tech/hullspace/releases/latest/download/latest.json`.
  3. Set `bundle.createUpdaterArtifacts: true`.
  4. Add `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` as secrets, and pass `uploadUpdaterJson: true` to `tauri-action`.
- **"Install command line tool" in the app.** Bundle the CLI as a sidecar (`bundle.externalBin`) and offer a button that symlinks it into `/usr/local/bin`, the way VS Code installs its `code` command. One download then gets both.
