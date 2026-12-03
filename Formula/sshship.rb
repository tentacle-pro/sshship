class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  version "0.1.0"
  license "Apache-2.0"

  on_arm do
    url "https://github.com/tentacle-pro/sshship/releases/download/v0.1.0/sshship-v0.1.0-aarch64-apple-darwin.tar.gz"
    sha256 "f2454aa99b9dd0a6ea4e1381da75a0baa8f9b068620f06da9a66b4fd38c5b6df"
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
