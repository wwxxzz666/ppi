use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const MAX_CONTEXT_DOC_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDoc {
    pub path: PathBuf,
    pub content: String,
}

/// Walk up from `cwd` (stopping at the nearest `.git` root or filesystem root),
/// collecting `AGENTS.md` files from outermost to innermost, followed by an
/// optional `<cwd>/.ppi/instructions.md`.
pub fn discover_context(cwd: &Path) -> Result<Vec<ContextDoc>> {
    let start = if cwd.is_absolute() {
        cwd.to_path_buf()
    } else {
        std::env::current_dir()
            .context("Failed to resolve current directory")?
            .join(cwd)
    };

    let mut dirs = Vec::new();
    let mut current: Option<&Path> = Some(start.as_path());
    while let Some(dir) = current {
        dirs.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            break;
        }
        current = dir.parent();
    }

    dirs.reverse();

    let mut docs = Vec::new();
    for dir in dirs {
        let agents_path = dir.join("AGENTS.md");
        if agents_path.is_file()
            && let Some(doc) = read_context_doc(&agents_path)?
        {
            docs.push(doc);
        }
    }

    let instructions_path = start.join(".ppi").join("instructions.md");
    if instructions_path.is_file()
        && let Some(doc) = read_context_doc(&instructions_path)?
    {
        docs.push(doc);
    }

    Ok(docs)
}

fn read_context_doc(path: &Path) -> Result<Option<ContextDoc>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Failed to read context file '{}'", path.display()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let content = if trimmed.len() <= MAX_CONTEXT_DOC_BYTES {
        trimmed.to_string()
    } else {
        let boundary = floor_char_boundary(trimmed, MAX_CONTEXT_DOC_BYTES);
        format!(
            "{}\n\n... [truncated to {} bytes]",
            &trimmed[..boundary],
            MAX_CONTEXT_DOC_BYTES
        )
    };

    Ok(Some(ContextDoc {
        path: path.to_path_buf(),
        content,
    }))
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
