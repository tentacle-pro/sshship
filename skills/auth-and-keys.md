# Skill: auth-and-keys

## Specifying Keys Cleanly
When a host uses a dedicated private key (especially for Git accounts or production servers), **always pair `IdentityFile` with `IdentitiesOnly yes`**:

```sshconfig
Host git-work
  HostName github.com
  User git
  IdentityFile ~/.ssh/id_ed25519_work
  IdentitiesOnly yes
```

### Why `IdentitiesOnly yes` Matters
Without `IdentitiesOnly yes`, `ssh` tries every key loaded in `ssh-agent` first. This causes two common bugs:
1. **Wrong Git account**: GitHub/GitLab authenticates using the first accepted key in the agent instead of the host's `IdentityFile`.
2. **Too many authentication failures**: servers drop the connection after ~5–6 failed key offers.

## Key Directives
- `IdentityFile <path>`: path to private key (e.g. `~/.ssh/id_ed25519_prod`). Multi-value: can appear multiple times and is tried in order.
- `IdentitiesOnly yes|no`: only use keys explicitly configured in `ssh_config` (or `-i`), ignoring other keys in `ssh-agent`.
- `AddKeysToAgent yes|ask|confirm|no|<time>`: automatically add unlocked keys to `ssh-agent` (e.g. `yes` or `4h`).
- `PubkeyAuthentication yes|no`: enable/disable public key auth.
- `PreferredAuthentications publickey,keyboard-interactive,password`: control auth method order.

## Common Pitfalls
- Never store passphrases or raw private key contents in `~/.ssh/config`.
- Point `IdentityFile` to the **private key** path (e.g. `~/.ssh/id_ed25519`), not `.pub` (unless using a hardware/agent-only public key).
