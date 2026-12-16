// SPDX-License-Identifier: AGPL-3.0-only
//! Mapbox access tokens: loading, format validation and redaction.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("cannot read token file {path}: {message}")]
    Unreadable { path: String, message: String },
    #[error("token file {0} is empty")]
    Empty(String),
    #[error("token file {0} still contains the example placeholder; put your own Mapbox token in it")]
    Placeholder(String),
    #[error(
        "the Mapbox token is malformed: {0}. Tokens look like pk.eyJ1Ijoi… \
         (copy it from https://account.mapbox.com/access-tokens/)"
    )]
    Malformed(&'static str),
}

/// Kind of token, from its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// `pk.`: public token, the right choice for AtlasTerm.
    Public,
    /// `sk.`: secret token; works, but should not be stored in client apps.
    Secret,
    /// `tk.`: temporary token.
    Temporary,
}

/// A syntactically valid Mapbox access token. `Debug` and `Display` never
/// reveal it.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(Arc<str>);

impl AccessToken {
    /// Validates the token format without contacting Mapbox.
    pub fn parse(raw: &str) -> Result<Self, TokenError> {
        let token = raw.trim().trim_start_matches('\u{feff}');
        if token.is_empty() {
            return Err(TokenError::Malformed("it is empty"));
        }
        if token.chars().any(char::is_whitespace) {
            return Err(TokenError::Malformed("it contains whitespace"));
        }
        let mut parts = token.split('.');
        let (Some(prefix), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(TokenError::Malformed("it must have three dot-separated parts"));
        };
        if !matches!(prefix, "pk" | "sk" | "tk") {
            return Err(TokenError::Malformed("it must start with pk., sk. or tk."));
        }
        let base64url = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !base64url(payload) || !base64url(signature) {
            return Err(TokenError::Malformed("it contains characters that are not base64url"));
        }
        if token.len() < 20 {
            return Err(TokenError::Malformed("it is too short"));
        }
        Ok(Self(Arc::from(token)))
    }

    /// Reads a token file: the first line that is neither blank nor a `#`
    /// comment holds the token.
    pub fn from_file(path: &Path) -> Result<Self, TokenError> {
        let display = path.display().to_string();
        let text = std::fs::read_to_string(path)
            .map_err(|e| TokenError::Unreadable { path: display.clone(), message: e.to_string() })?;
        let line = text
            .lines()
            .map(|l| l.trim().trim_start_matches('\u{feff}'))
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .ok_or_else(|| TokenError::Empty(display.clone()))?;
        if line.contains("your_mapbox") {
            return Err(TokenError::Placeholder(display));
        }
        Self::parse(line)
    }

    pub fn kind(&self) -> TokenKind {
        match &self.0[..2] {
            "sk" => TokenKind::Secret,
            "tk" => TokenKind::Temporary,
            _ => TokenKind::Public,
        }
    }

    /// The raw token, for building request URLs only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// `pk.…a1b2`: enough to tell tokens apart without disclosing them.
    pub fn redacted(&self) -> String {
        let tail: String = self.0.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        format!("{}.…{tail}", &self.0[..2])
    }
}

impl AccessToken {
    /// `text` without the token, should a service have repeated it.
    pub(crate) fn scrub(&self, text: &str) -> String {
        text.replace(&*self.0, &self.redacted())
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AccessToken({})", self.redacted())
    }
}

impl fmt::Display for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

/// Query parameters that carry credentials: Mapbox's token, HERE's key
/// (which HERE spells both ways) and Esri's token.
const SECRET_PARAMETERS: [&str; 4] = ["access_token=", "apiKey=", "apikey=", "token="];

/// Replaces the value of any credential query parameter (`access_token=`,
/// `apiKey=`) in `text`.
pub fn redact_url(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((pos, name)) =
        SECRET_PARAMETERS.iter().filter_map(|name| rest.find(name).map(|pos| (pos, *name))).min_by_key(|(pos, _)| *pos)
    {
        let start = pos + name.len();
        out.push_str(&rest[..start]);
        out.push_str("REDACTED");
        let end = rest[start..]
            .find(|c: char| c == '&' || c == '#' || c.is_whitespace() || c == ')' || c == '"')
            .map(|i| start + i)
            .unwrap_or(rest.len());
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "pk.eyJ1IjoiZXhhbXBsZSIsImEiOiJja2V4YW1wbGUifQ.c2lnbmF0dXJlLXNhbXBsZQ";

    #[test]
    fn accepts_well_formed_tokens() {
        let token = AccessToken::parse(&format!("  {SAMPLE}\n")).unwrap();
        assert_eq!(token.kind(), TokenKind::Public);
        assert_eq!(token.expose(), SAMPLE);
        let secret = AccessToken::parse(&SAMPLE.replacen("pk", "sk", 1)).unwrap();
        assert_eq!(secret.kind(), TokenKind::Secret);
    }

    #[test]
    fn rejects_malformed_tokens() {
        for bad in [
            "",
            "pk.abc",
            "xx.abc.def.ghi",
            "ak.eyJ1Ijoi.c2ln-long-enough",
            "pk.eyJ1 Ijoi.sig",
            "pk..sig-long-enough-x",
        ] {
            assert!(AccessToken::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn never_reveals_the_token() {
        let token = AccessToken::parse(SAMPLE).unwrap();
        let shown = format!("{token} {token:?} {}", token.redacted());
        assert!(!shown.contains("eyJ1"));
        assert!(shown.contains("pk.…BsZQ"), "{shown}");
    }

    #[test]
    fn reads_token_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mapbox.api");
        std::fs::write(&path, format!("# my token\n\n{SAMPLE}\n")).unwrap();
        assert_eq!(AccessToken::from_file(&path).unwrap().expose(), SAMPLE);

        std::fs::write(&path, "pk.your_mapbox_public_token\n").unwrap();
        assert!(matches!(AccessToken::from_file(&path), Err(TokenError::Placeholder(_))));
        std::fs::write(&path, "\n# nothing\n").unwrap();
        assert!(matches!(AccessToken::from_file(&path), Err(TokenError::Empty(_))));
        assert!(matches!(AccessToken::from_file(&dir.path().join("missing.api")), Err(TokenError::Unreadable { .. })));
    }

    #[test]
    fn redacts_urls() {
        assert_eq!(
            redact_url("GET https://api.mapbox.com/x?q=1&access_token=pk.abc.def&b=2 failed"),
            "GET https://api.mapbox.com/x?q=1&access_token=REDACTED&b=2 failed"
        );
        assert_eq!(redact_url("access_token=pk.a.b"), "access_token=REDACTED");
        assert_eq!(redact_url("nothing here"), "nothing here");
        assert_eq!(
            redact_url("https://router.hereapi.com/v8/routes?apiKey=abc-DEF_123&lang=fr and apikey=xyz"),
            "https://router.hereapi.com/v8/routes?apiKey=REDACTED&lang=fr and apikey=REDACTED"
        );
    }
}
