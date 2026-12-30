use std::path::{Path, PathBuf};

use async_trait::async_trait;
use globset::{Glob, GlobMatcher};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder};
use ignore::WalkBuilder;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::common::{
    DEFAULT_MAX_OUTPUT_BYTES, display_rel_path, parse_args, resolve_path, truncate_output,
};

const DEFAULT_MAX_RESULTS: usize = 100;

/// Built-in `grep` tool: pure-Rust regex content search respecting `.gitignore`.
#[derive(Debug, Default, Clone, Copy)]
pub struct GrepTool;

#[derive(Debug, Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    #[serde(default = "default_max_results")]
    max_results: usize,
}

fn default_max_results() -> usize {
    DEFAULT_MAX_RESULTS
}

struct GrepOutcome {
    matches: Vec<String>,
    truncated: bool,
}

#[async_trait]
impl Tool for GrepTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".to_string(),
            description: "Search file contents with a regular expression (pure Rust, respects .gitignore)."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "description": "Regular expression pattern to search for."
                    },
                    "path": {
                        "type": "string",
                        "description": "File or directory to search (default: current working directory)."
                    },
                    "glob": {
                        "type": "string",
                        "description": "Optional glob filter (e.g. '*.rs' or 'src/**/*.toml')."
                    },
                    "ignore_case": {
                        "type": "boolean",
                        "description": "Case-insensitive matching (default: false)."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of matching lines to return (default: 100)."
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

        let args: GrepArgs = parse_args(args)?;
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

        let matcher = RegexMatcherBuilder::new()
            .case_insensitive(args.ignore_case)
            .build(&args.pattern)
            .map_err(|err| ToolError::InvalidArgs(format!("Invalid regex pattern: {err}")))?;

        let glob_matcher = match args.glob.as_deref() {
            Some(pattern) => Some(
                Glob::new(pattern)
                    .map_err(|err| ToolError::InvalidArgs(format!("Invalid glob '{pattern}': {err}")))?
                    .compile_matcher(),
            ),
            None => None,
        };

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
            run_grep(&search_root, &matcher, glob_matcher.as_ref(), max_results, &cancel)
        })
        .await
        .map_err(|err| ToolError::Execution(format!("grep task failed: {err}")))??;

        let match_count = outcome.matches.len();
        let content = if match_count == 0 {
            "No matches found.".to_string()
        } else {
            let mut body = outcome.matches.join("\n");
            if outcome.truncated {
                body.push_str(&format!(
                    "\n... [truncated: reached max_results={max_results}; narrow path or glob]"
                ));
            }
            truncate_output(&body, DEFAULT_MAX_OUTPUT_BYTES)
        };

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "path": root.display().to_string(),
                "matches": match_count,
                "truncated": outcome.truncated
            })),
        })
    }
}

fn run_grep(
    root: &Path,
    matcher: &grep_regex::RegexMatcher,
    glob_matcher: Option<&GlobMatcher>,
    max_results: usize,
    cancel: &CancellationToken,
) -> Result<GrepOutcome, ToolError> {
    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .build();

    let mut matches = Vec::new();
    let mut truncated = false;

    if root.is_file() {
        let base = root.parent().unwrap_or(root);
        search_single_file(
            &mut searcher,
            matcher,
            base,
            root,
            max_results,
            cancel,
            &mut matches,
            &mut truncated,
        )?;
        return Ok(GrepOutcome { matches, truncated });
    }

    let walker = WalkBuilder::new(root)
        .require_git(false)
        .git_ignore(true)
        .git_exclude(true)
        .git_global(false)
        .sort_by_file_path(Ord::cmp)
        .build();

    for entry_res in walker {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::debug!("skipping unreadable entry during grep: {err}");
                continue;
            }
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }

        let path: PathBuf = entry.into_path();
        if let Some(gm) = glob_matcher
            && !matches_glob(gm, root, &path)
        {
            continue;
        }

        search_single_file(
            &mut searcher,
            matcher,
            root,
            &path,
            max_results,
            cancel,
            &mut matches,
            &mut truncated,
        )?;

        if truncated {
            break;
        }
    }

    Ok(GrepOutcome { matches, truncated })
}

#[allow(clippy::too_many_arguments)]
fn search_single_file(
    searcher: &mut Searcher,
    matcher: &grep_regex::RegexMatcher,
    base: &Path,
    file_path: &Path,
    max_results: usize,
    cancel: &CancellationToken,
    matches: &mut Vec<String>,
    truncated: &mut bool,
) -> Result<(), ToolError> {
    let rel = display_rel_path(base, file_path);
    let mut cancelled = false;

    let res = searcher.search_path(
        matcher,
        file_path,
        Lossy(|line_num, line| {
            if cancel.is_cancelled() {
                cancelled = true;
                return Ok(false);
            }
            if matches.len() >= max_results {
                *truncated = true;
                return Ok(false);
            }
            let clean = line.trim_end_matches(['\r', '\n']);
            matches.push(format!("{rel}:{line_num}:{clean}"));
            Ok(true)
        }),
    );

    if cancelled {
        return Err(ToolError::Cancelled);
    }
    if let Err(err) = res {
        tracing::debug!("skipping file {} during grep: {err}", file_path.display());
    }
    Ok(())
}

fn matches_glob(gm: &GlobMatcher, root: &Path, path: &Path) -> bool {
    let rel = display_rel_path(root, path);
    if gm.is_match(&rel) {
        return true;
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| gm.is_match(name))
}
