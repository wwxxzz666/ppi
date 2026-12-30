use unicode_width::UnicodeWidthStr;

const COMMANDS_WITH_ARGS: &[&str] = &["/login", "/model", "/provider", "/resume", "/branch"];

/// Multi-line, Unicode-safe text input buffer with prompt history and slash completion.
#[derive(Debug, Clone)]
pub struct InputBuffer {
    lines: Vec<String>,
    cursor_row: usize,
    /// Character index (not byte offset) into `lines[cursor_row]`.
    cursor_col: usize,
    history: Vec<String>,
    history_idx: Option<usize>,
    draft_before_history: Option<String>,
}

impl Default for InputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl InputBuffer {
    /// Create an empty single-line input buffer.
    pub fn new() -> Self {
        Self {
            lines: vec![String::new()],
            cursor_row: 0,
            cursor_col: 0,
            history: Vec::new(),
            history_idx: None,
            draft_before_history: None,
        }
    }

    /// Return all lines currently in the buffer.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Return the full text joined with `\n`.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Return `true` when every line is empty.
    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(String::is_empty)
    }

    /// Return `(row, char_col)` cursor coordinates.
    pub fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// Return the terminal display width of text before the cursor on the active line.
    pub fn cursor_display_col(&self) -> usize {
        let line = &self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        UnicodeWidthStr::width(&line[..byte_idx])
    }

    /// Replace buffer contents with `text` and place cursor at the end.
    pub fn set_text(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n");
        let mut lines: Vec<String> = normalized.split('\n').map(String::from).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.cursor_row = lines.len() - 1;
        self.cursor_col = lines[self.cursor_row].chars().count();
        self.lines = lines;
    }

    /// Clear buffer contents and reset history browsing state.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.lines.push(String::new());
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.history_idx = None;
        self.draft_before_history = None;
    }

    /// Insert a single character at the cursor position.
    pub fn insert_char(&mut self, c: char) {
        if c == '\n' {
            self.insert_newline();
            return;
        }
        if c == '\r' {
            return;
        }
        self.exit_history_browse();
        let line = &mut self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        line.insert(byte_idx, c);
        self.cursor_col += 1;
    }

    /// Insert an arbitrary string (handling newlines safely).
    pub fn insert_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.insert_char(ch);
        }
    }

    /// Split the active line at the cursor, inserting a newline.
    pub fn insert_newline(&mut self) {
        self.exit_history_browse();
        let line = &mut self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        let tail = line.split_off(byte_idx);
        self.cursor_row += 1;
        self.cursor_col = 0;
        self.lines.insert(self.cursor_row, tail);
    }

    /// Delete the character immediately before the cursor (or join with previous line).
    pub fn backspace(&mut self) {
        self.exit_history_browse();
        if self.cursor_col > 0 {
            let line = &mut self.lines[self.cursor_row];
            let byte_idx = char_to_byte_idx(line, self.cursor_col - 1);
            line.remove(byte_idx);
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            let current = self.lines.remove(self.cursor_row);
            self.cursor_row -= 1;
            let prev_chars = self.lines[self.cursor_row].chars().count();
            self.lines[self.cursor_row].push_str(&current);
            self.cursor_col = prev_chars;
        }
    }

    /// Delete the character under the cursor (or join with the following line).
    pub fn delete(&mut self) {
        self.exit_history_browse();
        let line_len = self.lines[self.cursor_row].chars().count();
        if self.cursor_col < line_len {
            let line = &mut self.lines[self.cursor_row];
            let byte_idx = char_to_byte_idx(line, self.cursor_col);
            line.remove(byte_idx);
        } else if self.cursor_row + 1 < self.lines.len() {
            let next = self.lines.remove(self.cursor_row + 1);
            self.lines[self.cursor_row].push_str(&next);
        }
    }

    /// Move cursor one character left (wrapping to end of previous line).
    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.lines[self.cursor_row].chars().count();
        }
    }

    /// Move cursor one character right (wrapping to start of next line).
    pub fn move_right(&mut self) {
        let line_len = self.lines[self.cursor_row].chars().count();
        if self.cursor_col < line_len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    /// Move cursor up a line, or step backward through prompt history when on the first line.
    pub fn move_up(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            let len = self.lines[self.cursor_row].chars().count();
            self.cursor_col = self.cursor_col.min(len);
        } else {
            self.history_prev();
        }
    }

    /// Move cursor down a line, or step forward through prompt history when on the last line.
    pub fn move_down(&mut self) {
        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            let len = self.lines[self.cursor_row].chars().count();
            self.cursor_col = self.cursor_col.min(len);
        } else {
            self.history_next();
        }
    }

    /// Move cursor to the start of the active line.
    pub fn move_home(&mut self) {
        self.cursor_col = 0;
    }

    /// Move cursor to the end of the active line.
    pub fn move_end(&mut self) {
        self.cursor_col = self.lines[self.cursor_row].chars().count();
    }

    /// Push a submitted prompt into history (ignoring empty or consecutive duplicates).
    pub fn push_history(&mut self, entry: impl Into<String>) {
        let entry = entry.into();
        if entry.trim().is_empty() {
            return;
        }
        if self.history.last().is_some_and(|prev| prev == &entry) {
            return;
        }
        self.history.push(entry);
        self.history_idx = None;
        self.draft_before_history = None;
    }

    /// Return slash commands matching the current single-line `/prefix` input.
    pub fn matching_commands<'a>(
        &self,
        commands: &'a [(String, String)],
    ) -> Vec<&'a (String, String)> {
        if self.lines.len() != 1 {
            return Vec::new();
        }
        let raw = &self.lines[0];
        if !raw.starts_with('/') || raw.chars().any(char::is_whitespace) {
            return Vec::new();
        }
        let needle = raw.to_ascii_lowercase();
        commands
            .iter()
            .filter(|(cmd, _)| cmd.to_ascii_lowercase().starts_with(&needle))
            .collect()
    }

    /// Resolve the highlighted slash command when pressing `Enter` with the popup open.
    ///
    /// If the input is already an exact command match, returns that command; otherwise
    /// resolves the highlighted entry (`selected % matches.len()`).
    pub fn resolve_slash_command(
        &self,
        commands: &[(String, String)],
        selected: usize,
    ) -> Option<String> {
        let matches = self.matching_commands(commands);
        if matches.is_empty() {
            return None;
        }
        let raw_lower = self.lines[0].to_ascii_lowercase();
        if let Some((exact, _)) = matches
            .iter()
            .find(|(cmd, _)| cmd.to_ascii_lowercase() == raw_lower)
        {
            return Some(exact.clone());
        }
        Some(matches[selected % matches.len()].0.clone())
    }

    /// Apply the selected slash-command completion (Tab), returning `true` if updated.
    pub fn apply_completion(&mut self, commands: &[(String, String)], selected: usize) -> bool {
        let matches = self.matching_commands(commands);
        if matches.is_empty() {
            return false;
        }
        let idx = selected % matches.len();
        let cmd = &matches[idx].0;
        let completed = if COMMANDS_WITH_ARGS.contains(&cmd.as_str()) {
            format!("{cmd} ")
        } else {
            cmd.clone()
        };
        self.exit_history_browse();
        self.set_text(&completed);
        true
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_idx = match self.history_idx {
            None => {
                self.draft_before_history = Some(self.text());
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(idx) => idx - 1,
        };
        self.history_idx = Some(next_idx);
        let entry = self.history[next_idx].clone();
        self.set_text(&entry);
    }

    fn history_next(&mut self) {
        let Some(current) = self.history_idx else {
            return;
        };
        if current + 1 < self.history.len() {
            let next_idx = current + 1;
            self.history_idx = Some(next_idx);
            let entry = self.history[next_idx].clone();
            self.set_text(&entry);
        } else {
            self.history_idx = None;
            let draft = self.draft_before_history.take().unwrap_or_default();
            self.set_text(&draft);
        }
    }

    fn exit_history_browse(&mut self) {
        self.history_idx = None;
        self.draft_before_history = None;
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}
