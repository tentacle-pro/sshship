class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  license "Apache-2.0"
  head "https://github.com/tentacle-pro/sshship.git", branch: "main"

  # Release tarball URL and sha256 will be populated automatically on v0.1.0 release.
  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/tui-app")
  end

  test do
    assert_match "sshship", shell_output("#{bin}/sshship --version")
  end
end
