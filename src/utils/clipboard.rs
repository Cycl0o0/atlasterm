// SPDX-License-Identifier: AGPL-3.0-only
//! Clipboard access through the platform's clipboard tools, with an OSC 52
//! terminal escape sequence as the fallback (which also works over SSH).

use base64::Engine;
use std::io::Write;
use std::process::{Command, Stdio};

/// Whether to copy through the terminal (OSC 52) rather than a clipboard
/// tool: in an SSH session, where the local clipboard belongs to another
/// machine, and on Android, where Termux's terminal reaches the clipboard
/// without the Termux:API app.
pub fn use_terminal_clipboard() -> bool {
    cfg!(target_os = "android") || std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some()
}

/// Copies `text` with the platform clipboard tool. Blocking: run it off the UI
/// thread. Returns the name of the tool that was used.
pub fn copy_native(text: &str) -> Result<&'static str, String> {
    let mut errors = Vec::new();
    for (name, program, args) in candidates(text) {
        match run(program, &args, text) {
            Ok(()) => return Ok(name),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    if errors.is_empty() { Err("no clipboard tool available".to_owned()) } else { Err(errors.join("; ")) }
}

type Candidate = (&'static str, &'static str, Vec<String>);

#[cfg(target_os = "macos")]
fn candidates(_text: &str) -> Vec<Candidate> {
    vec![("pbcopy", "pbcopy", vec![])]
}

#[cfg(windows)]
fn candidates(text: &str) -> Vec<Candidate> {
    // Passing the text base64-encoded avoids console code page problems with
    // non-ASCII characters.
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let script =
        format!("Set-Clipboard -Value ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}')))");
    vec![(
        "PowerShell Set-Clipboard",
        "powershell.exe",
        vec!["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), script],
    )]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn candidates(_text: &str) -> Vec<Candidate> {
    let mut list = Vec::new();
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        list.push(("wl-copy", "wl-copy", vec![]));
    }
    if std::env::var_os("DISPLAY").is_some() {
        list.push(("xclip", "xclip", vec!["-selection".into(), "clipboard".into()]));
        list.push(("xsel", "xsel", vec!["--clipboard".into(), "--input".into()]));
    }
    list
}

fn run(program: &str, args: &[String], text: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        // Tools that take the text from arguments simply ignore stdin.
        let _ = stdin.write_all(text.as_bytes());
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("exited with {status}")) }
}

/// The OSC 52 escape sequence that asks the terminal to set its clipboard.
pub fn osc52_sequence(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_encodes_utf8() {
        assert_eq!(osc52_sequence("Bègles"), "\x1b]52;c;QsOoZ2xlcw==\x07");
    }
}
