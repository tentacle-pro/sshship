# Skill: port-forwarding

## Three Classic Forwarding Modes (All Multi-Value)
1. **Local (`LocalForward [bind:]port dest:port`)** — expose remote/internal service locally:
```sshconfig
Host prod-tunnel
  HostName 10.0.1.25
  User deploy
  LocalForward 127.0.0.1:15432 127.0.0.1:5432
  LocalForward 127.0.0.1:16379 redis.internal:6379
```
2. **Remote (`RemoteForward [bind:]port dest:port`)** — expose local service to remote host (`RemoteForward 0 127.0.0.1:3000` allocates a random remote port).
3. **Dynamic SOCKS4/5 (`DynamicForward 127.0.0.1:1080`)** — local SOCKS proxy through remote host.

## High-Value Advanced Patterns
- **Unix Domain Socket Forwarding**: if either side contains `/`, OpenSSH forwards a Unix socket (great for remote Docker/MySQL):
```sshconfig
Host remote-docker
  HostName 10.0.1.20
  LocalForward /tmp/remote-docker.sock /var/run/docker.sock
  StreamLocalBindUnlink yes
```
- **Reverse SOCKS5 Proxy (Air-gapped Server)**: omit the destination on `RemoteForward` to give an isolated server a temporary SOCKS5 proxy back through your laptop, locked down with `PermitRemoteOpen`:
```sshconfig
Host isolated-node
  HostName 10.99.1.12
  RemoteForward 127.0.0.1:10808
  PermitRemoteOpen pypi.org:443 files.pythonhosted.org:443
```
- **Dedicated Background Tunnel Host**: combine `SessionType none` (`-N`), `ForkAfterAuthentication yes` (`-f`), and `ExitOnForwardFailure yes`.

## Pitfalls
- Bind explicitly to `127.0.0.1:<port>` unless LAN exposure (`GatewayPorts yes`) is intentionally needed.
- `LocalForward` takes **two whitespace-separated args** (`<local> <remote>`), NOT CLI `-L` colon syntax!
- `ClearAllForwardings yes` drops inherited forwards on a host.
