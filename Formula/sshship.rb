class Sshship < Formula
  desc "Local-first AI-assisted ~/.ssh/config TUI manager and launcher in pure Rust"
  homepage "https://github.com/tentacle-pro/sshship"
  version "0.1.5"
  license "Apache-2.0"

  on_arm do
    url "https://github.com/tentacle-pro/sshship/releases/download/v0.1.5/sshship-v0.1.5-aarch64-apple-darwin.tar.gz"
    sha256 "0a0685021942d0e0870a848128328da890e8c0ea53d1c91f1ab8d9b02a894ec4"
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
