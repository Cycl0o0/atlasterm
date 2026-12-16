// SPDX-License-Identifier: AGPL-3.0-only
//! Small, dependency-light helpers shared across the application.

pub mod clipboard;
pub mod coords;
pub mod countries;
pub mod format;
pub mod geodesy;

pub use coords::LatLon;

/// Text received from a service, made safe to display: control characters
/// (which could otherwise inject terminal escape sequences) are removed and
/// surrounding whitespace is trimmed.
pub fn plain_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

/// A message made safe to print on a terminal: as [`plain_text`], but the
/// line breaks of a message of several lines are kept.
pub fn printable(text: &str) -> String {
    text.chars().filter(|c| *c == '\n' || !c.is_control()).collect::<String>().trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_text_drops_control_characters() {
        assert_eq!(super::plain_text(" Caf\u{1b}[31mé\u{7}\n "), "Caf[31mé");
        assert_eq!(super::plain_text("Bègles"), "Bègles");
        assert_eq!(super::printable("no token\u{1b}]0;x\u{7}\nCreate a file\r\n"), "no token]0;x\nCreate a file");
    }
}
