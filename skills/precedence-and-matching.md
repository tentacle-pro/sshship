# Skill: precedence-and-matching

## Core Rule: First-Match-Wins
OpenSSH reads `~/.ssh/config` top to bottom. For every single-value directive (`HostName`, `User`, `Port`, `ProxyJump`, etc.), **the FIRST obtained value wins** and later values are ignored.
- **Always place specific `Host` blocks near the top, and generic catch-all `Host *` at the very bottom.**

## Multi-Value Directives (Accumulate Instead of Overwrite)
`IdentityFile`, `CertificateFile`, `LocalForward`, `RemoteForward`, `DynamicForward`, `SendEnv`, `SetEnv`, `Include`, `CanonicalDomains`, `GlobalKnownHostsFile`, `UserKnownHostsFile`.

## `Host` Pattern Syntax & Negation Trap
- Matches against the host argument given on the `ssh` command line (NOT resolved `HostName`).
- Wildcards: `*`, `?`, `!pattern` (negation). Quote patterns with spaces (`Host "My Server"`).
- **Critical trap**: A negated pattern NEVER produces a positive match on its own!
  - ❌ `Host !host1 !host2` (matches nothing!)
  - ✅ `Host * !host1 !host2`

## `Tag` + `Match` Rule Engine
Use `Tag` to cross-group hosts (e.g. `Tag prod-aws`) and `Match` for dynamic conditions (all support `!` negation):
- `host` (resolved `HostName`), `originalhost`, `user`, `localuser`, `tagged`, `localnetwork` (CIDR), `exec` (shell exit 0), `sessiontype` (`shell`/`exec`/`subsystem`/`none`), `version`, `canonical`, `final`, `all`.
- Example (roaming laptop: direct on corp LAN, jump host outside):
```sshconfig
Match host 10.20.30.* !localnetwork 10.0.0.0/8
  ProxyJump bastion.example.com
```
- Preserve existing `Match` blocks untouched unless asked to modify them.

## Tokens & `${ENV_VAR}`
Common tokens: `%%`, `%C` (short hash), `%d` (home), `%h` (target hostname), `%n` (original host arg), `%p` (port), `%r` (remote user), `%u` (local user), `%j` (ProxyJump).
- `${ENV_VAR}` works in `IdentityFile`, `ControlPath`, `Include`, `SetEnv`, `User`, etc. — **missing env vars cause the directive to fail and be ignored**.
- **Security**: OpenSSH does NOT shell-escape tokens in `ProxyCommand`/`Match exec`/`LocalCommand`; quote carefully.

## Verification Tip
Whenever precedence is unclear, call `inspect_effective_config(alias)` (`ssh -G <alias>`).
