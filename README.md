# sshship

English | [简体中文](README.zh-CN.md)

A **local-first**, pure Rust TUI for searching, connecting, and AI-assisted maintenance of `~/.ssh/config` — built on [`nsh-platform-tui`](https://nsh.dev) and tested first on **Ghostty**.

## Highlights

- **Drop-in `sshs`-style Launcher + Inspector**: Fuzzy-search `~/.ssh/config`, press `Enter` to connect via system `ssh` (and return to `sshship` with full conversation state preserved on disconnect, or pass `-e` to exit on disconnect), and preview the raw host block in the right-hand **CONFIG Inspector**.
- **100% Local-First Privacy**: Talks only to local OpenAI-compatible runtimes (LM Studio, `llama-server`, MLX, omlx, Ollama). Refuses non-loopback endpoints by default so private network topologies, bastion IPs, usernames, and key paths never leave your machine.
- **9 Distilled `ssh_config(5)` Agent Skills**: OpenSSH `man ssh_config` (OpenSSH 10.5p1 baseline) distilled into 9 on-demand Markdown skills (`skills/`) embedded at compile time — keeping small local models accurate with minimal token overhead.
- **Lossless Editing & Safety Pipeline**:
  - Byte-for-byte lossless CST parser/writer preserving comments, blank lines, indentation, `Match` blocks, `Include`, and multi-value directives (`IdentityFile`, `LocalForward`, etc.).
  - Every AI change goes through **Unified Diff preview → `ssh -G -F` real OpenSSH validation → explicit confirmation (`Ctrl+Y`) → timestamped `0600` backup + atomic write**.
- **macOS Keychain & New Host Bootstrap**:
  - 3-tier auth priority: **Private Key → macOS Keychain (`security-framework`, `SSH_ASKPASS`) → Interactive Prompt**.
  - Per-host dedicated `ed25519` key generation stored cleanly under `~/.config/sshship/keys/id_ed25519_<alias>` (keeping `~/.ssh/` clutter-free), `ssh-copy-id`, and masked password wizard (`n` / `Ctrl+N` for new host, `e` in `HOSTS` to edit, or AI-prefilled — passwords never enter the AI chat context).
  - Automatic startup permission audit on `~/.ssh/`, `~/.ssh/config`, `~/.config/sshship/**`, and referenced private keys.
- **Ghostty Terminfo Sync**: One-click `[Sync Terminfo]` (`infocmp -x $TERM | ssh ... -- tic -x -`) to eliminate `xterm-ghostty: unknown terminal type` warnings on Ubuntu/Linux hosts.
- **Bilingual TUI (`EN` / `中`)**: Automatically detects `LANG=zh_CN*` for Chinese or defaults to English; toggle anytime via `[EN/中]` in the footer or `Ctrl+L`.

## Installation

### Homebrew (macOS)

```bash
brew tap tentacle-pro/sshship https://github.com/tentacle-pro/sshship
brew trust tentacle-pro/sshship
brew install sshship
```

Or build latest `main`:

```bash
brew install --HEAD tentacle-pro/sshship/sshship
```

### From Source (Cargo)

```bash
cargo install --git https://github.com/tentacle-pro/sshship --bin sshship
```

## Quick Start

```bash
sshship                     # Manage ~/.ssh/config (returns to TUI after ssh exits)
sshship -e                  # Exit sshship after ssh disconnects (sshs-style)
sshship --config /tmp/demo  # Test safely against an isolated config file
```

### Multi-Provider Configuration (`~/.config/sshship/config.toml`)

Created automatically with `0600` permissions on first run, or editable directly inside the TUI via **`Ctrl+P`**:

```toml
default_provider = "lm-studio"
exit_on_disconnect = false

[[providers]]
name = "lm-studio"
base_url = "http://127.0.0.1:1234/v1"
api_key_env = "LM_API_TOKEN"

[[providers]]
name = "llama-cpp"
base_url = "http://127.0.0.1:8080/v1"

[[providers]]
name = "omlx"
base_url = "http://127.0.0.1:8000/v1"
```

## Keyboard Shortcuts

| Key | Action |
| --- | --- |
| `Tab` | Switch focus between `HOSTS` list and `CHAT` input |
| `Esc` | Jump immediately back to `HOSTS` from any pane |
| `j` / `k` / `↑` / `↓` | Select host (in `HOSTS`) |
| `/` | Focus host search filter (in `HOSTS`) |
| `Enter` | Connect to selected host (in `HOSTS`) / Send message (in `CHAT`) |
| `Shift+Enter` | Insert newline in `CHAT` input |
| `Ctrl+G` | Run full OpenSSH syntax & audit check (`ssh -G` + missing keys + `ProxyJump` cycles/missing hops) |
| `Ctrl+Y` / `Ctrl+N` | Confirm or reject pending AI change proposal |
| `Ctrl+N` / `n` (in `HOSTS`) | Open New Host Bootstrap wizard (Keychain + `ed25519` + `ssh-copy-id`, when no proposal is pending) |
| `e` (in `HOSTS`) | Edit selected host & Keychain / key settings (prefilled) |
| `Ctrl+P` | Open local OpenAI-compatible API provider settings |
| `Ctrl+L` | Toggle English / Chinese UI |
| `Ctrl+R` | Reload `~/.ssh/config` from disk |
| `Ctrl+Q` | Quit `sshship` |

## Migration to Another Mac

Copy just these two items to your new machine:
1. `~/.ssh/config`
2. `~/.config/sshship/` (contains `config.toml` and all `sshship`-managed key pairs under `keys/`)

*(If you also have older manually created keys in `~/.ssh/`, copy those as well.)*

Then restore strict OpenSSH permissions on the new machine (`sshship` also audits these on startup):

```bash
chmod 700 ~/.ssh ~/.config/sshship ~/.config/sshship/keys
chmod 600 ~/.ssh/config ~/.config/sshship/config.toml ~/.config/sshship/keys/*
chmod 644 ~/.config/sshship/keys/*.pub
```

> **Note**: Passwords stored in macOS Keychain (`sshship.ssh.password`) stay local unless synced via iCloud Keychain. Hosts already configured with dedicated keys work seamlessly; password-only hosts will simply prompt once on first connect.

## Architecture

- `crates/ssh-config-core`: Lossless CST parser/writer, block-level edits, unified diff, `ssh -G -F` validator, safe atomic I/O, macOS Keychain (`security-framework`), `ed25519` bootstrap, and terminfo sync.
- `crates/ssh-agent-core`: Local-only OpenAI-compatible client, parallel tool-calling loop, and 9 compile-time embedded Agent Skills.
- `crates/tui-app`: Pure Rust 3-pane adaptive TUI (`nsh-platform-tui` + `ratatui` + `crossterm`), ~15 MB stripped release binary.
- `skills/`: 9 modular Agent Skills distilled from `ssh_config(5)`.
- `docs/`: [PRD](docs/PRD.md), [Architecture](docs/ARCHITECTURE.md), [Tech Spike](docs/TECH_SPIKE.md), and [SSH Config Guide](docs/SSH_CONFIG_GUIDE.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
