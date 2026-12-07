class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  version "0.1.7"
  license "Apache-2.0"

  on_arm do
    url "https://github.com/tentacle-pro/sshship/releases/download/v0.1.7/sshship-v0.1.7-aarch64-apple-darwin.tar.gz"
    sha256 "13c3d458872c264630a141739d91f829be4837f4cb7cc33b7c6a3782c259f1a8"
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
