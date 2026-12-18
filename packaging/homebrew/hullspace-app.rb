# Kept in gopher-tech/hullspace (packaging/homebrew) and rendered into gopher-tech/homebrew-tap by
# .github/workflows/tap-bump.yml on each published release (scripts/render-homebrew sets version and sha256).
# The tap holds the released values; the copy in the hullspace repo may lag.
cask "hullspace-app" do
  version "0.1.2"
  sha256 "2227a71113b388b5ad3d963225d5eb9fb5fe21909f2c6fe09fffd00fd525e49f"

  url "https://github.com/gopher-tech/hullspace/releases/download/v#{version}/Hullspace_#{version}_universal.dmg"
  name "Hullspace"
  desc "Reclaim disk space from dev build output, stale worktrees and caches"
  homepage "https://hullspace.app/"

  livecheck do
    url :url
    strategy :github_latest
  end

  # No `auto_updates true` yet: `brew upgrade` skips casks that have it, and 0.1.x can't update itself, so the
  # first release with the in-app updater has to reach Homebrew users through a plain `brew upgrade`. Add it in
  # the release after that one (scripts/check-release-config, FIRST_UPDATER_VERSION, enforces both).
  depends_on macos: :monterey

  app "Hullspace.app"

  # No `zap` for ~/.hullspace on purpose: quarantine may hold the only copy of files like .env.
end
