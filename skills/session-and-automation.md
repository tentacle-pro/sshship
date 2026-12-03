# Skill: session-and-automation

## Auto-Attach `tmux` Without Breaking `scp` / `rsync`
Never put `RemoteCommand tmux ...` directly inside a plain `Host` block — it breaks `scp`, `sftp`, `rsync`, and non-interactive `ssh host "cmd"`.
Instead, gate it with **`Match sessiontype shell`**:
```sshconfig
Host dev-box
  HostName 192.168.10.50
  User dev

Match originalhost dev-box sessiontype shell
  RequestTTY yes
  RemoteCommand tmux new-session -A -s main
```
- `RequestTTY yes` is required when `RemoteCommand` runs an interactive TUI like `tmux` or `htop`.

## Hot-Plug Port Forwards Without Reconnecting (`~C`)
Enable the interactive SSH escape command line on dev hosts:
```sshconfig
Host dev-*
  EnableEscapeCommandline yes
```
Inside a live session, press `<Enter>` then `~C` to get `ssh>` and run `-L 9090:127.0.0.1:9090` (or `-KL 9090` to remove) without dropping the connection.

## Local Hooks (`PermitLocalCommand` + `LocalCommand`)
Run a local command right after connecting (supports all tokens like `%n %h %r %p %f`):
```sshconfig
Host prod-*
  PermitLocalCommand yes
  LocalCommand echo "[$(date '+%F %T')] connected %r@%n (%h:%p)" >> ~/.ssh/audit.log
```

## Non-Interactive Scripts & CI Safety
- `BatchMode yes`: disables all password/passphrase/hostkey prompts so automated scripts fail fast instead of hanging.
- `StdinNull yes` (`-n`): redirects stdin from `/dev/null` so `ssh` inside shell loops doesn't consume loop input.
- `EscapeChar none`: disable `~` escape sequences when piping raw binary streams.
