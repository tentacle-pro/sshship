# Skill: jump-and-proxy

## Prefer `ProxyJump` Over `ProxyCommand`
Modern OpenSSH (7.3+) natively supports `ProxyJump`, which is simpler, safer, and easier to chain than `ProxyCommand`.

### Single Jump Host
```sshconfig
Host bastion-hk
  HostName 203.0.113.10
  User ops
  Port 2222
  IdentityFile ~/.ssh/id_ed25519_bastion

Host prod-db
  HostName 10.0.1.25
  User deploy
  ProxyJump bastion-hk
  IdentityFile ~/.ssh/id_ed25519_prod
  IdentitiesOnly yes
```

### Multi-Hop Jump Chain
Comma-separated hops in traversal order:
```sshconfig
Host deep-internal
  HostName 10.99.0.5
  User admin
  ProxyJump bastion-hk,jump-vpc
```

### Disabling an Inherited `ProxyJump`
To override a wildcard `ProxyJump` for a specific host:
`ProxyJump none`

## When to Use `ProxyCommand`
Only use `ProxyCommand` when `ProxyJump` cannot express the transport:
- HTTP/SOCKS proxy via `nc` / `ncat` / `socat`
- Cloud CLI tunnels (e.g. AWS SSM `aws ssm start-session`, Cloudflare `cloudflared access ssh`)
- Standard TCP forwarding fallback: `ProxyCommand ssh -W %h:%p bastion-hk`

## Rules & Pitfalls
- `ProxyJump` and `ProxyCommand` are mutually exclusive in intent; if both are set, `ProxyJump` is ignored when `ProxyCommand` is also specified in some setups—prefer setting only `ProxyJump`.
- Always check with `get_host_block` whether the referenced jump host alias already exists in `~/.ssh/config`.
- Avoid `ForwardAgent yes` on jump hosts when `ProxyJump` is used: `ProxyJump` tunnels end-to-end from your local machine, so the bastion never needs your agent!
