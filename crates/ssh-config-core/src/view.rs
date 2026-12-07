//! Ordered OpenSSH config view with `Include` expansion, Host/Rule classification,
//! forward overlay inspection (first-match-wins), and reverse rule-impact aggregation.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bootstrap::{expand_tilde, to_tilde_path};
use crate::cst::{Block, ConfigDocument, HostBlock, LineItem, MatchBlock};
use crate::edit::is_multi_value_directive;
use crate::jump::{host_matches_patterns, wildcard_match};

const MAX_INCLUDE_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum EntryKind {
    /// Concrete connectable `Host` block.
    Host,
    /// Wildcard `Host` rule block (e.g. `Host *`, `Host *.prod`).
    HostRule,
    /// Conditional `Match` rule block.
    MatchRule,
}

impl EntryKind {
    pub fn is_connectable(self) -> bool {
        matches!(self, EntryKind::Host)
    }

    pub fn is_rule(self) -> bool {
        matches!(self, EntryKind::HostRule | EntryKind::MatchRule)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigEntry {
    pub id: String,
    pub kind: EntryKind,
    pub label: String,
    pub patterns: Vec<String>,
    pub match_criteria: Option<String>,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub proxy_jump: Option<String>,
    pub identity_files: Vec<String>,
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub source_path: PathBuf,
    pub source_label: String,
    pub is_included: bool,
    pub line_number: usize,
    pub raw_block: String,
    pub directives: Vec<(String, String)>,
    pub affected_host_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayDirective {
    pub key: String,
    pub value: String,
    pub shadowed: bool,
    pub multi_value: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MatchedBlockOverlay {
    pub entry_id: String,
    pub kind: EntryKind,
    pub label: String,
    pub source_label: String,
    pub line_number: usize,
    pub is_included: bool,
    pub conditional: bool,
    pub directives: Vec<OverlayDirective>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AffectedHostInfo {
    pub entry_id: String,
    pub alias: String,
    pub source_label: String,
    pub line_number: usize,
    pub overridden_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedConfigView {
    pub root_path: PathBuf,
    pub entries: Vec<ConfigEntry>,
    pub included_files: Vec<PathBuf>,
}

impl ResolvedConfigView {
    /// Load and expand `root_config_path` (including `Include` directives) in exact OpenSSH parse order.
    pub fn load(root_config_path: &Path) -> Self {
        let raw = fs::read_to_string(root_config_path).unwrap_or_default();
        Self::from_content(root_config_path, &raw)
    }

    /// Build an ordered view from an already-read `root_content`, expanding any `Include` files on disk.
    pub fn from_content(root_config_path: &Path, root_content: &str) -> Self {
        let root_dir = root_config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let mut entries = Vec::new();
        let mut included_files = Vec::new();
        let mut visiting = Vec::new();
        let canonical_root = fs::canonicalize(root_config_path)
            .unwrap_or_else(|_| root_config_path.to_path_buf());
        visiting.push(canonical_root);

        expand_document(
            root_config_path,
            root_content,
            &root_dir,
            false,
            0,
            &mut visiting,
            &mut included_files,
            &mut entries,
        );

        let mut view = Self {
            root_path: root_config_path.to_path_buf(),
            entries,
            included_files,
        };
        view.recompute_rule_impact_counts();
        view
    }

    pub fn entry_by_id(&self, id: &str) -> Option<&ConfigEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn entry_by_alias(&self, alias: &str) -> Option<&ConfigEntry> {
        self.entries
            .iter()
            .find(|e| e.kind == EntryKind::Host && e.label == alias)
    }

    /// Compute all blocks (in exact OpenSSH parse order) that match `alias`,
    /// annotating each directive with whether it is active or shadowed by an earlier block.
    pub fn matched_blocks_for_host(&self, alias: &str) -> Vec<MatchedBlockOverlay> {
        let mut matched = Vec::new();
        let mut seen_single_keys: HashSet<String> = HashSet::new();

        for entry in &self.entries {
            let (applies, conditional) = match entry.kind {
                EntryKind::Host | EntryKind::HostRule => {
                    (host_matches_patterns(alias, &entry.patterns), false)
                }
                EntryKind::MatchRule => {
                    match_criteria_relevance(entry.match_criteria.as_deref().unwrap_or(""), alias)
                }
            };
            if !applies {
                continue;
            }

            let mut overlay_dirs = Vec::with_capacity(entry.directives.len());
            for (k, v) in &entry.directives {
                let lower = k.to_ascii_lowercase();
                if lower == "include" {
                    continue;
                }
                let multi = is_multi_value_directive(&lower);
                let shadowed = if multi {
                    false
                } else if seen_single_keys.contains(&lower) {
                    true
                } else {
                    if !conditional {
                        seen_single_keys.insert(lower);
                    }
                    false
                };
                overlay_dirs.push(OverlayDirective {
                    key: k.clone(),
                    value: v.clone(),
                    shadowed,
                    multi_value: multi,
                });
            }

            matched.push(MatchedBlockOverlay {
                entry_id: entry.id.clone(),
                kind: entry.kind,
                label: entry.label.clone(),
                source_label: entry.source_label.clone(),
                line_number: entry.line_number,
                is_included: entry.is_included,
                conditional,
                directives: overlay_dirs,
            });
        }

        matched
    }

    /// Reverse impact aggregation: given a `HostRule` or `MatchRule` entry ID,
    /// return all concrete `Host` entries affected by it and which keys are already overridden earlier.
    pub fn affected_hosts_for_rule(&self, rule_entry_id: &str) -> Vec<AffectedHostInfo> {
        let Some((rule_idx, rule)) = self
            .entries
            .iter()
            .enumerate()
            .find(|(_, e)| e.id == rule_entry_id)
        else {
            return Vec::new();
        };
        if !rule.kind.is_rule() {
            return Vec::new();
        }

        let rule_single_keys: Vec<String> = rule
            .directives
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| {
                let lower = k.to_ascii_lowercase();
                lower != "include" && !is_multi_value_directive(&lower)
            })
            .collect();

        let mut affected = Vec::new();
        for host in self.entries.iter().filter(|e| e.kind == EntryKind::Host) {
            let (matches, _) = match rule.kind {
                EntryKind::HostRule => (host_matches_patterns(&host.label, &rule.patterns), false),
                EntryKind::MatchRule => match_criteria_relevance(
                    rule.match_criteria.as_deref().unwrap_or(""),
                    &host.label,
                ),
                EntryKind::Host => (false, false),
            };
            if !matches {
                continue;
            }

            // Collect single-value keys already set in matching blocks *before* `rule_idx`
            let mut earlier_keys: HashSet<String> = HashSet::new();
            for prior in &self.entries[..rule_idx] {
                let prior_matches = match prior.kind {
                    EntryKind::Host | EntryKind::HostRule => {
                        host_matches_patterns(&host.label, &prior.patterns)
                    }
                    EntryKind::MatchRule => {
                        let (m, cond) = match_criteria_relevance(
                            prior.match_criteria.as_deref().unwrap_or(""),
                            &host.label,
                        );
                        m && !cond
                    }
                };
                if prior_matches {
                    for (k, _) in &prior.directives {
                        let lower = k.to_ascii_lowercase();
                        if !is_multi_value_directive(&lower) {
                            earlier_keys.insert(lower);
                        }
                    }
                }
            }

            let mut overridden_keys = Vec::new();
            for k in &rule_single_keys {
                if earlier_keys.contains(&k.to_ascii_lowercase()) && !overridden_keys.contains(k) {
                    overridden_keys.push(k.clone());
                }
            }

            affected.push(AffectedHostInfo {
                entry_id: host.id.clone(),
                alias: host.label.clone(),
                source_label: host.source_label.clone(),
                line_number: host.line_number,
                overridden_keys,
            });
        }

        affected
    }

    /// Build a compact context string for a pinned Host or Rule entry to inject into AI turns.
    pub fn format_pin_context(&self, entry_id: &str) -> Option<String> {
        let entry = self.entry_by_id(entry_id)?;
        let kind_str = match entry.kind {
            EntryKind::Host => "HOST",
            EntryKind::HostRule => "RULE",
            EntryKind::MatchRule => "MATCH",
        };
        let mut lines = vec![format!(
            "Target: [{kind_str}] {} (source: {}:{}{})",
            entry.label,
            entry.source_label,
            entry.line_number,
            if entry.is_included { ", included" } else { "" }
        )];

        if !entry.tags.is_empty() {
            lines.push(format!("Tags: {}", entry.tags.join(", ")));
        }

        let raw_trimmed = entry.raw_block.trim();
        let clipped_block: String = raw_trimmed.chars().take(600).collect();
        lines.push(format!("Raw block:\n{clipped_block}"));

        if entry.kind == EntryKind::Host {
            let overlays = self.matched_blocks_for_host(&entry.label);
            let inherited: Vec<String> = overlays
                .iter()
                .filter(|b| b.entry_id != entry.id)
                .map(|b| format!("{} ({}:{})", b.label, b.source_label, b.line_number))
                .collect();
            if !inherited.is_empty() {
                lines.push(format!("Also matched by rules: {}", inherited.join(" -> ")));
            }
        } else {
            let affected = self.affected_hosts_for_rule(&entry.id);
            if affected.is_empty() {
                lines.push("Affected concrete hosts: none".to_string());
            } else {
                let names: Vec<String> = affected
                    .iter()
                    .take(12)
                    .map(|a| a.alias.clone())
                    .collect();
                let suffix = if affected.len() > 12 {
                    format!(" (+{} more)", affected.len() - 12)
                } else {
                    String::new()
                };
                lines.push(format!(
                    "Affects {} host(s): {}{suffix}",
                    affected.len(),
                    names.join(", ")
                ));
            }
        }

        Some(lines.join("\n"))
    }

    fn recompute_rule_impact_counts(&mut self) {
        let rule_ids: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.kind.is_rule())
            .map(|e| e.id.clone())
            .collect();
        for rid in rule_ids {
            let count = self.affected_hosts_for_rule(&rid).len();
            if let Some(entry) = self.entries.iter_mut().find(|e| e.id == rid) {
                entry.affected_host_count = count;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand_document(
    file_path: &Path,
    content: &str,
    root_dir: &Path,
    is_included: bool,
    depth: usize,
    visiting: &mut Vec<PathBuf>,
    included_files: &mut Vec<PathBuf>,
    entries: &mut Vec<ConfigEntry>,
) {
    let doc = ConfigDocument::parse(content);
    let source_label = format_source_label(file_path, root_dir, is_included);
    let mut line_no = 1_usize;

    for block in &doc.blocks {
        match block {
            Block::Preamble(items) => {
                for item in items {
                    if let LineItem::Directive(d) = item
                        && d.key.eq_ignore_ascii_case("Include")
                    {
                        expand_include_directive(
                            &d.value,
                            root_dir,
                            depth,
                            visiting,
                            included_files,
                            entries,
                        );
                    }
                    line_no += 1;
                }
            }
            Block::Host(h) => {
                let start_line = line_no;
                let entry = build_host_entry(
                    h,
                    &doc.line_ending,
                    file_path,
                    &source_label,
                    is_included,
                    start_line,
                    entries.len(),
                );
                entries.push(entry);

                // Expand any `Include` directives inside the `Host` block in order
                for item in &h.items {
                    if let LineItem::Directive(d) = item
                        && d.key.eq_ignore_ascii_case("Include")
                    {
                        expand_include_directive(
                            &d.value,
                            root_dir,
                            depth,
                            visiting,
                            included_files,
                            entries,
                        );
                    }
                }
                line_no += 1 + h.items.len();
            }
            Block::Match(m) => {
                let start_line = line_no;
                let entry = build_match_entry(
                    m,
                    &doc.line_ending,
                    file_path,
                    &source_label,
                    is_included,
                    start_line,
                    entries.len(),
                );
                entries.push(entry);

                for item in &m.items {
                    if let LineItem::Directive(d) = item
                        && d.key.eq_ignore_ascii_case("Include")
                    {
                        expand_include_directive(
                            &d.value,
                            root_dir,
                            depth,
                            visiting,
                            included_files,
                            entries,
                        );
                    }
                }
                line_no += 1 + m.items.len();
            }
        }
    }
}

fn expand_include_directive(
    raw_value: &str,
    root_dir: &Path,
    depth: usize,
    visiting: &mut Vec<PathBuf>,
    included_files: &mut Vec<PathBuf>,
    entries: &mut Vec<ConfigEntry>,
) {
    if depth >= MAX_INCLUDE_DEPTH {
        return;
    }
    for token in split_include_patterns(raw_value) {
        let matched_paths = resolve_include_glob(&token, root_dir);
        for path in matched_paths {
            let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if visiting.contains(&canonical) {
                continue;
            }
            let Ok(child_content) = fs::read_to_string(&path) else {
                continue;
            };
            if !included_files.contains(&path) {
                included_files.push(path.clone());
            }
            visiting.push(canonical);
            expand_document(
                &path,
                &child_content,
                root_dir,
                true,
                depth + 1,
                visiting,
                included_files,
                entries,
            );
            visiting.pop();
        }
    }
}

fn build_host_entry(
    h: &HostBlock,
    line_ending: &str,
    source_path: &Path,
    source_label: &str,
    is_included: bool,
    line_number: usize,
    seq: usize,
) -> ConfigEntry {
    let is_rule = h.is_wildcard_only();
    let kind = if is_rule {
        EntryKind::HostRule
    } else {
        EntryKind::Host
    };
    let label = if is_rule {
        format!("Host {}", h.patterns.join(" "))
    } else {
        h.patterns.first().cloned().unwrap_or_default()
    };
    let hostname = h.first_directive_value("HostName");
    let user = h.first_directive_value("User");
    let port = h.first_directive_value("Port");
    let proxy_jump = h.first_directive_value("ProxyJump");
    let identity_files = h.all_directive_values("IdentityFile");
    let note = h.note();
    let directives: Vec<(String, String)> = h
        .items
        .iter()
        .filter_map(|item| match item {
            LineItem::Directive(d) => Some((d.key.clone(), d.value.clone())),
            _ => None,
        })
        .collect();

    let tags = if kind == EntryKind::Host {
        detect_host_tags(&label, hostname.as_deref(), user.as_deref(), h)
    } else {
        Vec::new()
    };

    ConfigEntry {
        id: format!("{source_label}:{line_number}:{seq}:{label}"),
        kind,
        label,
        patterns: h.patterns.clone(),
        match_criteria: None,
        hostname,
        user,
        port,
        proxy_jump,
        identity_files,
        note,
        tags,
        source_path: source_path.to_path_buf(),
        source_label: source_label.to_string(),
        is_included,
        line_number,
        raw_block: h.to_block_string(line_ending),
        directives,
        affected_host_count: 0,
    }
}

fn build_match_entry(
    m: &MatchBlock,
    line_ending: &str,
    source_path: &Path,
    source_label: &str,
    is_included: bool,
    line_number: usize,
    seq: usize,
) -> ConfigEntry {
    let label = format!("Match {}", m.criteria.trim());
    let directives: Vec<(String, String)> = m
        .items
        .iter()
        .filter_map(|item| match item {
            LineItem::Directive(d) => Some((d.key.clone(), d.value.clone())),
            _ => None,
        })
        .collect();
    let mut raw_lines = vec![m.header_raw.as_str()];
    for item in &m.items {
        raw_lines.push(item.raw());
    }
    let raw_block = raw_lines.join(line_ending);

    ConfigEntry {
        id: format!("{source_label}:{line_number}:{seq}:match"),
        kind: EntryKind::MatchRule,
        label,
        patterns: Vec::new(),
        match_criteria: Some(m.criteria.clone()),
        hostname: None,
        user: None,
        port: None,
        proxy_jump: None,
        identity_files: Vec::new(),
        note: None,
        tags: Vec::new(),
        source_path: source_path.to_path_buf(),
        source_label: source_label.to_string(),
        is_included,
        line_number,
        raw_block,
        directives,
        affected_host_count: 0,
    }
}

fn detect_host_tags(
    alias: &str,
    hostname: Option<&str>,
    user: Option<&str>,
    h: &HostBlock,
) -> Vec<String> {
    let mut tags = Vec::new();
    let is_git = user.is_some_and(|u| u.eq_ignore_ascii_case("git"))
        || hostname.is_some_and(|hn| {
            let l = hn.to_ascii_lowercase();
            l.contains("github.com")
                || l.contains("gitlab.com")
                || l.contains("bitbucket.org")
                || l.contains("gitee.com")
        })
        || {
            let l = alias.to_ascii_lowercase();
            l == "github" || l.starts_with("github-") || l == "gitlab" || l.starts_with("gitlab-")
        };
    if is_git {
        tags.push("git".to_string());
    }

    let is_tunnel = h
        .first_directive_value("SessionType")
        .is_some_and(|v| v.eq_ignore_ascii_case("none"))
        || ((!h.all_directive_values("LocalForward").is_empty()
            || !h.all_directive_values("DynamicForward").is_empty()
            || !h.all_directive_values("RemoteForward").is_empty())
            && (h
                .first_directive_value("RequestTTY")
                .is_some_and(|v| v.eq_ignore_ascii_case("no"))
                || h.first_directive_value("ForkAfterAssignment")
                    .is_some_and(|v| v.eq_ignore_ascii_case("yes"))));
    if is_tunnel {
        tags.push("tunnel".to_string());
    }
    tags
}

/// Evaluate whether a `Match <criteria>` block is statically relevant to `alias`.
/// Returns `(relevant, is_conditional)` where `is_conditional` is true when runtime predicates
/// (`exec`, `localnetwork`, `sessiontype`, `tagged`, etc.) are also involved.
fn match_criteria_relevance(criteria: &str, alias: &str) -> (bool, bool) {
    let tokens: Vec<&str> = criteria.split_whitespace().collect();
    if tokens.is_empty() {
        return (false, true);
    }
    if tokens.len() == 1 && tokens[0].eq_ignore_ascii_case("all") {
        return (true, false);
    }

    let mut has_host_filter = false;
    let mut host_matched = true;
    let mut has_runtime_cond = false;
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        let lower = tok.to_ascii_lowercase();
        let (negated, key) = if let Some(rest) = lower.strip_prefix('!') {
            (true, rest)
        } else {
            (false, lower.as_str())
        };
        match key {
            "all" | "canonical" | "final" => {
                i += 1;
            }
            "host" | "originalhost" => {
                has_host_filter = true;
                if let Some(arg) = tokens.get(i + 1) {
                    let pats: Vec<String> = arg
                        .trim_matches('"')
                        .trim_matches('\'')
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect();
                    let matched = host_matches_patterns(alias, &pats);
                    if (negated && matched) || (!negated && !matched) {
                        host_matched = false;
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            "exec" | "localnetwork" | "sessiontype" | "tagged" | "user" | "localuser" => {
                has_runtime_cond = true;
                i += 2;
            }
            _ => {
                has_runtime_cond = true;
                i += 1;
            }
        }
    }

    if has_host_filter {
        (host_matched, has_runtime_cond)
    } else {
        (true, true)
    }
}

fn format_source_label(file_path: &Path, root_dir: &Path, is_included: bool) -> String {
    if !is_included {
        return file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config")
            .to_string();
    }
    if let Ok(rel) = file_path.strip_prefix(root_dir) {
        return rel.display().to_string();
    }
    to_tilde_path(file_path)
}

fn split_include_patterns(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn resolve_include_glob(pattern: &str, root_dir: &Path) -> Vec<PathBuf> {
    let expanded = if pattern.starts_with("~/") {
        expand_tilde(pattern)
    } else {
        let p = Path::new(pattern);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root_dir.join(p)
        }
    };

    let raw_str = expanded.to_string_lossy();
    if !raw_str.contains('*') && !raw_str.contains('?') {
        return if expanded.is_file() {
            vec![expanded]
        } else {
            Vec::new()
        };
    }

    // Split into static base directory + remaining glob path segments
    let mut base = PathBuf::new();
    let mut segments: Vec<String> = Vec::new();
    let mut hit_glob = false;
    for comp in expanded.components() {
        let seg = comp.as_os_str().to_string_lossy();
        if !hit_glob && !seg.contains('*') && !seg.contains('?') {
            base.push(comp);
        } else {
            hit_glob = true;
            segments.push(seg.into_owned());
        }
    }

    let mut results = Vec::new();
    collect_glob_matches(&base, &segments, &mut results);
    results.sort();
    results
}

fn collect_glob_matches(dir: &Path, segments: &[String], out: &mut Vec<PathBuf>) {
    let Some((first, rest)) = segments.split_first() else {
        if dir.is_file() {
            out.push(dir.to_path_buf());
        }
        return;
    };

    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = read_dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| !name.starts_with('.') && wildcard_match(first, name))
        })
        .collect();
    children.sort();

    for child in children {
        if rest.is_empty() {
            if child.is_file() {
                out.push(child);
            }
        } else if child.is_dir() {
            collect_glob_matches(&child, rest, out);
        }
    }
}
