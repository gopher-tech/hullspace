class Hullspace < Formula
  desc "Safely reclaim disk space from dev build output, worktrees and caches"
  homepage "https://hullspace.app"
  url "https://github.com/gopher-tech/hullspace/releases/download/v#{version}/hullspace-#{version}-macos-universal.tar.gz"
  version "0.1.1"
  sha256 "296bb5777ae45b16995a4f27e8ae25f38e9c32d56792ac15fa29c27fe9fe9882"
  license "Apache-2.0"
  depends_on :macos

  def install
    bin.install "hullspace"
  end

  test do
    assert_match "hullspace", shell_output("#{bin}/hullspace --version")
  end
end
