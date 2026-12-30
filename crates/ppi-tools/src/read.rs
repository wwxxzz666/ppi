use async_trait::async_trait;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::common::{DEFAULT_MAX_OUTPUT_BYTES, parse_args, resolve_path, truncate_output};

const DEFAULT_OFFSET: usize = 1;
const DEFAULT_LIMIT: usize = 200;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Built-in `read` tool: reads a UTF-8 text file with 1-based line numbers.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReadTool;

#[derive(Debug, Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default = "default_offset")]
    offset: usize,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_offset() -> usize {
    DEFAULT_OFFSET
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[async_trait]
impl Tool for ReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read".to_string(),
            description: "Read a text file with 1-based line numbers. Supports pagination via offset and limit."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to read (relative to cwd or absolute)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based starting line number (default: 1)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of lines to return (default: 200)."
                    }
                },
                "required": ["path"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: ReadArgs = parse_args(args)?;
        if args.offset == 0 {
            return Err(ToolError::InvalidArgs(
                "offset must be >= 1 (1-based line number)".to_string(),
            ));
        }
        if args.limit == 0 {
            return Err(ToolError::InvalidArgs("limit must be >= 1".to_string()));
        }

        let resolved = resolve_path(&ctx.cwd, &args.path);
        let bytes = tokio::fs::read(&resolved).await?;

        let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
        if bytes[..sniff_len].contains(&0u8) {
            return Err(ToolError::Execution(format!(
                "Cannot read binary file (NUL byte detected): {}",
                resolved.display()
            )));
        }

        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let total_lines = lines.len();

        if total_lines == 0 {
            return Ok(ToolOutput {
                content: "(empty file)".to_string(),
                is_error: false,
                metadata: Some(json!({
                    "path": resolved.display().to_string(),
                    "total_lines": 0,
                    "offset": args.offset,
                    "returned_lines": 0,
                    "truncated": false
                })),
            });
        }

        let start_idx = args.offset - 1;
        if start_idx >= total_lines {
            return Ok(ToolOutput {
                content: format!(
                    "Requested offset {} exceeds file length ({total_lines} lines).",
                    args.offset
                ),
                is_error: false,
                metadata: Some(json!({
                    "path": resolved.display().to_string(),
                    "total_lines": total_lines,
                    "offset": args.offset,
                    "returned_lines": 0,
                    "truncated": false
                })),
            });
        }

        let end_idx = start_idx.saturating_add(args.limit).min(total_lines);
        let mut out = String::new();
        for (idx, line) in lines[start_idx..end_idx].iter().enumerate() {
            let line_no = start_idx + idx + 1;
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&format!("L{line_no}: {line}"));
        }

        let remaining = total_lines - end_idx;
        if remaining > 0 {
            out.push_str(&format!(
                "\n... [truncated: {remaining} more lines; pass offset={} to continue]",
                end_idx + 1
            ));
        }

        let content = truncate_output(&out, DEFAULT_MAX_OUTPUT_BYTES);
        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": resolved.display().to_string(),
                "total_lines": total_lines,
                "offset": args.offset,
                "returned_lines": end_idx - start_idx,
                "truncated": remaining > 0
            })),
        })
    }
}
