use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::SessionError;
use crate::format::{SESSION_VERSION, SessionEntry, SessionHeader};

pub(crate) struct LoadedSessionFile {
    pub header: SessionHeader,
    pub entries: Vec<SessionEntry>,
    pub corrupt_tail_offset: Option<u64>,
    pub valid_ends_with_newline: bool,
}

pub(crate) fn write_new_header(path: &Path, header: &SessionHeader) -> Result<(), SessionError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(header)?;
    line.push('\n');

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(line.as_bytes())?;
    file.flush()?;
    Ok(())
}

pub(crate) fn append_entry_line(
    path: &Path,
    entry: &SessionEntry,
    corrupt_tail_offset: &mut Option<u64>,
    valid_ends_with_newline: &mut bool,
) -> Result<(), SessionError> {
    let mut line = serde_json::to_string(entry)?;
    line.push('\n');

    if let Some(offset) = *corrupt_tail_offset {
        let mut file = OpenOptions::new().write(true).open(path)?;
        file.set_len(offset)?;
        file.seek(SeekFrom::End(0))?;
        if !*valid_ends_with_newline {
            file.write_all(b"\n")?;
        }
        file.write_all(line.as_bytes())?;
        file.flush()?;
        *corrupt_tail_offset = None;
        *valid_ends_with_newline = true;
    } else {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        if !*valid_ends_with_newline {
            file.write_all(b"\n")?;
        }
        file.write_all(line.as_bytes())?;
        file.flush()?;
        *valid_ends_with_newline = true;
    }
    Ok(())
}

pub(crate) fn read_session_file(path: &Path) -> Result<LoadedSessionFile, SessionError> {
    let raw = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(SessionError::NotFound(path.display().to_string()));
        }
        Err(err) => return Err(SessionError::Io(err)),
    };

    let slices = collect_non_empty_lines(&raw);
    let Some((header_line, rest)) = slices.split_first() else {
        return Err(SessionError::InvalidHeader(
            "session file is empty".to_string(),
        ));
    };

    let header_str = std::str::from_utf8(header_line.trimmed)
        .map_err(|e| SessionError::InvalidHeader(format!("non-utf8 header: {e}")))?;
    let header: SessionHeader = serde_json::from_str(header_str)
        .map_err(|e| SessionError::InvalidHeader(e.to_string()))?;
    if header.version == 0 || header.version > SESSION_VERSION {
        return Err(SessionError::InvalidHeader(format!(
            "unsupported session version {}",
            header.version
        )));
    }

    let mut entries = Vec::with_capacity(rest.len());
    let mut valid_end = header_line.end_offset;
    let mut valid_ends_with_newline = header_line.ended_with_newline;
    let mut corrupt_tail_offset = None;

    for (idx, slice) in rest.iter().enumerate() {
        let is_last = idx + 1 == rest.len();
        match parse_entry_bytes(slice.trimmed) {
            Ok(entry) => {
                entries.push(entry);
                valid_end = slice.end_offset;
                valid_ends_with_newline = slice.ended_with_newline;
            }
            Err(err) if is_last => {
                tracing::warn!(
                    path = %path.display(),
                    line = slice.line_number,
                    error = %err,
                    "ignoring truncated or corrupt trailing session entry"
                );
                corrupt_tail_offset = Some(valid_end as u64);
            }
            Err(err) => return Err(err),
        }
    }

    Ok(LoadedSessionFile {
        header,
        entries,
        corrupt_tail_offset,
        valid_ends_with_newline,
    })
}

pub(crate) fn sanitize_cwd(cwd: &Path) -> String {
    let raw = cwd.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let mut normalized = stripped.to_string();

    if cfg!(windows) {
        let bytes = normalized.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let lower = (bytes[0] as char).to_ascii_lowercase();
            normalized.replace_range(0..1, &lower.to_string());
        }
    }

    let mut out = String::with_capacity(normalized.len());
    let mut prev_dash = false;
    for ch in normalized.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }

    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "root".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn collapse_and_truncate(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

struct LineSlice<'a> {
    line_number: usize,
    trimmed: &'a [u8],
    end_offset: usize,
    ended_with_newline: bool,
}

fn collect_non_empty_lines(raw: &[u8]) -> Vec<LineSlice<'_>> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut line_number = 0usize;

    while start < raw.len() {
        line_number += 1;
        let (end_offset, ended_with_newline, content) =
            match raw[start..].iter().position(|&b| b == b'\n') {
                Some(rel) => (start + rel + 1, true, &raw[start..start + rel]),
                None => (raw.len(), false, &raw[start..]),
            };
        let trimmed = trim_ascii_whitespace(content);
        if !trimmed.is_empty() {
            lines.push(LineSlice {
                line_number,
                trimmed,
                end_offset,
                ended_with_newline,
            });
        }
        start = end_offset;
    }

    lines
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |idx| idx + 1);
    &bytes[start..end]
}

fn parse_entry_bytes(bytes: &[u8]) -> Result<SessionEntry, SessionError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| SessionError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))?;
    Ok(serde_json::from_str::<SessionEntry>(text)?)
}
