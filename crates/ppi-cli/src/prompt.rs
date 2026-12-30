use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ppi_core::ToolRegistry;
use ppi_tools::ShellKind;

use crate::context::ContextDoc;
use crate::skills::{SkillMeta, format_skills_index};

const MAX_MENTION_FILE_BYTES: usize = 128 * 1024;
const BINARY_PROBE_BYTES: usize = 8 * 1024;
const TRAILING_PUNCT: &[char] = &[',', '.', ';', ':', '?', '!', ')', ']', '}', '"', '\''];

/// Build the system prompt containing coding instructions, environment metadata,
/// available tools, discovered skills index, and project context documents.
pub fn build_system_prompt(
    cwd: &Path,
    shell: ShellKind,
    tools: &ToolRegistry,
    context_docs: &[ContextDoc],
    skills: &[SkillMeta],
) -> String {
    let mut out = String::new();
    out.push_str(
        "You are `ppi`, a concise, pragmatic Rust coding assistant.\n\
         Inspect files before making assumptions, keep edits focused and minimal, \
         and explain what you verified.\n\n",
    );

    let _ = writeln!(out, "## Environment");
    let _ = writeln!(out, "- Working directory: {}", cwd.display());
    let _ = writeln!(
        out,
        "- OS: {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(out, "- Shell: {}", describe_shell(shell));

    out.push_str("\n## Available Tools\n");
    let specs = tools.specs();
    if specs.is_empty() {
        out.push_str("No tools are enabled for this session.\n");
    } else {
        for spec in specs {
            let desc = spec.description.lines().next().unwrap_or("").trim();
            let _ = writeln!(out, "- `{}`: {}", spec.name, desc);
        }
    }

    if !skills.is_empty() {
        out.push_str("\n## Skills\n");
        out.push_str(&format_skills_index(skills, cwd));
        out.push('\n');
    }

    if !context_docs.is_empty() {
        out.push_str("\n## Project Instructions\n");
        for doc in context_docs {
            let label = display_relative(&doc.path, cwd);
            let _ = writeln!(out, "\n### {label}\n");
            out.push_str(&doc.content);
            out.push('\n');
        }
    }

    out
}

/// Expand `@path` file mentions in prompt arguments and combine with optional piped stdin.
/// Returns an empty string if neither prompt arguments nor stdin contain non-whitespace input.
pub fn build_user_prompt(
    prompt_args: &[String],
    stdin_text: Option<&str>,
    cwd: &Path,
) -> Result<String> {
    let raw_prompt = prompt_args.join(" ");
    let prompt_trimmed = raw_prompt.trim();
    let stdin_trimmed = stdin_text.map(str::trim).filter(|s| !s.is_empty());

    if prompt_trimmed.is_empty() && stdin_trimmed.is_none() {
        return Ok(String::new());
    }

    let attachments = collect_mentions(prompt_trimmed, cwd)?;

    let mut sections = Vec::new();
    if !prompt_trimmed.is_empty() {
        sections.push(prompt_trimmed.to_string());
    }
    if let Some(stdin_body) = stdin_trimmed {
        if prompt_trimmed.is_empty() {
            sections.push(stdin_body.to_string());
        } else {
            sections.push(format!("<stdin>\n{stdin_body}\n</stdin>"));
        }
    }
    for (label, content) in attachments {
        sections.push(format!("<file path=\"{label}\">\n{content}\n</file>"));
    }

    Ok(sections.join("\n\n"))
}

fn collect_mentions(text: &str, cwd: &Path) -> Result<Vec<(String, String)>> {
    let mut seen = HashSet::new();
    let mut attachments = Vec::new();

    for token in text.split_whitespace() {
        let Some(after_at) = token.strip_prefix('@') else {
            continue;
        };
        if after_at.is_empty() {
            continue;
        }

        let Some((display_name, resolved)) = resolve_mention(after_at, cwd)? else {
            continue;
        };

        let dedup_key = fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
        if !seen.insert(dedup_key) {
            continue;
        }

        let content = read_mention_file(&resolved, &display_name)?;
        attachments.push((display_name, content));
    }

    Ok(attachments)
}

fn resolve_mention(raw: &str, cwd: &Path) -> Result<Option<(String, PathBuf)>> {
    let trimmed_quotes = raw.trim_matches(|c| c == '"' || c == '\'');
    let direct = resolve_path(cwd, trimmed_quotes);
    if direct.exists() {
        return check_mention_target(trimmed_quotes, direct).map(Some);
    }

    let stripped = trimmed_quotes.trim_end_matches(TRAILING_PUNCT);
    if !stripped.is_empty() && stripped != trimmed_quotes {
        let candidate = resolve_path(cwd, stripped);
        if candidate.exists() {
            return check_mention_target(stripped, candidate).map(Some);
        }
    }

    if looks_like_file_path(stripped) {
        bail!("Referenced file '@{stripped}' does not exist");
    }

    Ok(None)
}

fn check_mention_target(label: &str, path: PathBuf) -> Result<(String, PathBuf)> {
    if path.is_dir() {
        bail!("Referenced path '@{label}' is a directory, expected a file");
    }
    Ok((label.to_string(), path))
}

fn looks_like_file_path(token: &str) -> bool {
    token.contains('/') || token.contains('\\') || token.contains('.')
}

fn resolve_path(cwd: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn read_mention_file(path: &Path, label: &str) -> Result<String> {
    let bytes =
        fs::read(path).with_context(|| format!("Failed to read referenced file '@{label}'"))?;

    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    if bytes[..probe_len].contains(&0) {
        bail!("Referenced file '@{label}' appears to be binary and cannot be attached");
    }

    let truncated = bytes.len() > MAX_MENTION_FILE_BYTES;
    let slice = if truncated {
        &bytes[..MAX_MENTION_FILE_BYTES]
    } else {
        &bytes[..]
    };

    let mut text = String::from_utf8_lossy(slice).into_owned();
    if truncated {
        let _ = write!(
            text,
            "\n... [truncated from {} bytes to {} bytes]",
            bytes.len(),
            MAX_MENTION_FILE_BYTES
        );
    }
    Ok(text)
}

fn describe_shell(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Auto => {
            if cfg!(windows) {
                "auto (PowerShell on Windows)"
            } else {
                "auto (sh on Unix)"
            }
        }
        ShellKind::PowerShell => "powershell",
        ShellKind::Bash => "bash",
    }
}

fn display_relative(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd)
        .unwrap_or(path)
        .display()
        .to_string()
}
