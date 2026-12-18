# Kept in gopher-tech/hullspace (packaging/homebrew) and rendered into gopher-tech/homebrew-tap by
# .github/workflows/tap-bump.yml on each published release (scripts/render-homebrew sets url and sha256).
# The tap holds the released values; the copy in the hullspace repo may lag (the Linux checksums here are
# placeholders: v0.1.2 had no Linux builds).
class Hullspace < Formula
  desc "Safely reclaim disk space from dev build output, worktrees and caches"
  homepage "https://hullspace.app"
  license "Apache-2.0"

  # One universal binary for both Mac chips (Homebrew allows url only under on_arm / on_intel).
  on_macos do
    on_arm do
      url "https://github.com/gopher-tech/hullspace/releases/download/v0.1.2/hullspace-0.1.2-macos-universal.tar.gz"
      sha256 "03f1612e412359d7e1d84b9dd172e21c8c79fb396ec140916ddf49c38282f0b6"
    end
    on_intel do
      url "https://github.com/gopher-tech/hullspace/releases/download/v0.1.2/hullspace-0.1.2-macos-universal.tar.gz"
      sha256 "03f1612e412359d7e1d84b9dd172e21c8c79fb396ec140916ddf49c38282f0b6"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/gopher-tech/hullspace/releases/download/v0.1.2/hullspace-0.1.2-linux-x86_64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_arm do
      url "https://github.com/gopher-tech/hullspace/releases/download/v0.1.2/hullspace-0.1.2-linux-aarch64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    bin.install "hullspace"
  end

  test do
    assert_match "hullspace", shell_output("#{bin}/hullspace --version")
  end
end
