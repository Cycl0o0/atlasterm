// SPDX-License-Identifier: AGPL-3.0-only
//! API keys of HERE and TomTom: loading, format validation and redaction.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    #[error("cannot read key file {path}: {message}")]
    Unreadable { path: String, message: String },
    #[error("key file {0} is empty")]
    Empty(String),
    #[error("key file {path} still contains the example placeholder; put your own {service} API key in it")]
    Placeholder { path: String, service: &'static str },
    #[error("the {service} API key is malformed: {reason}")]
    Malformed { service: &'static str, reason: &'static str },
}

/// A syntactically plausible API key. `Debug` and `Display` never reveal it.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(Arc<str>);

impl ApiKey {
    /// Validates the key's format without contacting the service: HERE and
    /// TomTom keys are 32 to 43 letters, digits, `-` and `_`, ArcGIS keys
    /// are near 300 characters and have dots too. Anything of that kind
    /// between 16 and 1024 characters is accepted.
    pub fn parse(raw: &str, service: &'static str) -> Result<Self, KeyError> {
        let key = raw.trim().trim_start_matches('\u{feff}');
        let malformed = |reason| Err(KeyError::Malformed { service, reason });
        if key.is_empty() {
            return malformed("it is empty");
        }
        if key.chars().any(char::is_whitespace) {
            return malformed("it contains whitespace");
        }
        if !key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
            return malformed("it contains characters other than letters, digits, -, _ and .");
        }
        if key.len() < 16 {
            return malformed("it is too short");
        }
        if key.len() > 1024 {
            return malformed("it is too long");
        }
        Ok(Self(Arc::from(key)))
    }

    /// Reads a key file: the first line that is neither blank nor a `#`
    /// comment holds the key.
    pub fn from_file(path: &Path, service: &'static str) -> Result<Self, KeyError> {
        let display = path.display().to_string();
        let text = std::fs::read_to_string(path)
            .map_err(|e| KeyError::Unreadable { path: display.clone(), message: e.to_string() })?;
        let line = text
            .lines()
            .map(|l| l.trim().trim_start_matches('\u{feff}'))
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or_else(|| KeyError::Empty(display.clone()))?;
        if line.starts_with("your_") {
            return Err(KeyError::Placeholder { path: display, service });
        }
        Self::parse(line, service)
    }

    /// The raw key, for building requests only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// `text` without the key, should a service have repeated it.
    pub(crate) fn scrub(&self, text: &str) -> String {
        text.replace(&*self.0, &self.redacted())
    }

    /// `ab…wxyz`: enough to tell keys apart without disclosing them.
    pub fn redacted(&self) -> String {
        let tail: String = self.0.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        format!("{}…{tail}", &self.0[..2])
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ApiKey({})", self.redacted())
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Zx3kQ9-a_bCdEfGhIjKlMnOpQrStUvWxYz012345678";

    #[test]
    fn accepts_keys_and_never_prints_them() {
        let key = ApiKey::parse(&format!("  {SAMPLE}\n"), "HERE").unwrap();
        assert_eq!(key.expose(), SAMPLE);
        assert_eq!(key.redacted(), "Zx…5678");
        assert_eq!(format!("{key} {key:?}"), "Zx…5678 ApiKey(Zx…5678)");
        // TomTom keys are 32 letters and digits.
        assert!(ApiKey::parse("AbCdEfGhIjKlMnOpQrStUvWxYz012345", "TomTom").is_ok());
    }

    #[test]
    fn rejects_malformed_keys() {
        for (raw, reason) in [
            ("", "empty"),
            ("abc def ghi jkl mno pqr", "whitespace"),
            ("abcdefghijklmnop?key=1", "characters"),
            ("short", "too short"),
        ] {
            let err = ApiKey::parse(raw, "HERE").unwrap_err().to_string();
            assert!(err.contains(reason) && err.contains("HERE"), "{raw:?}: {err}");
        }
        assert!(ApiKey::parse(&"a".repeat(1025), "HERE").is_err());
        // ArcGIS keys are long and have dots.
        let arcgis = format!("AAPT{}", "aB3-_.".repeat(47));
        let key = ApiKey::parse(&arcgis, "Esri").unwrap();
        assert_eq!(key.redacted(), "AA…3-_.");
        // A service that repeats the key does not get it shown.
        assert_eq!(key.scrub(&format!("token {arcgis} is invalid")), "token AA…3-_. is invalid");
    }

    #[test]
    fn reads_key_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("here.api");
        std::fs::write(&path, format!("# my key\n\n{SAMPLE}\n")).unwrap();
        assert_eq!(ApiKey::from_file(&path, "HERE").unwrap().expose(), SAMPLE);
        std::fs::write(&path, "your_here_api_key\n").unwrap();
        assert!(matches!(ApiKey::from_file(&path, "HERE"), Err(KeyError::Placeholder { .. })));
        std::fs::write(&path, "# nothing\n").unwrap();
        assert!(matches!(ApiKey::from_file(&path, "HERE"), Err(KeyError::Empty(_))));
        assert!(matches!(ApiKey::from_file(&dir.path().join("none"), "HERE"), Err(KeyError::Unreadable { .. })));
    }
}
