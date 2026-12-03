# Skill: connection-multiplexing

## Keepalive (Prevent Idle Disconnects & Dead Hangs)
Recommended for almost all remote hosts or inside `Host *` at the bottom:
```sshconfig
Host *
  ServerAliveInterval 60
  ServerAliveCountMax 3
  TCPKeepAlive yes
```
- `ServerAliveInterval 60`: send an encrypted keepalive packet every 60s when idle.
- `ServerAliveCountMax 3`: disconnect cleanly after 3 missed responses (~3 minutes) instead of hanging forever.
- `ConnectTimeout 10`: fail fast (in seconds) if TCP handshake stalls.

## SSH Connection Multiplexing (`ControlMaster`)
Reuse one authenticated TCP/SSH session across multiple `ssh`, `scp`, `sftp`, `rsync`, or `git` commands for instant subsequent connections:
```sshconfig
Host staging-*
  ControlMaster auto
  ControlPath ~/.ssh/cm-%C
  ControlPersist 10m
```
- `ControlMaster auto`: create a master socket if none exists, otherwise reuse it.
- `ControlPath ~/.ssh/cm-%C`: `%C` is a short SHA1 hash of `%l%h%p%r`, preventing Unix domain socket path length limits (macOS limit is 104 bytes!).
- `ControlPersist 10m`: keep the background master connection alive for 10 minutes after the last client exits (`yes` keeps it indefinitely; `no` closes with the first client).

## Pitfalls
- **Never** use a long `ControlPath` like `~/.ssh/controlmasters/%r@%h:%p` on macOS—long hostnames exceed the 104-byte Unix socket path limit and fail with `ControlPath too long`. Always prefer `~/.ssh/cm-%C` (or `/tmp/ssh-%C`).
- Ensure the directory containing `ControlPath` exists and is `0700` (e.g. `~/.ssh`).
- To disable multiplexing on a specific host: `ControlMaster no` and `ControlPath none`.
