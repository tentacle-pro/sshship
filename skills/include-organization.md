# Skill: include-organization

## How `Include` Works in OpenSSH
`Include <pattern ...>` inserts matching files at the exact point where the `Include` directive appears.

## Path Resolution Rules
- Relative paths in `~/.ssh/config` are resolved relative to **`~/.ssh/`** (e.g., `Include config.d/*` reads `~/.ssh/config.d/*`).
- Relative paths in `/etc/ssh/ssh_config` are resolved relative to `/etc/ssh/`.
- Missing files or unmatched globs are silently ignored (not an error).

## Conditional vs Unconditional `Include`
- **Top-level (before any `Host`/`Match`)**: always included unconditionally.
- **Inside a `Host` or `Match` block**: included **only** when that `Host`/`Match` condition matches!
- Any `Host` or `Match` block inside an included file remains scoped to the enclosing condition if included conditionally.

## Best Practices
- Place global `Include config.d/*` at the **top** of `~/.ssh/config` (before `Host *`) so included specific hosts are evaluated before catch-all defaults.
- Included files must also have safe ownership/permissions (`0600` or `0644`, no group/other write).
- In `sshship` MVP, new hosts are written to the main `~/.ssh/config` unless the user explicitly asks otherwise.
