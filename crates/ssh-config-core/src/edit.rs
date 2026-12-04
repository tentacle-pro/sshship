//! Safe block-level editing operations and static configuration audits.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bootstrap::expand_tilde;
use crate::cst::{
    Block, ConfigDocument, DirectiveLine, HostBlock, LineItem, NOTE_COMMENT_PREFIX,
    truncate_host_note,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectiveSpec {
    pub key: String,
    pub value: String,
}

impl DirectiveSpec {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditWarning {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Error)]
pub enum EditError {
    #[error("host alias `{0}` cannot be empty or contain newlines")]
    InvalidAlias(String),
    #[error("host `{0}` not found")]
    HostNotFound(String),
    #[error("host `{0}` is part of a multi-pattern Host block ({1}); refusing implicit delete")]
    MultiPatternHost(String, String),
    #[error("host alias `{0}` already exists in config")]
    DuplicateAlias(String),
}

/// OpenSSH directives that accumulate multiple values instead of first-match-wins overwrite.
pub fn is_multi_value_directive(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "identityfile"
            | "certificatefile"
            | "localforward"
            | "remoteforward"
            | "dynamicforward"
            | "sendenv"
            | "setenv"
            | "include"
            | "globalknownhostsfile"
            | "userknownhostsfile"
    )
}

impl ConfigDocument {
    /// Insert a new `Host <alias>` block or update an existing single-pattern `Host <alias>` block.
    ///
    /// - Preserves existing comments, blank lines, indentation, and directive order.
    /// - Respects OpenSSH first-match-wins: new blocks are inserted *before* any catch-all `Host *` block.
    /// - Handles multi-value directives (e.g. `IdentityFile`, `LocalForward`) without overwriting existing ones.
    pub fn upsert_host(
        &mut self,
        alias: &str,
        directives: &[DirectiveSpec],
    ) -> Result<(), EditError> {
        validate_alias(alias)?;

        if let Some(block) = self.find_exact_host_mut(alias) {
            apply_directives_to_block(block, directives);
            return Ok(());
        }

        let header_raw = if alias.contains(char::is_whitespace) {
            format!("Host \"{alias}\"")
        } else {
            format!("Host {alias}")
        };

        let mut items: Vec<LineItem> = directives
            .iter()
            .map(|d| LineItem::Directive(DirectiveLine::new("  ", &d.key, &d.value)))
            .collect();

        // Find insertion index: before the first catch-all `Host *` block, if any.
        let insert_idx = self
            .blocks
            .iter()
            .position(|b| matches!(b, Block::Host(h) if h.is_catch_all_wildcard()))
            .unwrap_or(self.blocks.len());

        // Ensure clean blank-line separation around the inserted block.
        if insert_idx > 0 && !ends_with_blank(&self.blocks[insert_idx - 1]) {
            push_blank_to_block(&mut self.blocks[insert_idx - 1]);
        }
        if insert_idx < self.blocks.len() {
            items.push(LineItem::Blank(String::new()));
        }

        self.blocks.insert(
            insert_idx,
            Block::Host(HostBlock {
                header_raw,
                patterns: vec![alias.to_string()],
                items,
            }),
        );
        self.trailing_newline = true;
        Ok(())
    }

    /// Return true if any `Host` block defines `alias` as one of its patterns.
    pub fn has_host_alias(&self, alias: &str) -> bool {
        let target = alias.trim();
        !target.is_empty()
            && self.blocks.iter().any(|b| match b {
                Block::Host(h) => h.patterns.iter().any(|p| p == target),
                _ => false,
            })
    }

    /// Rename a single-pattern `Host <old_alias>` block in-place to `new_alias`.
    /// Rejects duplicate aliases and multi-pattern `Host` blocks.
    pub fn rename_host(&mut self, old_alias: &str, new_alias: &str) -> Result<(), EditError> {
        validate_alias(old_alias)?;
        validate_alias(new_alias)?;
        if old_alias == new_alias {
            return Ok(());
        }
        if self.has_host_alias(new_alias) {
            return Err(EditError::DuplicateAlias(new_alias.to_string()));
        }

        for block in &mut self.blocks {
            if let Block::Host(h) = block
                && h.patterns.iter().any(|p| p == old_alias)
            {
                if h.patterns.len() > 1 {
                    return Err(EditError::MultiPatternHost(
                        old_alias.to_string(),
                        h.patterns.join(" "),
                    ));
                }
                h.header_raw = if new_alias.contains(char::is_whitespace) {
                    format!("Host \"{new_alias}\"")
                } else {
                    format!("Host {new_alias}")
                };
                h.patterns = vec![new_alias.to_string()];
                return Ok(());
            }
        }

        Err(EditError::HostNotFound(old_alias.to_string()))
    }

    /// Replace an `IdentityFile` directive in `alias` whose expanded path matches `old_path`.
    /// Returns `true` if a matching directive was updated.
    pub fn replace_identity_file(
        &mut self,
        alias: &str,
        old_path: &Path,
        new_value: &str,
    ) -> Result<bool, EditError> {
        validate_alias(alias)?;
        let block = self
            .find_exact_host_mut(alias)
            .ok_or_else(|| EditError::HostNotFound(alias.to_string()))?;

        let mut updated = false;
        for item in &mut block.items {
            if let LineItem::Directive(d) = item
                && d.key.eq_ignore_ascii_case("IdentityFile")
            {
                let cleaned = d.value.trim().trim_matches('"').trim_matches('\'');
                if expand_tilde(cleaned) == old_path {
                    d.set_value(new_value);
                    updated = true;
                }
            }
        }
        Ok(updated)
    }

    /// Return aliases of other `Host` blocks (excluding `exclude_alias`) whose explicit `IdentityFile`
    /// resolves to `target_path`.
    pub fn hosts_referencing_identity(
        &self,
        target_path: &Path,
        exclude_alias: &str,
    ) -> Vec<String> {
        let mut refs = Vec::new();
        for block in &self.blocks {
            if let Block::Host(h) = block {
                if h.patterns.iter().any(|p| p == exclude_alias) {
                    continue;
                }
                let matches = h.all_directive_values("IdentityFile").into_iter().any(|v| {
                    let cleaned = v.trim().trim_matches('"').trim_matches('\'');
                    !cleaned.is_empty() && expand_tilde(cleaned) == target_path
                });
                if matches && let Some(primary) = h.patterns.first() {
                    refs.push(primary.clone());
                }
            }
        }
        refs
    }

    /// Return aliases of other `Host` blocks (excluding `exclude_alias`) whose `ProxyJump`
    /// references `target_alias`.
    pub fn hosts_referencing_proxy_jump(
        &self,
        target_alias: &str,
        exclude_alias: &str,
    ) -> Vec<String> {
        let mut refs = Vec::new();
        for block in &self.blocks {
            if let Block::Host(h) = block {
                if h.patterns.iter().any(|p| p == exclude_alias) {
                    continue;
                }
                let matches = h
                    .first_directive_value("ProxyJump")
                    .is_some_and(|pj| {
                        pj.split(',').any(|hop| {
                            let cleaned = hop.trim().trim_matches('"').trim_matches('\'');
                            let without_scheme =
                                cleaned.strip_prefix("ssh://").unwrap_or(cleaned);
                            let host_port = without_scheme
                                .rsplit_once('@')
                                .map(|(_, hp)| hp)
                                .unwrap_or(without_scheme);
                            let host_only = host_port
                                .rsplit_once(':')
                                .filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit()))
                                .map(|(h, _)| h)
                                .unwrap_or(host_port);
                            host_only == target_alias
                        })
                    });
                if matches && let Some(primary) = h.patterns.first() {
                    refs.push(primary.clone());
                }
            }
        }
        refs
    }

    /// Set or clear the `# sshship:note ...` comment on an exact single-pattern `Host <alias>` block.
    /// Notes are sanitized and truncated to at most `MAX_HOST_NOTE_CHARS` (50) characters.
    pub fn set_host_note(&mut self, alias: &str, note: Option<&str>) -> Result<(), EditError> {
        validate_alias(alias)?;
        let block = self
            .find_exact_host_mut(alias)
            .ok_or_else(|| EditError::HostNotFound(alias.to_string()))?;

        let indent = block.detected_indent();
        block.items.retain(|item| match item {
            LineItem::Comment(raw) => {
                let t = raw.trim();
                !t.starts_with("# sshship:note") && !t.starts_with("#sshship:note")
            }
            _ => true,
        });

        if let Some(raw_note) = note {
            let clean = truncate_host_note(raw_note);
            if !clean.is_empty() {
                block.items.insert(
                    0,
                    LineItem::Comment(format!("{indent}{NOTE_COMMENT_PREFIX}{clean}")),
                );
            }
        }
        Ok(())
    }

    /// Update and/or remove specific directives on an existing `Host <alias>` block.
    pub fn update_directives(
        &mut self,
        alias: &str,
        set: &[DirectiveSpec],
        remove_keys: &[String],
    ) -> Result<(), EditError> {
        validate_alias(alias)?;
        let block = self
            .find_exact_host_mut(alias)
            .ok_or_else(|| EditError::HostNotFound(alias.to_string()))?;

        if !remove_keys.is_empty() {
            block.items.retain(|item| match item {
                LineItem::Directive(d) => !remove_keys
                    .iter()
                    .any(|rk| d.key.eq_ignore_ascii_case(rk)),
                _ => true,
            });
        }

        apply_directives_to_block(block, set);
        Ok(())
    }

    /// Delete an exact single-pattern `Host <alias>` block.
    pub fn delete_host(&mut self, alias: &str) -> Result<(), EditError> {
        validate_alias(alias)?;

        if let Some(pos) = self
            .blocks
            .iter()
            .position(|b| matches!(b, Block::Host(h) if h.patterns.len() == 1 && h.patterns[0] == alias))
        {
            self.blocks.remove(pos);
            return Ok(());
        }

        // Check if alias exists inside a multi-pattern block and return a clear error
        if let Some(Block::Host(h)) = self
            .blocks
            .iter()
            .find(|b| matches!(b, Block::Host(h) if h.patterns.iter().any(|p| p == alias)))
        {
            return Err(EditError::MultiPatternHost(
                alias.to_string(),
                h.patterns.join(" "),
            ));
        }

        Err(EditError::HostNotFound(alias.to_string()))
    }

    /// Run static best-practice and security checks on the parsed config.
    pub fn audit_warnings(&self) -> Vec<AuditWarning> {
        self.audit_warnings_with_pending_keys(&[])
    }

    /// Run static best-practice, security, and `IdentityFile` disk existence checks.
    /// Paths listed in `pending_key_paths` (e.g. keys queued for import in the same proposal)
    /// are treated as satisfied and will not trigger `MISSING_IDENTITY_FILE`.
    pub fn audit_warnings_with_pending_keys(
        &self,
        pending_key_paths: &[PathBuf],
    ) -> Vec<AuditWarning> {
        let mut warnings = Vec::new();
        let mut seen_catch_all = false;

        for block in &self.blocks {
            if let Block::Host(h) = block {
                if seen_catch_all && !h.is_catch_all_wildcard() {
                    warnings.push(AuditWarning {
                        code: "HOST_WILDCARD_PRECEDENCE".to_string(),
                        message: format!(
                            "`Host *` appears before `Host {}`; due to OpenSSH first-match-wins, settings in `Host *` will override later blocks.",
                            h.patterns.join(" ")
                        ),
                    });
                }
                if h.is_catch_all_wildcard() {
                    seen_catch_all = true;
                    if h.first_directive_value("ForwardAgent")
                        .is_some_and(|v| v.eq_ignore_ascii_case("yes"))
                    {
                        warnings.push(AuditWarning {
                            code: "GLOBAL_FORWARD_AGENT".to_string(),
                            message: "`ForwardAgent yes` is enabled under `Host *`; this exposes your SSH agent to every host you connect to.".to_string(),
                        });
                    }
                }
                if h.first_directive_value("StrictHostKeyChecking")
                    .is_some_and(|v| v.eq_ignore_ascii_case("no"))
                {
                    warnings.push(AuditWarning {
                        code: "STRICT_HOST_KEY_DISABLED".to_string(),
                        message: format!(
                            "`StrictHostKeyChecking no` in `Host {}` disables MITM protection; prefer `accept-new`.",
                            h.patterns.join(" ")
                        ),
                    });
                }

                // Check that referenced IdentityFile paths exist on disk (or are pending import)
                for item in &h.items {
                    if let LineItem::Directive(d) = item
                        && d.key.eq_ignore_ascii_case("IdentityFile")
                    {
                        let raw = d.value.trim().trim_matches('"').trim_matches('\'');
                        if raw.is_empty()
                            || raw.eq_ignore_ascii_case("none")
                            || raw.contains('%')
                            || raw.contains("${")
                        {
                            continue;
                        }
                        let expanded = expand_tilde(raw);
                        let is_pending = pending_key_paths.iter().any(|p| p == &expanded);
                        if !is_pending && !expanded.is_file() {
                            warnings.push(AuditWarning {
                                code: "MISSING_IDENTITY_FILE".to_string(),
                                message: format!(
                                    "`IdentityFile {raw}` in `Host {}` does not exist on disk.",
                                    h.patterns.join(" ")
                                ),
                            });
                        }
                    }
                }

                // Check for circular ProxyJump chains and missing ProxyJump targets on concrete host blocks
                if !h.is_catch_all_wildcard()
                    && let Some(primary) = h.patterns.first()
                    && !primary.contains('*')
                    && !primary.contains('?')
                    && !primary.starts_with('!')
                {
                    let chain = self.resolve_jump_chain(primary);
                    if let Some(cycle) = chain.cycle_error {
                        warnings.push(AuditWarning {
                            code: "PROXY_JUMP_CYCLE".to_string(),
                            message: format!(
                                "Circular `ProxyJump` detected for `Host {primary}`: {cycle}."
                            ),
                        });
                    }
                    for missing in chain.missing_hops {
                        warnings.push(AuditWarning {
                            code: "MISSING_PROXY_JUMP_HOST".to_string(),
                            message: format!(
                                "`ProxyJump` hop `{missing}` referenced by `Host {primary}` is not defined in config (may have been deleted)."
                            ),
                        });
                    }
                }
            }
        }

        warnings
    }

    fn find_exact_host_mut(&mut self, alias: &str) -> Option<&mut HostBlock> {
        self.blocks.iter_mut().find_map(|b| match b {
            Block::Host(h) if h.patterns.len() == 1 && h.patterns[0] == alias => Some(h),
            _ => None,
        })
    }
}

fn validate_alias(alias: &str) -> Result<(), EditError> {
    if alias.trim().is_empty() || alias.contains('\n') || alias.contains('\r') {
        return Err(EditError::InvalidAlias(alias.to_string()));
    }
    Ok(())
}

fn apply_directives_to_block(block: &mut HostBlock, directives: &[DirectiveSpec]) {
    let indent = block.detected_indent();

    for spec in directives {
        if is_multi_value_directive(&spec.key) {
            let already_exists = block.items.iter().any(|item| match item {
                LineItem::Directive(d) => {
                    d.key.eq_ignore_ascii_case(&spec.key) && d.value == spec.value
                }
                _ => false,
            });
            if !already_exists {
                insert_before_trailing_blanks(
                    &mut block.items,
                    LineItem::Directive(DirectiveLine::new(indent.clone(), &spec.key, &spec.value)),
                );
            }
        } else if let Some(LineItem::Directive(existing)) = block.items.iter_mut().find(|item| {
            matches!(item, LineItem::Directive(d) if d.key.eq_ignore_ascii_case(&spec.key))
        }) {
            existing.set_value(&spec.value);
        } else {
            insert_before_trailing_blanks(
                &mut block.items,
                LineItem::Directive(DirectiveLine::new(indent.clone(), &spec.key, &spec.value)),
            );
        }
    }
}

fn insert_before_trailing_blanks(items: &mut Vec<LineItem>, new_item: LineItem) {
    let mut pos = items.len();
    while pos > 0 && matches!(items[pos - 1], LineItem::Blank(_)) {
        pos -= 1;
    }
    items.insert(pos, new_item);
}

fn ends_with_blank(block: &Block) -> bool {
    let items = match block {
        Block::Preamble(i) => i,
        Block::Host(h) => &h.items,
        Block::Match(m) => &m.items,
    };
    matches!(items.last(), Some(LineItem::Blank(_)))
}

fn push_blank_to_block(block: &mut Block) {
    let items = match block {
        Block::Preamble(i) => i,
        Block::Host(h) => &mut h.items,
        Block::Match(m) => &mut m.items,
    };
    items.push(LineItem::Blank(String::new()));
}
