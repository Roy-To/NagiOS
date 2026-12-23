use nagi_localization::Locale;

use crate::commands::{lookup, Category, CommandId, CommandSpec, Lookup, COMMANDS};
use crate::input::{is_accepted_line, History, InputLine};
use crate::messages::{format, text};
use crate::parse::{parse_line, ParseError};
use crate::scrollback::{LineKind, Scrollback};

pub const PROMPT: &str = "nsh> ";
/// Scrollback rows shown until the screen sets its own size.
const DEFAULT_VIEW_ROWS: usize = 20;

/// Keys Terminal understands. Text other than printable ASCII is refused until
/// the shared input method path exists (design D-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    CtrlC,
    CtrlL,
    PageUp,
    PageDown,
}

/// How a submitted line ended. Only `Succeeded` is a success (`TERM-008`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    Unknown,
    Interrupted,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ready,
    Exited { code: i32 },
}

pub struct Terminal {
    locale: Locale,
    scrollback: Scrollback,
    input: InputLine,
    history: History,
    state: State,
    view_rows: usize,
}

impl Terminal {
    pub fn new(locale: Locale) -> Self {
        Self {
            locale,
            scrollback: Scrollback::new(),
            input: InputLine::new(),
            history: History::new(),
            state: State::Ready,
            view_rows: DEFAULT_VIEW_ROWS,
        }
    }

    /// Sets how many scrollback rows the screen shows; Page Up/Down move by it.
    pub fn set_view_rows(&mut self, rows: usize) {
        self.view_rows = rows.max(1);
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn scrollback(&self) -> &Scrollback {
        &self.scrollback
    }

    pub fn input(&self) -> &InputLine {
        &self.input
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Applies one key. Returns the outcome when a command finished.
    pub fn handle_key(&mut self, key: Key) -> Option<Outcome> {
        if self.state != State::Ready {
            return None;
        }
        match key {
            Key::Char(ch) => {
                self.input.insert(ch);
            }
            Key::Backspace => self.input.backspace(),
            Key::Left => self.input.left(),
            Key::Right => self.input.right(),
            Key::Up => {
                if let Some(line) = self.history.older(self.input.text()) {
                    self.input.set(&line);
                }
            }
            Key::Down => {
                if let Some(line) = self.history.newer() {
                    self.input.set(&line);
                }
            }
            Key::PageUp => self.scrollback.scroll_up(self.view_rows, self.view_rows),
            Key::PageDown => self.scrollback.scroll_down(self.view_rows),
            Key::CtrlL => self.scrollback.clear(),
            Key::CtrlC => {
                self.history.stop_browsing();
                if self.input.take().is_empty() {
                    // Nothing is running and nothing was typed.
                    return None;
                }
                self.notice("terminal.notice.interrupted");
                return Some(Outcome::Interrupted);
            }
            Key::Enter => {
                let line = self.input.take();
                return self.submit(&line);
            }
        }
        None
    }

    /// Runs one line. An empty line returns `None` and only shows the prompt.
    pub fn submit(&mut self, line: &str) -> Option<Outcome> {
        if self.state != State::Ready {
            return None;
        }
        if !is_accepted_line(line) {
            // `submit` is public, so it applies the keyboard path's rules too.
            let key = if line.len() > crate::parse::MAX_INPUT_BYTES {
                "terminal.error.input_too_long"
            } else {
                "terminal.error.unsupported_character"
            };
            self.error(text(self.locale, key));
            return Some(Outcome::Failed);
        }
        self.scrollback
            .push(LineKind::Input, &format!("{PROMPT}{line}"));
        self.history.record(line);
        let words = match parse_line(line) {
            Ok(words) if words.is_empty() => return None,
            Ok(words) => words,
            Err(error) => {
                self.parse_error(error);
                return Some(Outcome::Failed);
            }
        };
        Some(match lookup(&words) {
            Lookup::Unknown => {
                self.error(&format(
                    self.locale,
                    "terminal.error.unknown_command",
                    &words[0],
                ));
                Outcome::Unknown
            }
            Lookup::Found { spec, args } => self.run(spec, args),
        })
    }

    fn run(&mut self, spec: &'static CommandSpec, args: &[String]) -> Outcome {
        if spec.category != Category::Basic {
            // Workspace and diagnostics commands are connected in later units
            // (design §7). Until then they fail instead of pretending to work.
            self.error(&format(
                self.locale,
                "terminal.error.not_available",
                spec.name,
            ));
            return Outcome::Failed;
        }
        if spec.id != CommandId::Echo && !args.is_empty() {
            self.error(&format(
                self.locale,
                "terminal.error.unexpected_arguments",
                spec.name,
            ));
            return Outcome::Failed;
        }
        match spec.id {
            CommandId::Echo => self.scrollback.push(LineKind::Output, &args.join(" ")),
            CommandId::Clear => self.scrollback.clear(),
            CommandId::Help => self.help(),
            CommandId::History => self.show_history(),
            CommandId::Exit => {
                self.state = State::Exited { code: 0 };
                return Outcome::Exited;
            }
            _ => unreachable!("only basic commands reach here"),
        }
        Outcome::Succeeded
    }

    fn help(&mut self) {
        self.scrollback
            .push(LineKind::Output, text(self.locale, "terminal.help.header"));
        // Only commands that run in this version are listed.
        for spec in COMMANDS
            .iter()
            .filter(|spec| spec.category == Category::Basic)
        {
            let line = format!("{:<22}{}", spec.name, text(self.locale, spec.summary_key));
            self.scrollback.push(LineKind::Output, &line);
        }
    }

    fn show_history(&mut self) {
        let lines: Vec<String> = self
            .history
            .entries()
            .enumerate()
            .map(|(n, entry)| format!("{:>5}  {entry}", n + 1))
            .collect();
        if lines.is_empty() {
            self.scrollback.push(
                LineKind::Output,
                text(self.locale, "terminal.history.empty"),
            );
        }
        for line in lines {
            self.scrollback.push(LineKind::Output, &line);
        }
    }

    fn parse_error(&mut self, error: ParseError) {
        let message = match error {
            ParseError::TooLong => text(self.locale, "terminal.error.input_too_long").to_owned(),
            ParseError::TooManyWords => {
                text(self.locale, "terminal.error.too_many_words").to_owned()
            }
            ParseError::UnclosedQuote => {
                text(self.locale, "terminal.error.unclosed_quote").to_owned()
            }
            ParseError::UnsupportedCharacter => {
                text(self.locale, "terminal.error.unsupported_character").to_owned()
            }
            ParseError::ControlCharacter => {
                text(self.locale, "terminal.error.control_character").to_owned()
            }
            ParseError::UnsupportedOperator(op) => format(
                self.locale,
                "terminal.error.unsupported_operator",
                &op.to_string(),
            ),
        };
        self.error(&message);
    }

    fn error(&mut self, message: &str) {
        self.scrollback.push(LineKind::Error, message);
    }

    fn notice(&mut self, key: &str) {
        self.scrollback
            .push(LineKind::Notice, text(self.locale, key));
    }
}
