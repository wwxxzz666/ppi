use std::fmt;
use std::process::Stdio;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use ppi_core::{Tool, ToolContext, ToolError, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::common::{DEFAULT_MAX_OUTPUT_BYTES, parse_args, resolve_path, truncate_output};

const MAX_STREAM_CAPTURE_BYTES: usize = 512 * 1024;
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Preferred shell backend for `ShellTool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellKind {
    #[default]
    Auto,
    PowerShell,
    Bash,
}

impl fmt::Display for ShellKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::PowerShell => f.write_str("powershell"),
            Self::Bash => f.write_str("bash"),
        }
    }
}

impl FromStr for ShellKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "powershell" | "pwsh" => Ok(Self::PowerShell),
            "bash" => Ok(Self::Bash),
            other => Err(format!(
                "invalid shell '{other}' (expected auto, powershell, or bash)"
            )),
        }
    }
}

/// Built-in `shell` tool: executes commands with timeout, cancellation, and
/// Windows process-tree cleanup via Job Objects.
#[derive(Debug, Clone)]
pub struct ShellTool {
    shell: ShellKind,
    default_timeout_secs: u64,
}

impl ShellTool {
    pub fn new(shell: ShellKind, default_timeout_secs: u64) -> Self {
        Self {
            shell,
            default_timeout_secs: default_timeout_secs.max(1),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ShellArgs {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[async_trait]
impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".to_string(),
            description: "Execute a shell command in the workspace with timeout and cancellation support."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command line to execute."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory (relative to workspace cwd or absolute)."
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional timeout in seconds before terminating the command."
                    }
                },
                "required": ["command"]
            }),
        }
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        let args: ShellArgs = parse_args(args)?;
        if args.command.trim().is_empty() {
            return Err(ToolError::InvalidArgs(
                "command must not be empty".to_string(),
            ));
        }

        let timeout_secs = match args.timeout_secs {
            Some(0) => {
                return Err(ToolError::InvalidArgs(
                    "timeout_secs must be >= 1".to_string(),
                ));
            }
            Some(secs) => secs,
            None => self.default_timeout_secs,
        };

        let cwd = match args.cwd.as_deref() {
            Some(p) => resolve_path(&ctx.cwd, p),
            None => ctx.cwd.clone(),
        };

        let (program, cmd_args) = resolve_shell_invocation(self.shell, &args.command);
        let mut command = Command::new(program);
        command
            .args(&cmd_args)
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = command.spawn()?;

        #[cfg(windows)]
        let mut job = attach_kill_on_close_job(&child);

        let stdout_task = child
            .stdout
            .take()
            .map(|r| tokio::spawn(read_stream_capped(r, MAX_STREAM_CAPTURE_BYTES)));
        let stderr_task = child
            .stderr
            .take()
            .map(|r| tokio::spawn(read_stream_capped(r, MAX_STREAM_CAPTURE_BYTES)));

        let timeout_sleep = tokio::time::sleep(Duration::from_secs(timeout_secs));
        tokio::pin!(timeout_sleep);

        let status = tokio::select! {
            wait_res = child.wait() => wait_res?,
            () = &mut timeout_sleep => {
                #[cfg(windows)]
                drop(job.take());
                let _ = child.kill().await;
                abort_task(stdout_task);
                abort_task(stderr_task);
                return Err(ToolError::Timeout(timeout_secs));
            }
            () = ctx.cancel.cancelled() => {
                #[cfg(windows)]
                drop(job.take());
                let _ = child.kill().await;
                abort_task(stdout_task);
                abort_task(stderr_task);
                return Err(ToolError::Cancelled);
            }
        };

        let stdout_bytes = collect_stream(stdout_task).await;
        let stderr_bytes = collect_stream(stderr_task).await;

        #[cfg(windows)]
        drop(job.take());

        let exit_code = status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let stderr = String::from_utf8_lossy(&stderr_bytes);

        let mut combined = format!("Exit code: {exit_code}");
        if !stdout.is_empty() {
            combined.push_str("\n--- stdout ---\n");
            combined.push_str(stdout.trim_end_matches(['\r', '\n']));
        }
        if !stderr.is_empty() {
            combined.push_str("\n--- stderr ---\n");
            combined.push_str(stderr.trim_end_matches(['\r', '\n']));
        }
        if stdout.is_empty() && stderr.is_empty() {
            combined.push_str("\n(no output)");
        }

        Ok(ToolOutput {
            content: truncate_output(&combined, DEFAULT_MAX_OUTPUT_BYTES),
            is_error: !status.success(),
            metadata: Some(json!({
                "exit_code": exit_code,
                "shell": program,
                "cwd": cwd.display().to_string()
            })),
        })
    }
}

fn resolve_shell_invocation(kind: ShellKind, command: &str) -> (&'static str, Vec<String>) {
    match kind {
        ShellKind::Bash => ("bash", vec!["-c".to_string(), command.to_string()]),
        ShellKind::PowerShell => powershell_invocation(command),
        ShellKind::Auto => {
            #[cfg(windows)]
            {
                powershell_invocation(command)
            }
            #[cfg(not(windows))]
            {
                ("sh", vec!["-c".to_string(), command.to_string()])
            }
        }
    }
}

fn powershell_invocation(command: &str) -> (&'static str, Vec<String>) {
    let program = if command_exists_on_path("pwsh") {
        "pwsh"
    } else {
        "powershell"
    };
    (
        program,
        vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            command.to_string(),
        ],
    )
}

fn command_exists_on_path(program: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };

    #[cfg(windows)]
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| ext.to_ascii_lowercase())
        .collect();

    for dir in std::env::split_paths(&path_var) {
        if dir.join(program).is_file() {
            return true;
        }
        #[cfg(windows)]
        for ext in &exts {
            if dir.join(format!("{program}{ext}")).is_file() {
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
fn attach_kill_on_close_job(child: &tokio::process::Child) -> Option<win32job::Job> {
    let raw_handle = child.raw_handle()?;
    let job = match win32job::Job::create() {
        Ok(job) => job,
        Err(err) => {
            tracing::warn!("failed to create win32 job object: {err}");
            return None;
        }
    };
    let mut info = match job.query_extended_limit_info() {
        Ok(info) => info,
        Err(err) => {
            tracing::warn!("failed to query win32 job limit info: {err}");
            return None;
        }
    };
    info.limit_kill_on_job_close();
    if let Err(err) = job.set_extended_limit_info(&info) {
        tracing::warn!("failed to configure KILL_ON_JOB_CLOSE: {err}");
        return None;
    }
    if let Err(err) = job.assign_process(raw_handle as isize) {
        tracing::debug!("failed to assign child process to win32 job object: {err}");
        return None;
    }
    Some(job)
}

async fn read_stream_capped<R: AsyncRead + Unpin>(mut reader: R, cap: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if buf.len() < cap {
                    let keep = (cap - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..keep]);
                }
            }
        }
    }
    buf
}

async fn collect_stream(task: Option<tokio::task::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    let Some(mut handle) = task else {
        return Vec::new();
    };
    match tokio::time::timeout(PIPE_DRAIN_GRACE, &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            handle.abort();
            Vec::new()
        }
    }
}

fn abort_task(task: Option<tokio::task::JoinHandle<Vec<u8>>>) {
    if let Some(handle) = task {
        handle.abort();
    }
}
