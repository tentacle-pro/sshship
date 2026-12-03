class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  version "0.1.3"
  license "Apache-2.0"

  on_arm do
    url "https://github.com/tentacle-pro/sshship/releases/download/v0.1.3/sshship-v0.1.3-aarch64-apple-darwin.tar.gz"
    sha256 "df5eb3f79183f6f977611ad0babfc2769c128aad2198d7275aa83ac6f1586cdd"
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
