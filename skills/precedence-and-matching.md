# Skill: precedence-and-matching

## Core Rule: First-Match-Wins
OpenSSH reads `~/.ssh/config` top to bottom. For every single-value directive (`HostName`, `User`, `Port`, `ProxyJump`, etc.), **the FIRST obtained value wins** and later values are ignored.

- **Always place specific `Host` blocks near the top, and generic catch-all `Host *` at the very bottom.**
- Putting `Host *` at the top silently overrides defaults for every host below it.

## Multi-Value Directives (Exceptions to First-Match-Wins)
These directives **accumulate** across matching blocks in order of appearance:
`IdentityFile`, `CertificateFile`, `LocalForward`, `RemoteForward`, `DynamicForward`, `SendEnv`, `SetEnv`, `Include`, `GlobalKnownHostsFile`, `UserKnownHostsFile`.

## `Host` Pattern Syntax
- Matches against the host argument given on the `ssh` command line (NOT the resolved `HostName`).
- Wildcards: `*` (zero or more chars), `?` (single char), `!pattern` (negation).
- Multiple patterns are space-separated. Quote patterns containing spaces (`Host "My Server"`).
- Example: `Host *.prod.internal !bastion.prod.internal`

## `Match` Blocks
More expressive than `Host`; evaluates criteria such as `host`, `originalhost`, `user`, `localuser`, `exec`, `canonical`, `final`, `all`.
- Preserve existing `Match` blocks untouched unless the user explicitly asks to edit them.

## Common Tokens
Supported in `HostName`, `ControlPath`, `IdentityFile`, `ProxyCommand`, etc.:
- `%h`: target hostname
- `%n`: original host argument from command line
- `%p`: remote port
- `%r`: remote username
- `%L`: local hostname (short)
- `%%`: literal `%`

## Verification Tip
Whenever precedence is unclear, run `inspect_effective_config(alias)` (`ssh -G <alias>`) to see the exact resolved values.
