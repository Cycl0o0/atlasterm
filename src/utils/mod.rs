// SPDX-License-Identifier: AGPL-3.0-only
//! Small, dependency-light helpers shared across the application.

pub mod clipboard;
pub mod coords;
pub mod format;
pub mod geodesy;

pub use coords::LatLon;

/// Text received from a service, made safe to display: control characters
/// (which could otherwise inject terminal escape sequences) are removed and
/// surrounding whitespace is trimmed.
pub fn plain_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_text_drops_control_characters() {
        assert_eq!(super::plain_text(" Caf\u{1b}[31mé\u{7}\n "), "Caf[31mé");
        assert_eq!(super::plain_text("Bègles"), "Bègles");
    }
}
