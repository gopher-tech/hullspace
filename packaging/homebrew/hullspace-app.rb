cask "hullspace-app" do
  version "0.1.2"
  sha256 "2227a71113b388b5ad3d963225d5eb9fb5fe21909f2c6fe09fffd00fd525e49f"

  url "https://github.com/gopher-tech/hullspace/releases/download/v#{version}/Hullspace_#{version}_universal.dmg"
  name "Hullspace"
  desc "Reclaim disk space from dev build output, stale worktrees and caches"
  homepage "https://hullspace.app/"

  depends_on macos: :monterey

  app "Hullspace.app"

  # No `zap` for ~/.hullspace on purpose: quarantine may hold the only copy of files like .env.
end
