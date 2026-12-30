use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use tracing::warn;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Discover `SKILL.md` files from:
/// 1. `<cwd>/.ppi/skills/*/SKILL.md` (highest precedence)
/// 2. `<cwd>/.agents/skills/*/SKILL.md`
/// 3. `<ppi_home>/skills/*/SKILL.md` (lowest precedence)
///
/// Deduplicated by skill name (innermost wins), returned sorted by skill name.
pub fn discover_skills(cwd: &Path, ppi_home: Option<&Path>) -> Vec<SkillMeta> {
    let mut search_roots = vec![
        cwd.join(".ppi").join("skills"),
        cwd.join(".agents").join("skills"),
    ];
    if let Some(home) = ppi_home {
        search_roots.push(home.join("skills"));
    }

    let mut seen_names = HashSet::new();
    let mut skills = Vec::new();

    for root in search_roots {
        if !root.is_dir() {
            continue;
        }
        for skill_file in collect_skill_files(&root) {
            match parse_skill_file(&skill_file) {
                Ok(meta) => {
                    if seen_names.insert(meta.name.clone()) {
                        skills.push(meta);
                    }
                }
                Err(err) => {
                    warn!(path = %skill_file.display(), error = %err, "skipping unreadable skill");
                }
            }
        }
    }

    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Format a concise `<skills>` index block for injection into the system prompt.
pub fn format_skills_index(skills: &[SkillMeta], cwd: &Path) -> String {
    if skills.is_empty() {
        return String::new();
    }

    let mut out = String::from(
        "<skills>\n\
         The following skills provide specialized instructions. When a task matches a skill, \
         use the `read` tool on demand to load its full SKILL.md file:\n",
    );
    for skill in skills {
        let display_path = skill
            .path
            .strip_prefix(cwd)
            .unwrap_or(&skill.path)
            .display();
        let _ = writeln!(
            out,
            "- {}: {} (path: {})",
            skill.name, skill.description, display_path
        );
    }
    out.push_str("</skills>");
    out
}

fn collect_skill_files(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();

    dirs.into_iter()
        .map(|dir| dir.join("SKILL.md"))
        .filter(|file| file.is_file())
        .collect()
}

fn parse_skill_file(path: &Path) -> std::io::Result<SkillMeta> {
    let raw = fs::read_to_string(path)?;
    let content = raw.strip_prefix('\u{feff}').unwrap_or(&raw);

    let (frontmatter, body) = split_frontmatter(content);
    let mut name = None;
    let mut description = None;

    if let Some(fm) = frontmatter {
        let (parsed_name, parsed_desc) = parse_frontmatter_fields(fm);
        name = parsed_name;
        description = parsed_desc;
    }

    let fallback_name = path
        .parent()
        .and_then(|dir| dir.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("unnamed-skill")
        .to_string();

    let final_name = name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name);

    let final_desc = description
        .filter(|s| !s.trim().is_empty())
        .or_else(|| first_body_summary(body))
        .unwrap_or_else(|| "No description provided.".to_string());

    Ok(SkillMeta {
        name: final_name,
        description: final_desc,
        path: path.to_path_buf(),
    })
}

fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let mut lines = content.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, content);
    };
    if first.trim() != "---" {
        return (None, content);
    }

    let start_offset = first.len();
    let mut offset = start_offset;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            let fm = &content[start_offset..offset];
            let rest = &content[offset + line.len()..];
            return (Some(fm), rest);
        }
        offset += line.len();
    }

    (None, content)
}

fn parse_frontmatter_fields(fm: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut description = None;
    let lines: Vec<&str> = fm.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let key = key.trim();
            let val = val.trim();
            let resolved = if matches!(val, "|" | ">" | "|-" | ">-") {
                let mut block = Vec::new();
                i += 1;
                while i < lines.len()
                    && (lines[i].starts_with(' ') || lines[i].starts_with('\t') || lines[i].trim().is_empty())
                {
                    let piece = lines[i].trim();
                    if !piece.is_empty() {
                        block.push(piece);
                    }
                    i += 1;
                }
                block.join(" ")
            } else {
                i += 1;
                strip_quotes(val).to_string()
            };

            match key {
                "name" => name = Some(resolved),
                "description" => description = Some(resolved),
                _ => {}
            }
        } else {
            i += 1;
        }
    }

    (name, description)
}

fn strip_quotes(val: &str) -> &str {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
    {
        &val[1..val.len() - 1]
    } else {
        val
    }
}

fn first_body_summary(body: &str) -> Option<String> {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToOwned::to_owned)
}
