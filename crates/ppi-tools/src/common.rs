use std::path::{Path, PathBuf};

use ppi_core::ToolError;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Default maximum byte budget for tool output before head+tail truncation.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 32 * 1024;

/// Resolve a user-supplied path against a working directory.
///
/// Absolute paths are returned as-is; empty or `.` paths resolve to `cwd`;
/// relative paths are joined onto `cwd`.
pub fn resolve_path(cwd: &Path, path: &str) -> PathBuf {
    if path.is_empty() || path == "." {
        return cwd.to_path_buf();
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        cwd.join(candidate)
    }
}

/// Truncate UTF-8 text to at most `max_bytes`, preserving head and tail
/// context along valid UTF-8 character boundaries with an omission marker.
pub fn truncate_output(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    if max_bytes == 0 {
        return String::new();
    }

    let worst_marker = format!("\n... [truncated {} bytes] ...\n", text.len());
    if max_bytes <= worst_marker.len() + 16 {
        let end = floor_char_boundary(text, max_bytes);
        return text[..end].to_string();
    }

    let budget = max_bytes - worst_marker.len();
    let head_budget = (budget * 3) / 5;
    let tail_budget = budget - head_budget;

    let head_end = floor_char_boundary(text, head_budget);
    let tail_start = ceil_char_boundary(text, text.len().saturating_sub(tail_budget));

    if head_end >= tail_start {
        return text.to_string();
    }

    let omitted = tail_start - head_end;
    let marker = format!("\n... [truncated {omitted} bytes] ...\n");
    let mut out = String::with_capacity(head_end + marker.len() + (text.len() - tail_start));
    out.push_str(&text[..head_end]);
    out.push_str(&marker);
    out.push_str(&text[tail_start..]);
    out
}

/// Deserialize tool JSON arguments into a typed struct, mapping errors to
/// `ToolError::InvalidArgs`.
pub fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|err| ToolError::InvalidArgs(err.to_string()))
}

/// Format a path relative to `base` using forward slashes for consistent output.
pub fn display_rel_path(base: &Path, path: &Path) -> String {
    let shown = path.strip_prefix(base).unwrap_or(path);
    shown.to_string_lossy().replace('\\', "/")
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}
