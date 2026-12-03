# Homebrew formula for the CLI. Lives in your tap repo (e.g. github.com/<you>/homebrew-tap/Formula/hullspace.rb).
# Update `version`, `url` and `sha256` from the release's SHA256SUMS after each CLI release.
class Hullspace < Formula
  desc "Find and safely reclaim disk space from dev artifacts, stale worktrees and caches"
  homepage "https://github.com/gopher-tech/hullspace"
  version "0.1.0"
  url "https://github.com/gopher-tech/hullspace/releases/download/cli-v#{version}/hullspace-#{version}-macos-universal.tar.gz"
  sha256 "REPLACE_WITH_SHA256"
  license "Apache-2.0"
  depends_on :macos

  def install
    bin.install "hullspace"
  end

  test do
    assert_match "hullspace", shell_output("#{bin}/hullspace --version")
  end
end
