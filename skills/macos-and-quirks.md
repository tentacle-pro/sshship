# Skill: macos-and-quirks

## macOS Keychain Integration
Apple's bundled OpenSSH supports macOS Keychain via `UseKeychain`:
```sshconfig
Host *
  IgnoreUnknown UseKeychain
  UseKeychain yes
  AddKeysToAgent yes
```
- **Always pair `UseKeychain` with `IgnoreUnknown UseKeychain`** (placed *before* `UseKeychain`) if the config might ever be used with Homebrew OpenSSH or synced to Linux—otherwise non-Apple `ssh` fails with `Bad configuration option: usekeychain`.

## Ghostty & Modern Terminal `TERM` Compatibility
Modern terminals like **Ghostty** set `TERM=xterm-ghostty`. Older remote Linux/Ubuntu servers without Ghostty's terminfo entry warn `Could not set up terminal / Using fallback terminal type 'ansi'`.
- **Preferred fix (preserves full terminal capabilities, no config clutter)**: install Ghostty terminfo into the remote user's `~/.terminfo` (or click `[同步 Terminfo]` in `sshship`):
```bash
infocmp -x xterm-ghostty | ssh <host> -- tic -x -
```
- **Fallback (when remote filesystem/terminfo cannot be modified)**: downgrade `TERM` per-host in `~/.ssh/config`:
```sshconfig
Host legacy-linux
  HostName 10.0.2.15
  SetEnv TERM=xterm-256color
```
- Note: `SetEnv` requires the remote `sshd` to accept `TERM` (standard on almost all Linux servers).

## Locale / Environment Quirks
- `SendEnv LANG LC_*` forwards local locale vars, which can trigger `setlocale: LC_CTYPE: cannot change locale` warnings on minimal Linux servers if the server lacks that locale. Removing or overriding `SetEnv LC_ALL=C.UTF-8` avoids noisy warnings.
