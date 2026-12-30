use async_trait::async_trait;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};
use similar::TextDiff;

use crate::common::{DEFAULT_MAX_OUTPUT_BYTES, parse_args, resolve_path, truncate_output};

/// Built-in `edit` tool: exact string replacement with unified diff output.
#[derive(Debug, Default, Clone, Copy)]
pub struct EditTool;

#[derive(Debug, Deserialize)]
struct EditArgs {
    path: String,
    old_text: String,
    new_text: String,
    #[serde(default)]
    replace_all: bool,
}

#[async_trait]
impl Tool for EditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit".to_string(),
            description: "Replace exact text in a file and return a unified diff. Fails if old_text is missing or ambiguous unless replace_all is true."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to the file to edit (relative to cwd or absolute)."
                    },
                    "old_text": {
                        "type": "string",
                        "description": "Exact existing text to search for."
                    },
                    "new_text": {
                        "type": "string",
                        "description": "Replacement text."
                    },
                    "replace_all": {
                        "type": "boolean",
                        "description": "Replace all occurrences instead of requiring a unique match (default: false)."
                    }
                },
                "required": ["path", "old_text", "new_text"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: EditArgs = parse_args(args)?;
        if args.old_text.is_empty() {
            return Err(ToolError::InvalidArgs(
                "old_text must not be empty".to_string(),
            ));
        }

        let resolved = resolve_path(&ctx.cwd, &args.path);
        let original = tokio::fs::read_to_string(&resolved).await?;

        let match_count = original.matches(&args.old_text).count();
        if match_count == 0 {
            return Err(ToolError::Execution(format!(
                "old_text not found in {}",
                resolved.display()
            )));
        }
        if match_count > 1 && !args.replace_all {
            return Err(ToolError::Execution(format!(
                "old_text is ambiguous ({match_count} matches in {}); provide more surrounding context or set replace_all=true",
                resolved.display()
            )));
        }

        let (updated, replacements) = if args.replace_all {
            (original.replace(&args.old_text, &args.new_text), match_count)
        } else {
            (original.replacen(&args.old_text, &args.new_text, 1), 1)
        };

        tokio::fs::write(&resolved, updated.as_bytes()).await?;

        let old_header = format!("a/{}", args.path);
        let new_header = format!("b/{}", args.path);
        let diff = TextDiff::from_lines(&original, &updated)
            .unified_diff()
            .context_radius(3)
            .header(&old_header, &new_header)
            .to_string();

        let body = if diff.is_empty() {
            format!(
                "Applied {replacements} replacement(s) in {} (content unchanged).",
                resolved.display()
            )
        } else {
            format!(
                "Applied {replacements} replacement(s) in {}:\n{}",
                resolved.display(),
                diff.trim_end()
            )
        };

        Ok(ToolOutput {
            content: truncate_output(&body, DEFAULT_MAX_OUTPUT_BYTES),
            is_error: false,
            metadata: Some(json!({
                "path": resolved.display().to_string(),
                "replacements": replacements
            })),
        })
    }
}
