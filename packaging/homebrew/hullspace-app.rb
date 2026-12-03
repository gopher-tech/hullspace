# Homebrew cask for the desktop app, for the same tap (Casks/hullspace-app.rb).
# The DMG must be signed + notarized: Homebrew 5 casks must pass Gatekeeper.
cask "hullspace-app" do
  version "0.1.0"
  sha256 "REPLACE_WITH_SHA256"

  url "https://github.com/gopher-tech/hullspace/releases/download/app-v#{version}/Hullspace_#{version}_universal.dmg"
  name "Hullspace"
  desc "Reclaim disk space from dev artifacts, stale worktrees and caches — consent first"
  homepage "https://github.com/gopher-tech/hullspace"

  depends_on macos: ">= :monterey"

  app "Hullspace.app"

  # No `zap` for ~/.hullspace on purpose: quarantine may hold the only copy of files like .env.
end
