use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const MAX_SRC_LINES: usize = 450;

const FORBIDDEN_CORE_DEPS: &[&str] = &[
    "reqwest",
    "clap",
    "ratatui",
    "crossterm",
    "ppi-providers",
    "ppi-tools",
    "ppi-cli",
];

fn main() -> ExitCode {
    let arg = std::env::args().nth(1).unwrap_or_else(|| "check".to_string());
    let root = workspace_root();

    let result = match arg.as_str() {
        "structure" => check_structure(&root),
        "check" => check_structure(&root)
            .and_then(|()| run_cargo(&root, &["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]))
            .and_then(|()| run_cargo(&root, &["test", "--workspace"])),
        other => Err(format!("Unknown xtask command '{other}'. Use 'check' or 'structure'.")),
    };

    match result {
        Ok(()) => {
            println!("xtask {arg}: OK");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("xtask {arg} FAILED:\n{err}");
            ExitCode::FAILURE
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must sit directly under workspace root")
        .to_path_buf()
}

fn check_structure(root: &Path) -> Result<(), String> {
    let mut violations = Vec::new();
    let crates_dir = root.join("crates");

    if crates_dir.is_dir() {
        check_src_line_limits(&crates_dir, root, &mut violations)?;
    }
    check_core_layering(&crates_dir.join("ppi-core/Cargo.toml"), &mut violations)?;

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("\n"))
    }
}

fn check_src_line_limits(
    crates_dir: &Path,
    root: &Path,
    violations: &mut Vec<String>,
) -> Result<(), String> {
    for entry in fs::read_dir(crates_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src_dir = entry.path().join("src");
        if src_dir.is_dir() {
            walk_rs_files(&src_dir, &mut |path| {
                let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
                let lines = content.lines().count();
                if lines > MAX_SRC_LINES {
                    let rel = path.strip_prefix(root).unwrap_or(path);
                    violations.push(format!(
                        "File size limit exceeded: {} has {lines} lines (max {MAX_SRC_LINES})",
                        rel.display()
                    ));
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn walk_rs_files(dir: &Path, visit: &mut impl FnMut(&Path) -> Result<(), String>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            walk_rs_files(&path, visit)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            visit(&path)?;
        }
    }
    Ok(())
}

fn check_core_layering(core_cargo: &Path, violations: &mut Vec<String>) -> Result<(), String> {
    if !core_cargo.exists() {
        return Ok(());
    }
    let content = fs::read_to_string(core_cargo).map_err(|e| e.to_string())?;
    let mut in_deps = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]";
            continue;
        }
        if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((dep, _)) = trimmed.split_once('=') {
            let dep_name = dep.trim();
            if FORBIDDEN_CORE_DEPS.contains(&dep_name) {
                violations.push(format!(
                    "Layering violation: ppi-core must not depend on '{dep_name}'"
                ));
            }
        }
    }
    Ok(())
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), String> {
    println!("==> cargo {}", args.join(" "));
    let status = Command::new("cargo")
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|e| format!("Failed to launch cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} exited with {status}", args.join(" ")))
    }
}
