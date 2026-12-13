// SPDX-License-Identifier: AGPL-3.0-only
//! Single-line text editor used by search and form fields.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextInput {
    text: String,
    /// Cursor position as a char index.
    cursor: usize,
}

/// What a key did to the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    Changed,
    Moved,
    Submit,
    Cancel,
    Ignored,
}

impl TextInput {
    pub fn with_text(text: &str) -> Self {
        Self { text: text.to_owned(), cursor: text.chars().count() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn set(&mut self, text: &str) {
        *self = Self::with_text(text);
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.text.char_indices().nth(char_index).map_or(self.text.len(), |(i, _)| i)
    }

    /// Display width of the text before the cursor (for placing the
    /// terminal cursor).
    pub fn cursor_width(&self) -> usize {
        self.text[..self.byte_index(self.cursor)].width()
    }

    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars().filter(|c| !c.is_control()) {
            let at = self.byte_index(self.cursor);
            self.text.insert(at, c);
            self.cursor += 1;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> InputOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Enter => InputOutcome::Submit,
            KeyCode::Esc => InputOutcome::Cancel,
            KeyCode::Char('u') if ctrl => {
                self.clear();
                InputOutcome::Changed
            }
            KeyCode::Char('w') if ctrl => {
                let before: Vec<char> = self.text.chars().take(self.cursor).collect();
                let mut start = before.len();
                while start > 0 && before[start - 1].is_whitespace() {
                    start -= 1;
                }
                while start > 0 && !before[start - 1].is_whitespace() {
                    start -= 1;
                }
                let (a, b) = (self.byte_index(start), self.byte_index(self.cursor));
                self.text.replace_range(a..b, "");
                self.cursor = start;
                InputOutcome::Changed
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                InputOutcome::Moved
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = len;
                InputOutcome::Moved
            }
            KeyCode::Char(c) if !ctrl => {
                self.insert_str(&c.to_string());
                InputOutcome::Changed
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let a = self.byte_index(self.cursor - 1);
                let b = self.byte_index(self.cursor);
                self.text.replace_range(a..b, "");
                self.cursor -= 1;
                InputOutcome::Changed
            }
            KeyCode::Delete if self.cursor < len => {
                let a = self.byte_index(self.cursor);
                let b = self.byte_index(self.cursor + 1);
                self.text.replace_range(a..b, "");
                InputOutcome::Changed
            }
            KeyCode::Left if self.cursor > 0 => {
                self.cursor -= 1;
                InputOutcome::Moved
            }
            KeyCode::Right if self.cursor < len => {
                self.cursor += 1;
                InputOutcome::Moved
            }
            KeyCode::Home => {
                self.cursor = 0;
                InputOutcome::Moved
            }
            KeyCode::End => {
                self.cursor = len;
                InputOutcome::Moved
            }
            _ => InputOutcome::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn edits_unicode_text() {
        let mut input = TextInput::default();
        for c in "Bègles".chars() {
            input.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(input.text(), "Bègles");
        input.handle_key(key(KeyCode::Left));
        input.handle_key(key(KeyCode::Left));
        input.handle_key(key(KeyCode::Left));
        input.handle_key(key(KeyCode::Left));
        input.handle_key(key(KeyCode::Backspace));
        assert_eq!(input.text(), "Bgles");
        input.handle_key(key(KeyCode::Char('é')));
        assert_eq!(input.text(), "Bégles");
        assert_eq!(input.cursor_width(), 2);
        input.handle_key(key(KeyCode::Delete));
        assert_eq!(input.text(), "Béles");
        input.handle_key(key(KeyCode::End));
        assert_eq!(input.handle_key(key(KeyCode::Right)), InputOutcome::Ignored);
    }

    #[test]
    fn shortcuts() {
        let mut input = TextInput::with_text("rue sainte catherine");
        assert_eq!(input.handle_key(ctrl('w')), InputOutcome::Changed);
        assert_eq!(input.text(), "rue sainte ");
        input.handle_key(ctrl('a'));
        input.insert_str("12 ");
        assert_eq!(input.text(), "12 rue sainte ");
        assert_eq!(input.handle_key(ctrl('u')), InputOutcome::Changed);
        assert!(input.is_empty());
        assert_eq!(input.handle_key(key(KeyCode::Enter)), InputOutcome::Submit);
        assert_eq!(input.handle_key(key(KeyCode::Esc)), InputOutcome::Cancel);
        input.insert_str("a\u{7}b\nc");
        assert_eq!(input.text(), "abc", "control characters from pastes are dropped");
    }
}
