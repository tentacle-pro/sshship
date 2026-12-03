# Skill: security-hardening

## Host Key Verification & `HostKeyAlias`
- **`StrictHostKeyChecking accept-new`** (recommended default): auto-accepts first-time keys, still blocks changed keys (MITM protection). Avoid `no` except on disposable local VMs.
- **`HostKeyAlias <unique-name>`**: fixes `known_hosts` collisions when multiple containers/forwards share `127.0.0.1` or the same IP on different ports!
- `HashKnownHosts yes`: hashes hostnames in `known_hosts` to hide topology if leaked.
- `UpdateHostKeys yes` (default): smoothly tracks server host-key rotations.
- `CheckHostIP no`: avoids false alarms on cloud elastic/rotating IPs.
- `KnownHostsCommand`: dynamically fetch trusted host keys from AWS/Vault/CMDB.

## Agent Forwarding (`ForwardAgent`)
- **Never** set `ForwardAgent yes` in `Host *`. Prefer `ProxyJump` for jump hosts.
- If forwarding is strictly required on a trusted host, OpenSSH also allows pointing to a **restricted agent socket path**: `ForwardAgent ~/.ssh/restricted-agent.sock`.

## Legacy Device Quarantine (`+algo` Syntax)
Never weaken global `Host *` crypto for one old switch/server. Isolate it in its own `Host` block using `+` (appends to secure defaults without dropping modern algorithms):
```sshconfig
Host legacy-switch-01
  HostName 192.168.100.1
  User admin
  KexAlgorithms +diffie-hellman-group14-sha1
  HostKeyAlgorithms +ssh-rsa
  PubkeyAcceptedAlgorithms +ssh-rsa
  WarnWeakCrypto no-pq-kex
```

## Production Guardrail (`RefuseConnection`, OpenSSH 10.x)
Block accidental logins to retired or high-risk production hosts (can combine with `Match !tagged` to require `ssh -P prod-confirm prod-db`):
```sshconfig
Match originalhost prod-db !tagged prod-confirm
  RefuseConnection "Protected prod DB! Re-run with: ssh -P prod-confirm prod-db"
```

## Critical File Permissions
- `~/.ssh/`: **`0700`** | `~/.ssh/config`: **`0600`** | private keys: **`0600`**.
