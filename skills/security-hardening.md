# Skill: security-hardening

## Host Key Verification
- **`StrictHostKeyChecking accept-new`** (recommended default for dynamic/ephemeral servers): automatically accepts new host keys on first connect, but **still refuses** changed keys (protects against MITM).
- **`StrictHostKeyChecking ask`** (OpenSSH default): prompts interactively on unknown host keys.
- **Avoid `StrictHostKeyChecking no`** and `UserKnownHostsFile /dev/null` except in disposable local lab VMs; always warn the user if requested.
- `HashKnownHosts yes`: hashes hostnames in `~/.ssh/known_hosts` to reduce lateral-movement exposure if the file is leaked.

## Agent Forwarding (`ForwardAgent`)
- **Never** set `ForwardAgent yes` under `Host *`. Any root user on a compromised remote host can use your forwarded agent socket to authenticate as you elsewhere.
- Prefer **`ProxyJump`** over `ForwardAgent yes` for bastion/jump hosts.
- Only enable `ForwardAgent yes` on a specific, fully trusted host when strictly required.

## File Permissions (Critical)
OpenSSH refuses to run (`Bad owner or permissions on ~/.ssh/config`) if `~/.ssh/config` is writable by group or others:
- `~/.ssh/` directory: **`0700`**
- `~/.ssh/config`: **`0600`**
- Private key files (`~/.ssh/id_*`): **`0600`**

## Safe Defaults
- `Compression no` (default; avoids CRIME-like side channels and saves CPU on fast links).
- `CheckHostIP no` is often helpful for cloud hosts whose IPs rotate while DNS stays stable.
