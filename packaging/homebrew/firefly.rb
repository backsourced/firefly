# Homebrew formula (template): copy into a tap repository (e.g. backsourced/homebrew-firefly as
# Formula/firefly.rb), set the release URLs and sha256 values printed by the CI release job,
# then: brew install backsourced/firefly/firefly
class Firefly < Formula
  desc "Fast object-oriented language for games, websites and applications"
  homepage "https://github.com/backsourced/firefly"
  version "0.7.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/backsourced/firefly/releases/download/v0.7.0/firefly-macos-arm64.tar.gz"
      sha256 "REPLACE_WITH_SHA256"
    else
      url "https://github.com/backsourced/firefly/releases/download/v0.7.0/firefly-macos-x64.tar.gz"
      sha256 "REPLACE_WITH_SHA256"
    end
  end
  on_linux do
    url "https://github.com/backsourced/firefly/releases/download/v0.7.0/firefly-linux-x64.tar.gz"
    sha256 "REPLACE_WITH_SHA256"
  end

  def install
    bin.install "bin/firefly"
    doc.install Dir["docs/*"]
  end

  test do
    (testpath/"hello.ffx").write("print(\"hi\")\n")
    assert_equal "hi\n", shell_output("#{bin}/firefly #{testpath}/hello.ffx")
  end
end
