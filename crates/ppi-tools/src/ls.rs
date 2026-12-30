use async_trait::async_trait;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::common::{DEFAULT_MAX_OUTPUT_BYTES, parse_args, resolve_path, truncate_output};

const DEFAULT_MAX_ENTRIES: usize = 200;

/// Built-in `ls` tool: lists directory entries with type tags and file sizes.
#[derive(Debug, Default, Clone, Copy)]
pub struct LsTool;

#[derive(Debug, Deserialize)]
struct LsArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default = "default_max_entries")]
    max_entries: usize,
}

fn default_max_entries() -> usize {
    DEFAULT_MAX_ENTRIES
}

struct DirEntryInfo {
    name: String,
    is_dir: bool,
    size: u64,
}

#[async_trait]
impl Tool for LsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ls".to_string(),
            description: "List files and directories with [dir]/[file] markers and file sizes."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Directory to list (default: current working directory)."
                    },
                    "max_entries": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of entries to return (default: 200)."
                    }
                }
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: LsArgs = parse_args(args)?;
        if args.max_entries == 0 {
            return Err(ToolError::InvalidArgs(
                "max_entries must be >= 1".to_string(),
            ));
        }

        let resolved = match args.path.as_deref() {
            Some(p) => resolve_path(&ctx.cwd, p),
            None => ctx.cwd.clone(),
        };

        let meta = tokio::fs::metadata(&resolved).await?;
        if !meta.is_dir() {
            return Err(ToolError::Execution(format!(
                "Path is not a directory: {}",
                resolved.display()
            )));
        }

        let mut reader = tokio::fs::read_dir(&resolved).await?;
        let mut entries = Vec::new();
        while let Some(entry) = reader.next_entry().await? {
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let (is_dir, size) = match entry.metadata().await {
                Ok(m) => (m.is_dir(), m.len()),
                Err(_) => (false, 0),
            };
            entries.push(DirEntryInfo { name, is_dir, size });
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));

        let total = entries.len();
        if total == 0 {
            return Ok(ToolOutput {
                content: "(empty directory)".to_string(),
                is_error: false,
                metadata: Some(json!({
                    "path": resolved.display().to_string(),
                    "total_entries": 0,
                    "returned_entries": 0,
                    "truncated": false
                })),
            });
        }

        let shown = total.min(args.max_entries);
        let mut lines = Vec::with_capacity(shown + 1);
        for item in &entries[..shown] {
            if item.is_dir {
                lines.push(format!("[dir]  {}/", item.name));
            } else {
                lines.push(format!(
                    "[file] {} ({})",
                    item.name,
                    format_size(item.size)
                ));
            }
        }

        let remaining = total - shown;
        if remaining > 0 {
            lines.push(format!("... [truncated: {remaining} more entries omitted]"));
        }

        let content = truncate_output(&lines.join("\n"), DEFAULT_MAX_OUTPUT_BYTES);
        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": resolved.display().to_string(),
                "total_entries": total,
                "returned_entries": shown,
                "truncated": remaining > 0
            })),
        })
    }
}

fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;

    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}
