//! Output history shown above the input line. It holds at most
//! [`MAX_LINES`] lines or [`MAX_BYTES`] of text, whichever is smaller, and drops
//! the oldest lines first. Text is sanitized so that shown content cannot move
//! the cursor, rewrite other lines or change text direction.

use std::collections::VecDeque;

pub const MAX_LINES: usize = 2000;
pub const MAX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// The prompt and the line the user typed.
    Input,
    Output,
    /// A failure, refusal or unknown command; drawn with its own marker.
    Error,
    /// A status such as an interruption, which is not a success.
    Notice,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

#[derive(Default)]
pub struct Scrollback {
    lines: VecDeque<Line>,
    bytes: usize,
    /// Rows scrolled up from the bottom: lines, or screen rows when the
    /// caller scrolls by wrapped rows with [`Scrollback::scroll_up_to`].
    offset: usize,
}

impl Scrollback {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `text`, one line per `\n`, after sanitizing it. Only the newest
    /// [`MAX_LINES`] parts are looked at, and each line is cut to
    /// [`MAX_BYTES`] before and after sanitizing, so one push stays bounded.
    pub fn push(&mut self, kind: LineKind, text: &str) {
        let parts: Vec<&str> = text.rsplit('\n').take(MAX_LINES).collect();
        for part in parts.into_iter().rev() {
            let mut bytes_left = MAX_BYTES;
            let text: String = sanitized_chars(truncate_str(part))
                .take_while(|ch| match bytes_left.checked_sub(ch.len_utf8()) {
                    Some(remaining) => {
                        bytes_left = remaining;
                        true
                    }
                    None => false,
                })
                .collect();
            self.bytes += text.len();
            self.lines.push_back(Line { kind, text });
            while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
                let dropped = self.lines.pop_front().expect("non-empty while over limit");
                self.bytes -= dropped.text.len();
            }
        }
        self.offset = 0;
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes = 0;
        self.offset = 0;
    }

    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &Line> {
        self.lines.iter()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn byte_len(&self) -> usize {
        self.bytes
    }

    /// Scrolls toward older lines, stopping when the oldest line is at the top
    /// of a view `view_rows` high.
    pub fn scroll_up(&mut self, rows: usize, view_rows: usize) {
        self.scroll_up_to(rows, self.lines.len().saturating_sub(view_rows));
    }

    /// Scrolls toward older rows, stopping at `max_offset` rows from the bottom.
    pub fn scroll_up_to(&mut self, rows: usize, max_offset: usize) {
        self.offset = self.offset.saturating_add(rows).min(max_offset);
    }

    /// Keeps the offset at or below `max_offset`, for when the view changes size.
    pub fn clamp_offset(&mut self, max_offset: usize) {
        self.offset = self.offset.min(max_offset);
    }

    /// Rows scrolled up from the bottom.
    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn scroll_down(&mut self, rows: usize) {
        self.offset = self.offset.saturating_sub(rows);
    }

    /// The `rows` lines that end `offset` lines above the newest line.
    pub fn visible(&self, rows: usize) -> Vec<&Line> {
        let end = self.lines.len().saturating_sub(self.offset);
        self.lines.range(end.saturating_sub(rows)..end).collect()
    }
}

fn truncate_str(text: &str) -> &str {
    let mut end = text.len().min(MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Shows only sizes, so shown text never reaches a log (design §5.4).
impl std::fmt::Debug for Scrollback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scrollback")
            .field("lines", &self.lines.len())
            .field("bytes", &self.bytes)
            .finish()
    }
}

/// Invisible, direction-changing and line-separating characters that could make
/// two different names look the same or move shown text: soft hyphen, Arabic
/// letter mark, zero-width and direction marks, embeddings and isolates, word
/// joiners, the byte order mark, interlinear annotations, U+2028/U+2029, the
/// grapheme joiner, variation selectors, tag characters and Hangul fillers.
pub fn is_hidden_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
    )
}

/// Replaces characters that a terminal would interpret instead of show.
/// C0 controls become Unicode Control Pictures, DEL becomes `␡`, and C1
/// controls and [`is_hidden_format`] characters become `U+FFFD`. A tab becomes
/// a space.
pub fn sanitize(text: &str) -> String {
    sanitized_chars(text).collect()
}

fn sanitized_chars(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars().map(|ch| match ch {
        '\t' => ' ',
        '\u{0}'..='\u{1f}' => char::from_u32(0x2400 + ch as u32).expect("control picture"),
        '\u{7f}' => '\u{2421}',
        '\u{80}'..='\u{9f}' => '\u{fffd}',
        _ if is_hidden_format(ch) => '\u{fffd}',
        _ => ch,
    })
}
