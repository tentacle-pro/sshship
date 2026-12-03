//! Unified Diff generation for previewing config proposals before confirmation.

use similar::TextDiff;

/// Generate a Unified Diff between `before` and `after` config contents.
pub fn unified_diff(before: &str, after: &str, label: &str) -> String {
    if before == after {
        return String::new();
    }
    TextDiff::from_lines(before, after)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{label}"), &format!("b/{label}"))
        .to_string()
}
