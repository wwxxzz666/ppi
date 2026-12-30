use ppi_core::ProviderError;

/// A single decoded Server-Sent Event payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    /// Complete event `data:` payload (multiple `data:` lines joined with `\n`).
    Data(String),
    /// The OpenAI-compatible `[DONE]` stream termination sentinel.
    Done,
}

/// Linear-time streaming UTF-8 SSE parser.
///
/// Buffers raw bytes until `\n` so multi-byte UTF-8 sequences and `\r\n` line endings
/// split across arbitrary chunk boundaries decode without errors or O(n^2) rescanning.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    read_pos: usize,
    scan_pos: usize,
    data_buf: String,
    has_data: bool,
    seen_first_line: bool,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next chunk of raw bytes and returns all complete SSE events parsed so far.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, ProviderError> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return Ok(out);
        }

        self.buf.extend_from_slice(chunk);

        while let Some(rel_nl) = self.buf[self.scan_pos..].iter().position(|&b| b == b'\n') {
            let nl_idx = self.scan_pos + rel_nl;
            let line_start = self.read_pos;
            self.read_pos = nl_idx + 1;
            self.scan_pos = self.read_pos;

            handle_line(
                &self.buf[line_start..nl_idx],
                &mut self.seen_first_line,
                &mut self.data_buf,
                &mut self.has_data,
                &mut out,
            )?;
        }

        self.scan_pos = self.buf.len();
        self.compact();
        Ok(out)
    }

    /// Flushes any trailing unterminated line and pending event at EOF.
    pub fn finish(&mut self) -> Result<Vec<SseEvent>, ProviderError> {
        let mut out = Vec::new();
        if self.read_pos < self.buf.len() {
            let start = self.read_pos;
            let end = self.buf.len();
            handle_line(
                &self.buf[start..end],
                &mut self.seen_first_line,
                &mut self.data_buf,
                &mut self.has_data,
                &mut out,
            )?;
            self.buf.clear();
            self.read_pos = 0;
            self.scan_pos = 0;
        }
        dispatch_event(&mut self.data_buf, &mut self.has_data, &mut out);
        Ok(out)
    }

    fn compact(&mut self) {
        if self.read_pos == self.buf.len() {
            self.buf.clear();
            self.read_pos = 0;
            self.scan_pos = 0;
        } else if self.read_pos >= 8192 && self.read_pos * 2 >= self.buf.len() {
            self.buf.drain(..self.read_pos);
            self.scan_pos -= self.read_pos;
            self.read_pos = 0;
        }
    }
}

fn handle_line(
    raw: &[u8],
    seen_first_line: &mut bool,
    data_buf: &mut String,
    has_data: &mut bool,
    out: &mut Vec<SseEvent>,
) -> Result<(), ProviderError> {
    let line_bytes = raw.strip_suffix(b"\r").unwrap_or(raw);
    let mut line = std::str::from_utf8(line_bytes)
        .map_err(|e| ProviderError::Stream(format!("Invalid UTF-8 in SSE stream: {e}")))?;

    if !*seen_first_line {
        *seen_first_line = true;
        if let Some(stripped) = line.strip_prefix('\u{feff}') {
            line = stripped;
        }
    }

    if line.is_empty() {
        dispatch_event(data_buf, has_data, out);
        return Ok(());
    }

    if line.starts_with(':') {
        return Ok(());
    }

    let (field, value) = match line.split_once(':') {
        Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
        None => (line, ""),
    };

    if field == "data" {
        if *has_data {
            data_buf.push('\n');
        }
        data_buf.push_str(value);
        *has_data = true;
    }

    Ok(())
}

fn dispatch_event(data_buf: &mut String, has_data: &mut bool, out: &mut Vec<SseEvent>) {
    if !*has_data {
        return;
    }
    let data = std::mem::take(data_buf);
    *has_data = false;

    if data.trim() == "[DONE]" {
        out.push(SseEvent::Done);
    } else {
        out.push(SseEvent::Data(data));
    }
}
