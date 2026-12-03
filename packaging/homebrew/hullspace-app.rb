cask "hullspace-app" do
  version "0.1.1"
  sha256 "9c154180f1b4603ec03ed7ac34d4fdda20ed364cce426a8167039382ab64d834"

  url "https://github.com/gopher-tech/hullspace/releases/download/v#{version}/Hullspace_#{version}_universal.dmg"
  name "Hullspace"
  desc "Reclaim disk space from dev build output, stale worktrees and caches"
  homepage "https://hullspace.app/"

  depends_on macos: :monterey

  app "Hullspace.app"

  # No `zap` for ~/.hullspace on purpose: quarantine may hold the only copy of files like .env.
end
