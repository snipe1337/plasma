class Plasma < Formula
  desc "lightweight, high-performance process manager written in rust"
  homepage "https://grave.lat"
  version "0.1.0"
  license "AGPL-3.0-or-later"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/snipe1337/plasma/releases/download/v#{version}/plasma-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_MACOS_ARM64_SHA256"
    else
      url "https://github.com/snipe1337/plasma/releases/download/v#{version}/plasma-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_MACOS_X64_SHA256"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/snipe1337/plasma/releases/download/v#{version}/plasma-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_ARM64_SHA256"
    else
      url "https://github.com/snipe1337/plasma/releases/download/v#{version}/plasma-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_X64_SHA256"
    end
  end

  def install
    bin.install "plasma"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/plasma --version")
  end
end
