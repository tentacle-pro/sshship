# Skill: connection-multiplexing

## Keepalive (Prevent Idle Disconnects & Dead Hangs)
Recommended in `Host *` at the bottom of `~/.ssh/config`:
```sshconfig
Host *
  ServerAliveInterval 30
  ServerAliveCountMax 3
  TCPKeepAlive yes
  ConnectTimeout 10
```
- `ServerAliveInterval 30` + `ServerAliveCountMax 3`: encrypted SSH-layer heartbeat; cleanly disconnects after ~90s of dead link instead of hanging forever.
- `ConnectionAttempts 3`: retry once/sec on transient failures (helpful for scripts or rebooting cloud VMs).

## Connection Multiplexing (`ControlMaster`)
Reuse one authenticated SSH connection across `ssh`, `scp`, `rsync`, and `git` for millisecond subsequent opens:
```sshconfig
Host staging-*
  ControlMaster auto
  ControlPath ~/.ssh/sockets/cm-%C
  ControlPersist 10m
```
- **Always use `%C`** (short hash) in `ControlPath` to avoid the macOS 104-byte Unix socket path limit (`ControlPath too long`). Ensure the directory exists with `chmod 700`.
- Disable multiplexing on a specific host with `ControlMaster no` and `ControlPath none`.

## Modern Network & Idle-Channel Controls
- **`AddressFamily inet`**: force IPv4 when broken IPv6 routes cause 30-second connection stalls.
- **`ChannelTimeout`** (OpenSSH 9.2+): auto-close idle channels by type (`session`, `agent-connection`, `direct-tcpip`, `forwarded-tcpip`, `global`):
```sshconfig
Host prod-*
  ChannelTimeout session=30m agent-connection=5m
```
- `Compression no` (default; avoids CRIME-like side-channel risk when forwarding untrusted traffic).
