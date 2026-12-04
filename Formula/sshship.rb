class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  version "0.1.6"
  license "Apache-2.0"

  on_arm do
    url "https://github.com/tentacle-pro/sshship/releases/download/v0.1.6/sshship-v0.1.6-aarch64-apple-darwin.tar.gz"
    sha256 "4f6ce7e14907683a37524d8628eb8aa798755ae2740b2e0727b8b60113f2c90d"
  end

  head do
    url "https://github.com/tentacle-pro/sshship.git", branch: "main"
    depends_on "rust" => :build
  end

  def install
    if build.head?
      system "cargo", "install", *std_cargo_args(path: "crates/tui-app")
    else
      bin.install "sshship"
    end
  end

  test do
    assert_match "sshship", shell_output("#{bin}/sshship --version")
  end
end
