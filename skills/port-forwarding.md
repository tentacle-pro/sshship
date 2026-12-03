# Skill: port-forwarding

## Three Forwarding Modes
All three forwarding directives are **multi-value** (multiple lines in the same `Host` block accumulate).

### 1. Local Port Forward (`LocalForward`)
Expose a remote/internal service on your local machine:
`LocalForward [bind_address:]port host:hostport`
```sshconfig
Host prod-tunnel
  HostName 10.0.1.25
  User deploy
  LocalForward 127.0.0.1:15432 127.0.0.1:5432
  LocalForward 127.0.0.1:16379 redis.internal:6379
```

### 2. Remote Port Forward (`RemoteForward`)
Expose a local service on the remote server:
`RemoteForward [bind_address:]port host:hostport`
```sshconfig
Host dev-box
  HostName 203.0.113.50
  RemoteForward 8080 127.0.0.1:3000
```

### 3. Dynamic SOCKS5 Proxy (`DynamicForward`)
Start a local SOCKS4/5 proxy through the SSH host:
`DynamicForward [bind_address:]port`
```sshconfig
Host socks-hk
  HostName 203.0.113.10
  DynamicForward 127.0.0.1:1080
```

## Useful Companion Directives
- `ExitOnForwardFailure yes`: abort `ssh` if a requested port is already in use (recommended for tunnel-dedicated hosts).
- `GatewayPorts no|yes|clientspecified`: controls whether remote hosts can connect to forwarded ports (keep `no` by default for security).
- `ClearAllForwardings yes`: ignore all `LocalForward`/`RemoteForward`/`DynamicForward` from config (useful for disabling inherited forwards).

## Pitfalls
- Bind explicitly to `127.0.0.1:<port>` unless external LAN access is intentionally required.
- Remember: `LocalForward` takes **two arguments separated by whitespace** (`<local> <remote>`), NOT a single colon-joined string like `-L 8080:localhost:80` on the CLI!
