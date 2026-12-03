//! Lossless Concrete Syntax Tree (CST) parser and serializer for OpenSSH `ssh_config`.
//!
//! Invariant: `ConfigDocument::parse(src).to_config_string() == src` for every input.

use serde::{Deserialize, Serialize};

/// A parsed `~/.ssh/config` file preserving exact formatting, comments, blank lines,
/// directive order, `Match` blocks, and line endings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigDocument {
    pub blocks: Vec<Block>,
    pub line_ending: String,
    pub trailing_newline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Preamble(Vec<LineItem>),
    Host(HostBlock),
    Match(MatchBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBlock {
    pub header_raw: String,
    pub patterns: Vec<String>,
    pub items: Vec<LineItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchBlock {
    pub header_raw: String,
    pub criteria: String,
    pub items: Vec<LineItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineItem {
    Directive(DirectiveLine),
    Comment(String),
    Blank(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveLine {
    /// Original raw line (without line ending). Used verbatim when unmodified.
    pub raw: String,
    pub indent: String,
    pub key: String,
    pub separator: String,
    pub value: String,
    pub inline_comment: Option<String>,
}

/// Prefix for `sshship`-managed host note comments inside a `Host` block.
pub const NOTE_COMMENT_PREFIX: &str = "# sshship:note ";
/// Maximum number of Unicode characters allowed in a host note.
pub const MAX_HOST_NOTE_CHARS: usize = 50;

/// Normalize and truncate a host note to at most `MAX_HOST_NOTE_CHARS` characters,
/// stripping newlines/tabs.
pub fn truncate_host_note(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    single_line
        .trim()
        .chars()
        .take(MAX_HOST_NOTE_CHARS)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostSummary {
    pub alias: String,
    pub patterns: Vec<String>,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub proxy_jump: Option<String>,
    pub identity_files: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub is_wildcard: bool,
    pub line_number: usize,
}

impl DirectiveLine {
    /// Create a freshly formatted directive line (default 2-space indent).
    pub fn new(indent: impl Into<String>, key: impl Into<String>, value: impl Into<String>) -> Self {
        let indent = indent.into();
        let key = key.into();
        let value = value.into();
        let separator = " ".to_string();
        let raw = format!("{indent}{key}{separator}{value}");
        Self {
            raw,
            indent,
            key,
            separator,
            value,
            inline_comment: None,
        }
    }

    /// Update the value in place, preserving indentation, key casing, separator, and inline comment.
    pub fn set_value(&mut self, new_value: impl Into<String>) {
        self.value = new_value.into();
        self.raw = match &self.inline_comment {
            Some(comment) => format!(
                "{}{}{}{} {}",
                self.indent, self.key, self.separator, self.value, comment
            ),
            None => format!("{}{}{}{}", self.indent, self.key, self.separator, self.value),
        };
    }
}

impl LineItem {
    pub fn raw(&self) -> &str {
        match self {
            LineItem::Directive(d) => &d.raw,
            LineItem::Comment(s) | LineItem::Blank(s) => s,
        }
    }
}

impl HostBlock {
    pub fn is_catch_all_wildcard(&self) -> bool {
        self.patterns.len() == 1 && self.patterns[0] == "*"
    }

    pub fn is_wildcard_only(&self) -> bool {
        self.patterns
            .iter()
            .all(|p| p.contains('*') || p.contains('?') || p.starts_with('!'))
    }

    /// Detect the indentation used by existing directives in this block (default: 2 spaces).
    pub fn detected_indent(&self) -> String {
        for item in &self.items {
            if let LineItem::Directive(d) = item
                && !d.indent.is_empty()
            {
                return d.indent.clone();
            }
        }
        "  ".to_string()
    }

    pub fn first_directive_value(&self, key: &str) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            LineItem::Directive(d) if d.key.eq_ignore_ascii_case(key) => Some(d.value.clone()),
            _ => None,
        })
    }

    pub fn all_directive_values(&self, key: &str) -> Vec<String> {
        self.items
            .iter()
            .filter_map(|item| match item {
                LineItem::Directive(d) if d.key.eq_ignore_ascii_case(key) => Some(d.value.clone()),
                _ => None,
            })
            .collect()
    }

    /// Extract the `sshship:note` comment value if present inside this `Host` block.
    pub fn note(&self) -> Option<String> {
        self.items.iter().find_map(|item| match item {
            LineItem::Comment(raw) => {
                let trimmed = raw.trim();
                let rest = trimmed
                    .strip_prefix("# sshship:note")
                    .or_else(|| trimmed.strip_prefix("#sshship:note"))?;
                let rest = rest.strip_prefix(':').unwrap_or(rest);
                let clean = truncate_host_note(rest);
                (!clean.is_empty()).then_some(clean)
            }
            _ => None,
        })
    }

    pub fn to_block_string(&self, line_ending: &str) -> String {
        let mut lines = Vec::with_capacity(1 + self.items.len());
        lines.push(self.header_raw.as_str());
        for item in &self.items {
            lines.push(item.raw());
        }
        lines.join(line_ending)
    }
}

impl ConfigDocument {
    /// Parse an OpenSSH config string into a lossless CST.
    pub fn parse(input: &str) -> Self {
        let line_ending = if input.contains("\r\n") {
            "\r\n".to_string()
        } else {
            "\n".to_string()
        };
        let trailing_newline = input.ends_with('\n');

        if input.is_empty() {
            return Self {
                blocks: Vec::new(),
                line_ending,
                trailing_newline: false,
            };
        }

        let raw_lines: Vec<&str> = split_lines_preserving_empty(input);
        let mut blocks: Vec<Block> = Vec::new();

        for raw in raw_lines {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                push_item(&mut blocks, LineItem::Blank(raw.to_string()));
                continue;
            }
            if trimmed.starts_with('#') {
                push_item(&mut blocks, LineItem::Comment(raw.to_string()));
                continue;
            }

            if let Some(directive) = parse_directive_line(raw) {
                if directive.key.eq_ignore_ascii_case("Host") {
                    let patterns = split_patterns(&directive.value);
                    blocks.push(Block::Host(HostBlock {
                        header_raw: raw.to_string(),
                        patterns,
                        items: Vec::new(),
                    }));
                } else if directive.key.eq_ignore_ascii_case("Match") {
                    blocks.push(Block::Match(MatchBlock {
                        header_raw: raw.to_string(),
                        criteria: directive.value.clone(),
                        items: Vec::new(),
                    }));
                } else {
                    push_item(&mut blocks, LineItem::Directive(directive));
                }
            } else {
                // Preserve any unrecognized/unusual line verbatim as a Comment-like raw item
                push_item(&mut blocks, LineItem::Comment(raw.to_string()));
            }
        }

        Self {
            blocks,
            line_ending,
            trailing_newline,
        }
    }

    /// Serialize the CST back to a config string without losing formatting.
    pub fn to_config_string(&self) -> String {
        let mut lines: Vec<&str> = Vec::new();
        for block in &self.blocks {
            match block {
                Block::Preamble(items) => {
                    for item in items {
                        lines.push(item.raw());
                    }
                }
                Block::Host(h) => {
                    lines.push(&h.header_raw);
                    for item in &h.items {
                        lines.push(item.raw());
                    }
                }
                Block::Match(m) => {
                    lines.push(&m.header_raw);
                    for item in &m.items {
                        lines.push(item.raw());
                    }
                }
            }
        }

        let mut out = lines.join(&self.line_ending);
        if self.trailing_newline && !lines.is_empty() {
            out.push_str(&self.line_ending);
        }
        out
    }

    /// List all `Host` blocks with extracted metadata and 1-based starting line numbers.
    pub fn list_hosts(&self) -> Vec<HostSummary> {
        let mut summaries = Vec::new();
        let mut line_no = 1_usize;

        for block in &self.blocks {
            match block {
                Block::Preamble(items) => {
                    line_no += items.len();
                }
                Block::Match(m) => {
                    line_no += 1 + m.items.len();
                }
                Block::Host(h) => {
                    let alias = h.patterns.first().cloned().unwrap_or_default();
                    summaries.push(HostSummary {
                        alias,
                        patterns: h.patterns.clone(),
                        hostname: h.first_directive_value("HostName"),
                        user: h.first_directive_value("User"),
                        port: h.first_directive_value("Port"),
                        proxy_jump: h.first_directive_value("ProxyJump"),
                        identity_files: h.all_directive_values("IdentityFile"),
                        note: h.note(),
                        is_wildcard: h.is_wildcard_only(),
                        line_number: line_no,
                    });
                    line_no += 1 + h.items.len();
                }
            }
        }

        summaries
    }

    /// Retrieve raw text of all `Host` blocks containing `alias` in their patterns.
    pub fn get_host_blocks(&self, alias: &str) -> Vec<String> {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Host(h) if h.patterns.iter().any(|p| p == alias) => {
                    Some(h.to_block_string(&self.line_ending))
                }
                _ => None,
            })
            .collect()
    }
}

fn push_item(blocks: &mut Vec<Block>, item: LineItem) {
    match blocks.last_mut() {
        Some(Block::Preamble(items)) => items.push(item),
        Some(Block::Host(h)) => h.items.push(item),
        Some(Block::Match(m)) => m.items.push(item),
        None => blocks.push(Block::Preamble(vec![item])),
    }
}

fn split_lines_preserving_empty(input: &str) -> Vec<&str> {
    let trimmed_end = if let Some(s) = input.strip_suffix("\r\n") {
        s
    } else if let Some(s) = input.strip_suffix('\n') {
        s
    } else {
        input
    };
    trimmed_end
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect()
}

/// Parse a single non-empty, non-comment directive line into its lossless parts.
/// Supports both `Key Value` and `Key=Value` (with optional whitespace around `=`),
/// and preserves inline comments outside quotes.
fn parse_directive_line(raw: &str) -> Option<DirectiveLine> {
    let indent_len = raw
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    let indent = raw[..indent_len].to_string();
    let rest = &raw[indent_len..];

    let key_end = rest
        .bytes()
        .position(|b| b == b' ' || b == b'\t' || b == b'=')?;
    if key_end == 0 {
        return None;
    }
    let key = rest[..key_end].to_string();
    let after_key = &rest[key_end..];

    // Separator: whitespace, optional '=', whitespace
    let mut sep_end = 0;
    let bytes = after_key.as_bytes();
    while sep_end < bytes.len() && (bytes[sep_end] == b' ' || bytes[sep_end] == b'\t') {
        sep_end += 1;
    }
    if sep_end < bytes.len() && bytes[sep_end] == b'=' {
        sep_end += 1;
        while sep_end < bytes.len() && (bytes[sep_end] == b' ' || bytes[sep_end] == b'\t') {
            sep_end += 1;
        }
    }

    let separator = after_key[..sep_end].to_string();
    let val_and_comment = &after_key[sep_end..];

    let (value_part, inline_comment) = split_inline_comment(val_and_comment);

    Some(DirectiveLine {
        raw: raw.to_string(),
        indent,
        key,
        separator,
        value: value_part.trim_end().to_string(),
        inline_comment,
    })
}

fn split_inline_comment(s: &str) -> (&str, Option<String>) {
    let mut in_quotes = false;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b'#' if !in_quotes => {
                // Only treat '#' as inline comment if at start or preceded by whitespace
                if i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t' {
                    return (&s[..i], Some(s[i..].to_string()));
                }
            }
            _ => {}
        }
    }
    (s, None)
}

/// Split `Host` patterns respecting double-quoted patterns like `Host "My Server" prod`.
fn split_patterns(value: &str) -> Vec<String> {
    let mut patterns = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in value.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    patterns.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        patterns.push(current);
    }
    patterns
}
