# sshship

A local-first, pure Rust TUI for searching, connecting, and AI-assisted maintenance of `~/.ssh/config`.

> **Status**: Active development (Phase 1 complete — lossless config core & distilled `ssh_config(5)` Agent Skills are ready; Phase 2 local AI agent & Phase 3 NSH TUI coming next).

## Why `sshship`?

- **Drop-in `sshs`-style launcher + editor**: Fuzzy-search `~/.ssh/config` and connect via system `ssh`, while also safely editing your config in the same TUI.
- **100% Local-First Privacy**: Talks only to your local OpenAI-compatible LLM runtime (LM Studio, `llama-server`, Ollama, `mlx_lm.server`). Your private network topology, bastion IPs, usernames, and key paths never leave your machine.
- **Distilled `ssh_config(5)` Agent Skills**: OpenSSH `man ssh_config` distilled into 8 modular, on-demand Markdown skills (`skills/`) so small local models stay accurate without bloating context.
- **Lossless Editing & Safety Pipeline**:
  - Byte-for-byte lossless CST parser/writer preserving comments, blank lines, indentation, `Match` blocks, and multi-value directives (`IdentityFile`, `LocalForward`, etc.).
  - Every AI change goes through **Unified Diff preview → `ssh -G -F` real OpenSSH validation → explicit confirmation → timestamped backup + atomic `0600` write**.
- **Modern Terminal Native**: Built in pure Rust on [`nsh-platform-tui`](https://nsh.dev), tested first on **Ghostty**.

## Installation (Homebrew)

Once the CLI binary lands in `v0.1.0`, you can install via Homebrew directly from this repository tap:

```bash
# Option 1: Tap & install
brew tap tentacle-pro/sshship https://github.com/tentacle-pro/sshship
brew install sshship

# Or install the latest development build from main:
brew install --HEAD tentacle-pro/sshship/sshship
```

## Architecture

- `crates/ssh-config-core`: Lossless CST parser/writer, block-level edits, unified diff, `ssh -G -F` validator, and safe atomic I/O.
- `crates/ssh-agent-core` *(Phase 2)*: Local OpenAI-compatible streaming client, parallel tool-calling loop, and embedded Agent Skills loader.
- `crates/tui-app` *(Phase 3)*: Pure Rust TUI built on `nsh-platform-tui` + `ratatui` + `crossterm`.
- `skills/`: 8 modular Agent Skills distilled from `ssh_config(5)`.
- `docs/`: [PRD](docs/PRD.md), [Architecture](docs/ARCHITECTURE.md), and [Phase 0 Tech Spike](docs/TECH_SPIKE.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
