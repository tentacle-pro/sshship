//! Recursive `ProxyJump` chain resolution and cycle detection on parsed `ConfigDocument`.

use serde::{Deserialize, Serialize};

use crate::cst::{Block, ConfigDocument};

const MAX_JUMP_DEPTH: usize = 16;

/// A single hop along the SSH connection path (from first bastion to final target).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JumpHop {
    /// Host alias or literal hostname for this hop.
    pub alias: String,
    /// Raw spec from `ProxyJump` (e.g. `ops@bastion-hk:2222`), or the target alias.
    pub raw_spec: String,
    /// Resolved `user@hostname:port` summary when available.
    pub endpoint: Option<String>,
    /// Whether this hop matched a non-catch-all `Host` block in `~/.ssh/config`.
    pub is_defined: bool,
    /// Whether this hop's alias looks like a literal IP or FQDN rather than a config alias.
    pub is_literal_host: bool,
    /// Whether this hop is the final destination host.
    pub is_target: bool,
    /// Whether this hop triggered a detected `ProxyJump` cycle.
    pub is_cycle_node: bool,
}

/// Resolved connection path for a host alias, ordered from first hop to final target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JumpChain {
    pub target_alias: String,
    /// Ordered hops: `[first_bastion, second_bastion, ..., target]`.
    pub hops: Vec<JumpHop>,
    /// True when at least one `ProxyJump` hop is present.
    pub has_jump: bool,
    /// Effective `ProxyCommand` if configured (and not `none`).
    pub proxy_command: Option<String>,
    /// Human-readable cycle description when a circular `ProxyJump` is detected.
    pub cycle_error: Option<String>,
    /// Jump hop aliases in this chain that are not defined in `~/.ssh/config` (e.g. deleted hosts).
    pub missing_hops: Vec<String>,
}

#[derive(Debug, Default)]
struct ResolvedHostMeta {
    hostname: Option<String>,
    user: Option<String>,
    port: Option<String>,
    proxy_jump: Option<String>,
    proxy_command: Option<String>,
    is_defined: bool,
}

impl ConfigDocument {
    /// Resolve the ordered `ProxyJump` path for `alias`, expanding comma-separated hops
    /// and nested `ProxyJump` chains while detecting cycles.
    pub fn resolve_jump_chain(&self, alias: &str) -> JumpChain {
        let target_meta = self.resolve_host_meta(alias);
        let mut hops = Vec::new();
        let mut cycle_error = None;
        let mut stack = vec![alias.to_string()];

        if let Some(ref pj) = target_meta.proxy_jump {
            self.expand_proxy_jump_list(pj, &mut stack, &mut hops, &mut cycle_error, 0);
        }

        let has_jump = !hops.is_empty();
        let mut missing_hops = Vec::new();
        for hop in &hops {
            if !hop.is_defined && !hop.is_literal_host && !missing_hops.contains(&hop.alias) {
                missing_hops.push(hop.alias.clone());
            }
        }
        hops.push(JumpHop {
            alias: alias.to_string(),
            raw_spec: alias.to_string(),
            endpoint: format_endpoint(
                target_meta.user.as_deref(),
                target_meta.hostname.as_deref(),
                target_meta.port.as_deref(),
            ),
            is_defined: target_meta.is_defined,
            is_literal_host: is_literal_address(alias),
            is_target: true,
            is_cycle_node: false,
        });

        JumpChain {
            target_alias: alias.to_string(),
            hops,
            has_jump,
            proxy_command: target_meta.proxy_command,
            cycle_error,
            missing_hops,
        }
    }

    fn expand_proxy_jump_list(
        &self,
        proxy_jump_value: &str,
        stack: &mut Vec<String>,
        hops: &mut Vec<JumpHop>,
        cycle_error: &mut Option<String>,
        depth: usize,
    ) {
        let cleaned = proxy_jump_value.trim().trim_matches('"').trim_matches('\'');
        if cleaned.is_empty() || cleaned.eq_ignore_ascii_case("none") {
            return;
        }
        if depth >= MAX_JUMP_DEPTH {
            if cycle_error.is_none() {
                *cycle_error = Some(format!(
                    "ProxyJump depth exceeded limit ({MAX_JUMP_DEPTH}): {}",
                    stack.join(" → ")
                ));
            }
            return;
        }

        // OpenSSH `ProxyJump A,B` connects to A first, then B, then target.
        for raw_entry in cleaned.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (spec_user, hop_host, spec_port) = parse_jump_spec(raw_entry);
            if hop_host.is_empty() || hop_host.eq_ignore_ascii_case("none") {
                continue;
            }

            if let Some(pos) = stack.iter().position(|s| s == &hop_host) {
                let mut loop_nodes: Vec<String> = stack[pos..].to_vec();
                loop_nodes.push(hop_host.clone());
                // Display in connection order (upstream -> downstream)
                loop_nodes.reverse();
                let chain_str = loop_nodes.join(" → ");
                if cycle_error.is_none() {
                    *cycle_error = Some(chain_str);
                }
                let meta = self.resolve_host_meta(&hop_host);
                let is_literal = is_literal_address(&hop_host);
                hops.push(JumpHop {
                    alias: hop_host,
                    raw_spec: raw_entry.to_string(),
                    endpoint: format_endpoint(
                        spec_user.as_deref().or(meta.user.as_deref()),
                        meta.hostname.as_deref(),
                        spec_port.as_deref().or(meta.port.as_deref()),
                    ),
                    is_defined: meta.is_defined,
                    is_literal_host: is_literal,
                    is_target: false,
                    is_cycle_node: true,
                });
                continue;
            }

            let meta = self.resolve_host_meta(&hop_host);
            if let Some(ref nested_pj) = meta.proxy_jump {
                stack.push(hop_host.clone());
                self.expand_proxy_jump_list(nested_pj, stack, hops, cycle_error, depth + 1);
                stack.pop();
            }

            let is_literal = is_literal_address(&hop_host);
            hops.push(JumpHop {
                alias: hop_host,
                raw_spec: raw_entry.to_string(),
                endpoint: format_endpoint(
                    spec_user.as_deref().or(meta.user.as_deref()),
                    meta.hostname.as_deref(),
                    spec_port.as_deref().or(meta.port.as_deref()),
                ),
                is_defined: meta.is_defined,
                is_literal_host: is_literal,
                is_target: false,
                is_cycle_node: false,
            });
        }
    }

    /// Resolve first-match-wins static directives for `alias` across `Host` blocks.
    fn resolve_host_meta(&self, alias: &str) -> ResolvedHostMeta {
        let mut meta = ResolvedHostMeta::default();

        for block in &self.blocks {
            if let Block::Host(h) = block
                && host_matches_patterns(alias, &h.patterns)
            {
                if !h.is_catch_all_wildcard() {
                    meta.is_defined = true;
                }
                if meta.hostname.is_none() {
                    meta.hostname = h.first_directive_value("HostName");
                }
                if meta.user.is_none() {
                    meta.user = h.first_directive_value("User");
                }
                if meta.port.is_none() {
                    meta.port = h.first_directive_value("Port");
                }
                if meta.proxy_jump.is_none() {
                    meta.proxy_jump = h.first_directive_value("ProxyJump");
                }
                if meta.proxy_command.is_none() {
                    meta.proxy_command = h
                        .first_directive_value("ProxyCommand")
                        .filter(|v| !v.trim().eq_ignore_ascii_case("none"));
                }
            }
        }

        meta
    }

    /// Collect all `IdentityFile` values explicitly configured in `~/.ssh/config` for `alias`
    /// (excluding OpenSSH's implicit default `~/.ssh/id_*` fallback paths).
    pub fn explicit_identity_files(&self, alias: &str) -> Vec<String> {
        let mut files = Vec::new();
        for block in &self.blocks {
            if let Block::Host(h) = block
                && host_matches_patterns(alias, &h.patterns)
            {
                for val in h.all_directive_values("IdentityFile") {
                    let cleaned = val.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !cleaned.is_empty()
                        && !cleaned.eq_ignore_ascii_case("none")
                        && !files.contains(&cleaned)
                    {
                        files.push(cleaned);
                    }
                }
            }
        }
        files
    }
}

/// Parse an OpenSSH jump destination: `[ssh://][user@]host[:port]` (supports IPv6 `[::1]:2222`).
fn parse_jump_spec(raw: &str) -> (Option<String>, String, Option<String>) {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let without_scheme = trimmed.strip_prefix("ssh://").unwrap_or(trimmed);

    let (user, host_port) = match without_scheme.rsplit_once('@') {
        Some((u, hp)) if !u.is_empty() => (Some(u.to_string()), hp),
        _ => (None, without_scheme),
    };

    if let Some(rest) = host_port.strip_prefix('[') {
        if let Some((ipv6, after)) = rest.split_once(']') {
            let port = after
                .strip_prefix(':')
                .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                .map(ToOwned::to_owned);
            return (user, ipv6.to_string(), port);
        }
    }

    if let Some((h, p)) = host_port.rsplit_once(':')
        && !h.is_empty()
        && !p.is_empty()
        && p.chars().all(|c| c.is_ascii_digit())
    {
        return (user, h.to_string(), Some(p.to_string()));
    }

    (user, host_port.to_string(), None)
}

fn format_endpoint(
    user: Option<&str>,
    hostname: Option<&str>,
    port: Option<&str>,
) -> Option<String> {
    let host = hostname?;
    let mut out = String::new();
    if let Some(u) = user
        && !u.is_empty()
    {
        out.push_str(u);
        out.push('@');
    }
    out.push_str(host);
    if let Some(p) = port
        && !p.is_empty()
        && p != "22"
    {
        out.push(':');
        out.push_str(p);
    }
    Some(out)
}

/// OpenSSH `Host` pattern matching: positive match required, any negated `!pattern` excludes.
pub(crate) fn host_matches_patterns(alias: &str, patterns: &[String]) -> bool {
    let mut matched_positive = false;
    for pat in patterns {
        if let Some(neg) = pat.strip_prefix('!') {
            if wildcard_match(neg, alias) {
                return false;
            }
        } else if wildcard_match(pat, alias) {
            matched_positive = true;
        }
    }
    matched_positive
}

/// Glob wildcard matching (`*` matches 0+ chars, `?` matches 1 char).
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Returns true when `host` looks like a literal IP address or FQDN (e.g. `10.0.0.1`, `::1`, `jump.example.com`)
/// rather than a short `~/.ssh/config` host alias.
fn is_literal_address(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok() || host.contains('.')
}
