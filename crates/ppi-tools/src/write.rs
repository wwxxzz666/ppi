use async_trait::async_trait;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::common::{parse_args, resolve_path};

/// Built-in `write` tool: creates or overwrites a UTF-8 file, creating parent
/// directories automatically.
#[derive(Debug, Default, Clone, Copy)]
pub struct WriteTool;

#[derive(Debug, Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

#[async_trait]
impl Tool for WriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write".to_string(),
            description: "Write UTF-8 text to a file, creating parent directories if needed."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to write (relative to cwd or absolute)."
                    },
                    "content": {
                        "type": "string",
                        "description": "Full UTF-8 file content to write."
                    }
                },
                "required": ["path", "content"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: WriteArgs = parse_args(args)?;
        if args.path.is_empty() {
            return Err(ToolError::InvalidArgs("path must not be empty".to_string()));
        }

        let resolved = resolve_path(&ctx.cwd, &args.path);
        if let Some(parent) = resolved.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent).await?;
        }

        let byte_count = args.content.len();
        let line_count = args.content.lines().count();
        tokio::fs::write(&resolved, args.content.as_bytes()).await?;

        Ok(ToolOutput {
            content: format!(
                "Wrote {byte_count} bytes ({line_count} lines) to {}",
                resolved.display()
            ),
            is_error: false,
            metadata: Some(json!({
                "path": resolved.display().to_string(),
                "bytes": byte_count,
                "lines": line_count
            })),
        })
    }
}
