use std::path::Path;

use async_trait::async_trait;
use globset::{Glob, GlobMatcher};
use ignore::WalkBuilder;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::common::{
    DEFAULT_MAX_OUTPUT_BYTES, display_rel_path, parse_args, resolve_path, truncate_output,
};

const DEFAULT_MAX_RESULTS: usize = 200;

/// Built-in `find` tool: pure-Rust glob file discovery respecting `.gitignore`.
#[derive(Debug, Default, Clone, Copy)]
pub struct FindTool;

#[derive(Debug, Deserialize)]
struct FindArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default = "default_max_results")]
    max_results: usize,
}

fn default_max_results() -> usize {
    DEFAULT_MAX_RESULTS
}

struct FindOutcome {
    paths: Vec<String>,
    truncated: bool,
}

#[async_trait]
impl Tool for FindTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "find".to_string(),
            description: "Find files and directories matching a glob pattern (pure Rust, respects .gitignore)."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Glob pattern to match against relative paths or filenames (e.g. '*.rs', 'src/**/*.toml')."
                    },
                    "path": {
                        "type": "string",
                        "description": "Root directory to search (default: current working directory)."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of matching paths to return (default: 200)."
                    }
                },
                "required": ["pattern"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: FindArgs = parse_args(args)?;
        if args.pattern.is_empty() {
            return Err(ToolError::InvalidArgs(
                "pattern must not be empty".to_string(),
            ));
        }
        if args.max_results == 0 {
            return Err(ToolError::InvalidArgs(
                "max_results must be >= 1".to_string(),
            ));
        }

        let matcher = Glob::new(&args.pattern)
            .map_err(|err| {
                ToolError::InvalidArgs(format!("Invalid glob '{}': {err}", args.pattern))
            })?
            .compile_matcher();

        let root = match args.path.as_deref() {
            Some(p) => resolve_path(&ctx.cwd, p),
            None => ctx.cwd.clone(),
        };
        if !root.exists() {
            return Err(ToolError::Execution(format!(
                "Search path does not exist: {}",
                root.display()
            )));
        }

        let cancel = ctx.cancel.clone();
        let max_results = args.max_results;
        let search_root = root.clone();

        let outcome = tokio::task::spawn_blocking(move || {
            run_find(&search_root, &matcher, max_results, &cancel)
        })
        .await
        .map_err(|err| ToolError::Execution(format!("find task failed: {err}")))??;

        let count = outcome.paths.len();
        let content = if count == 0 {
            "No matching files found.".to_string()
        } else {
            let mut body = outcome.paths.join("\n");
            if outcome.truncated {
                body.push_str(&format!(
                    "\n... [truncated: reached max_results={max_results}; refine pattern or path]"
                ));
            }
            truncate_output(&body, DEFAULT_MAX_OUTPUT_BYTES)
        };

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": root.display().to_string(),
                "matches": count,
                "truncated": outcome.truncated
            })),
        })
    }
}

fn run_find(
    root: &Path,
    matcher: &GlobMatcher,
    max_results: usize,
    cancel: &CancellationToken,
) -> Result<FindOutcome, ToolError> {
    let walker = WalkBuilder::new(root)
        .require_git(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .sort_by_file_path(Ord::cmp)
        .build();

    let mut paths = Vec::new();
    let mut truncated = false;

    for entry_res in walker {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::debug!("skipping unreadable entry during find: {err}");
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }

        let path = entry.path();
        let rel = display_rel_path(root, path);
        let name_matches = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| matcher.is_match(n));

        if matcher.is_match(&rel) || name_matches {
            if paths.len() >= max_results {
                truncated = true;
                break;
            }
            let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir());
            if is_dir {
                paths.push(format!("{rel}/"));
            } else {
                paths.push(rel);
            }
        }
    }

    Ok(FindOutcome { paths, truncated })
}
