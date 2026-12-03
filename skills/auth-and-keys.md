# Skill: auth-and-keys

## Specifying Keys Cleanly (`IdentitiesOnly yes`)
When a host uses a dedicated key (Git multi-account, production servers, or per-host keys), **always pair `IdentityFile` with `IdentitiesOnly yes`**:
```sshconfig
Host git-work
  HostName github.com
  User git
  IdentityFile ~/.ssh/id_ed25519_work
  IdentitiesOnly yes
```
- Without `IdentitiesOnly yes`, `ssh` offers every key in `ssh-agent` first → causes **wrong Git account** or **`Too many authentication failures`**.
- **Pro tip**: `IdentityFile` can point directly to a **`.pub` public key** when the private key lives in 1Password, Secretive, or YubiKey — paired with `IdentitiesOnly yes`, SSH picks only that exact key from the agent!

## Multi-Agent Isolation (`IdentityAgent`)
- Route specific hosts to different agents (e.g. 1Password vs local key):
```sshconfig
Host github-work
  HostName github.com
  User git
  IdentityAgent "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"
  IdentityFile ~/.ssh/work_github.pub
  IdentitiesOnly yes

Host github-personal
  HostName github.com
  User git
  IdentityAgent none
  IdentityFile ~/.ssh/id_ed25519_personal
  IdentitiesOnly yes
```

## Key Directives & Fast Login
- `AddKeysToAgent yes|ask|confirm|no|<time>`: supports lifetimes like `AddKeysToAgent 4h` or `AddKeysToAgent confirm 1h`.
- `GSSAPIAuthentication no`: disables Kerberos/GSSAPI lookup — **the #1 fix when `ssh` hangs 5–10 seconds before prompting**.
- `CertificateFile <path>`: explicit SSH CA user certificate (multi-value; `<IdentityFile>-cert.pub` is auto-discovered).
- `PreferredAuthentications publickey,keyboard-interactive,password`: control auth order.

## Safety
- Never put passphrases or raw private key contents in `~/.ssh/config`.
