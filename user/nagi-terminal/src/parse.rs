//! Splits one typed line into words. There is no glob, variable or command
//! expansion: quoted text is kept literally and shell operators are refused.
//! There is no backslash escaping either.

use crate::scrollback::is_hidden_format;

pub const MAX_INPUT_BYTES: usize = 4096;
pub const MAX_WORDS: usize = 64;

/// Characters that would mean a pipe, redirection, job, sequence, expansion or
/// escape in a POSIX shell. Terminal 0.2 supports none of them, so they are
/// refused unless quoted instead of being silently treated as plain text.
const OPERATORS: [char; 8] = ['|', '>', '<', ';', '&', '`', '$', '\\'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    TooLong,
    TooManyWords,
    UnclosedQuote,
    /// A control character, or an invisible or direction-changing character
    /// that would let two names look the same.
    ControlCharacter,
    UnsupportedOperator(char),
}

pub fn parse_line(line: &str) -> Result<Vec<String>, ParseError> {
    if line.len() > MAX_INPUT_BYTES {
        return Err(ParseError::TooLong);
    }
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        if (ch.is_control() && ch != '\t') || is_hidden_format(ch) {
            return Err(ParseError::ControlCharacter);
        }
        match quote {
            Some(open) if ch == open => quote = None,
            Some(_) => word.push(ch),
            None if ch == '\'' || ch == '"' => {
                quote = Some(ch);
                in_word = true;
            }
            None if ch.is_whitespace() => {
                if in_word {
                    if words.len() == MAX_WORDS {
                        return Err(ParseError::TooManyWords);
                    }
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            None if OPERATORS.contains(&ch) => return Err(ParseError::UnsupportedOperator(ch)),
            None => {
                word.push(ch);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err(ParseError::UnclosedQuote);
    }
    if in_word {
        if words.len() == MAX_WORDS {
            return Err(ParseError::TooManyWords);
        }
        words.push(word);
    }
    Ok(words)
}
