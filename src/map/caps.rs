// SPDX-License-Identifier: AGPL-3.0-only
//! Terminal capability detection and the choice of rendering backend.

use serde::{Deserialize, Serialize};

/// Requested map renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RendererChoice {
    /// Terminal graphics when the terminal is known to support them,
    /// half-blocks otherwise (or ASCII without Unicode).
    #[default]
    Auto,
    /// Kitty graphics protocol (kitty, Ghostty).
    Kitty,
    /// iTerm2 inline images (iTerm2, WezTerm).
    Iterm2,
    /// DEC Sixel (foot, mlterm, xterm -ti vt340, Windows Terminal ≥ 1.22, …).
    Sixel,
    /// Unicode upper half blocks: two map pixels per character cell.
    Halfblock,
    /// Plain ASCII characters.
    Ascii,
}

impl RendererChoice {
    pub const ALL: [RendererChoice; 6] = [
        RendererChoice::Auto,
        RendererChoice::Kitty,
        RendererChoice::Iterm2,
        RendererChoice::Sixel,
        RendererChoice::Halfblock,
        RendererChoice::Ascii,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RendererChoice::Auto => "auto",
            RendererChoice::Kitty => "kitty",
            RendererChoice::Iterm2 => "iterm2",
            RendererChoice::Sixel => "sixel",
            RendererChoice::Halfblock => "halfblock",
            RendererChoice::Ascii => "ascii",
        }
    }
}

impl std::str::FromStr for RendererChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        RendererChoice::ALL
            .into_iter()
            .find(|r| r.label().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| format!("unknown renderer {s:?} (expected auto, kitty, iterm2, sixel, halfblock or ascii)"))
    }
}

/// Requested color depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ColorChoice {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "truecolor")]
    Truecolor,
    #[serde(rename = "256")]
    Ansi256,
    #[serde(rename = "16")]
    Ansi16,
    #[serde(rename = "none")]
    None,
}

impl ColorChoice {
    pub const ALL: [ColorChoice; 5] =
        [ColorChoice::Auto, ColorChoice::Truecolor, ColorChoice::Ansi256, ColorChoice::Ansi16, ColorChoice::None];

    pub fn label(self) -> &'static str {
        match self {
            ColorChoice::Auto => "auto",
            ColorChoice::Truecolor => "truecolor",
            ColorChoice::Ansi256 => "256",
            ColorChoice::Ansi16 => "16",
            ColorChoice::None => "none",
        }
    }
}

impl std::str::FromStr for ColorChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ColorChoice::ALL
            .into_iter()
            .find(|c| c.label().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| format!("unknown color depth {s:?} (expected auto, truecolor, 256, 16 or none)"))
    }
}

/// Effective color depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorDepth {
    Truecolor,
    Ansi256,
    Ansi16,
    Mono,
}

impl ColorDepth {
    pub fn label(self) -> &'static str {
        match self {
            ColorDepth::Truecolor => "24-bit",
            ColorDepth::Ansi256 => "256 colors",
            ColorDepth::Ansi16 => "16 colors",
            ColorDepth::Mono => "no color",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsProtocol {
    Kitty,
    Iterm2,
    Sixel,
}

impl GraphicsProtocol {
    pub fn label(self) -> &'static str {
        match self {
            GraphicsProtocol::Kitty => "kitty graphics",
            GraphicsProtocol::Iterm2 => "iTerm2 images",
            GraphicsProtocol::Sixel => "sixel",
        }
    }
}

/// Effective rendering mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    Graphics(GraphicsProtocol),
    Halfblock,
    Ascii,
}

impl RenderMode {
    pub fn label(self) -> &'static str {
        match self {
            RenderMode::Graphics(p) => p.label(),
            RenderMode::Halfblock => "half-blocks",
            RenderMode::Ascii => "ASCII",
        }
    }
}

/// What the terminal can do, from its environment and reported size.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalCaps {
    pub color: ColorDepth,
    pub unicode: bool,
    /// Graphics protocol the terminal is known to implement.
    pub graphics: Option<GraphicsProtocol>,
    /// Size of a character cell in pixels, when the terminal reports it.
    pub cell_px: Option<(u16, u16)>,
    /// Running inside tmux or screen, where graphics escape sequences are
    /// not passed through reliably.
    pub multiplexer: bool,
    /// Name of a terminal known to display no images, for messages. These
    /// terminals (Terminal.app, the Linux console) also print the strings
    /// that carry Sixel and kitty images as text instead of ignoring them.
    pub imageless: Option<&'static str>,
    /// What the terminal answered to capability queries, if it was asked.
    pub probe: Option<Probe>,
}

/// Sixel color registers used by AtlasTerm (16 to 231, see `graphics.rs`).
pub const SIXEL_REGISTERS_NEEDED: u32 = 232;

/// The terminal's answers to capability queries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Probe {
    /// It answered the device-attributes query (all terminals should).
    pub answered: bool,
    /// It confirmed the kitty graphics protocol.
    pub kitty: bool,
    /// Its device attributes include Sixel graphics (attribute 4).
    pub sixel: bool,
    /// Number of Sixel color registers (XTSMGRAPHICS), when reported.
    pub color_registers: Option<u32>,
    /// Cell size in the pixels used for graphics (`CSI 16 t`).
    pub cell_px: Option<(u16, u16)>,
}

impl Probe {
    /// kitty graphics query. It is an APC string, which terminals without
    /// support for such strings print as text.
    pub const KITTY_QUERY: &'static str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
    /// Cell size, Sixel color registers, then the primary device attributes,
    /// which every terminal answers, last.
    pub const QUERY: &'static str = "\x1b[16t\x1b[?1;1;0S\x1b[c";

    /// Whether `bytes` contain the device-attributes answer.
    pub fn complete(bytes: &[u8]) -> bool {
        csi_sequences(bytes).iter().any(|(private, _, final_byte)| *private && *final_byte == b'c')
    }

    pub fn parse(bytes: &[u8]) -> Probe {
        let mut probe = Probe::default();
        for (private, params, final_byte) in csi_sequences(bytes) {
            let numbers: Vec<u32> = params.split(';').filter_map(|p| p.parse().ok()).collect();
            match (private, final_byte) {
                (true, b'c') => {
                    probe.answered = true;
                    probe.sixel = numbers.iter().skip(1).any(|n| *n == 4);
                }
                // XTSMGRAPHICS: item 1 (color registers), status 0 (success).
                (true, b'S') if numbers.len() >= 3 && numbers[0] == 1 && numbers[1] == 0 => {
                    probe.color_registers = Some(numbers[2]);
                }
                (false, b't') if numbers.len() >= 3 && numbers[0] == 6 && numbers[1] > 0 && numbers[2] > 0 => {
                    probe.cell_px =
                        Some((numbers[2].min(u16::MAX as u32) as u16, numbers[1].min(u16::MAX as u32) as u16));
                }
                _ => {}
            }
        }
        probe.kitty = bytes.windows(10).any(|w| w == b"\x1b_Gi=31;OK");
        probe
    }
}

/// `(private marker present, parameters, final byte)` of each CSI sequence.
fn csi_sequences(bytes: &[u8]) -> Vec<(bool, String, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            let private = bytes[j] == b'?';
            if private {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                j += 1;
            }
            if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                out.push((private, String::from_utf8_lossy(&bytes[start..j]).into_owned(), bytes[j]));
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Asks the terminal about its capabilities, including kitty graphics when
/// `kitty` is set. The terminal must be in raw mode; answers are read
/// directly from standard input until the device-attributes reply arrives or
/// `timeout` expires.
#[cfg(unix)]
pub fn probe_terminal(timeout: std::time::Duration, kitty: bool) -> Option<Probe> {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let stdin = std::io::stdin();
    let fd = stdin.as_raw_fd();
    // SAFETY: isatty only inspects the descriptor.
    if unsafe { libc::isatty(fd) } != 1 {
        return None;
    }
    let mut out = std::io::stdout();
    if kitty {
        out.write_all(Probe::KITTY_QUERY.as_bytes()).ok()?;
    }
    out.write_all(Probe::QUERY.as_bytes()).ok()?;
    out.flush().ok()?;
    let deadline = std::time::Instant::now() + timeout;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 512];
    while !Probe::complete(&answer) {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd, bounded timeout.
        let ready = unsafe { libc::poll(&mut pfd, 1, remaining.as_millis().min(i32::MAX as u128) as i32) };
        if ready <= 0 {
            break;
        }
        // SAFETY: reads into a stack buffer of the given length; reading the
        // raw descriptor avoids std's buffering, which would hide later
        // input from the event reader.
        let n = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        answer.extend_from_slice(&chunk[..n as usize]);
    }
    Some(Probe::parse(&answer))
}

/// Windows consoles are not probed; graphics must be chosen explicitly.
#[cfg(not(unix))]
pub fn probe_terminal(_timeout: std::time::Duration, _kitty: bool) -> Option<Probe> {
    None
}

/// Environment lookup, injectable for tests.
pub trait Env {
    fn var(&self, key: &str) -> Option<String>;
}

pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok().filter(|v| !v.is_empty())
    }
}

impl TerminalCaps {
    /// Detects the current terminal.
    pub fn detect() -> TerminalCaps {
        let cell_px = crossterm::terminal::window_size().ok().and_then(|w| {
            (w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0)
                .then(|| (w.width / w.columns, w.height / w.rows))
                .filter(|(cw, ch)| *cw > 0 && *ch > 0)
        });
        Self::from_env(&ProcessEnv, cell_px)
    }

    pub fn from_env(env: &dyn Env, cell_px: Option<(u16, u16)>) -> TerminalCaps {
        let term = env.var("TERM").unwrap_or_default().to_ascii_lowercase();
        let program = env.var("TERM_PROGRAM").unwrap_or_default().to_ascii_lowercase();
        let multiplexer = env.var("TMUX").is_some()
            || env.var("STY").is_some()
            || term.starts_with("screen")
            || term.starts_with("tmux");

        let color = if env.var("NO_COLOR").is_some() || term == "dumb" {
            ColorDepth::Mono
        } else if matches!(env.var("COLORTERM").as_deref(), Some("truecolor" | "24bit"))
            || env.var("WT_SESSION").is_some()
            || ["iterm.app", "wezterm", "ghostty", "vscode", "hyper", "rio"].contains(&program.as_str())
            || ["kitty", "ghostty", "alacritty", "foot", "wezterm", "contour"].iter().any(|t| term.contains(t))
        {
            ColorDepth::Truecolor
        } else if term.contains("256color") {
            ColorDepth::Ansi256
        } else if term == "linux" || term == "xterm" || term == "vt100" || term == "ansi" {
            ColorDepth::Ansi16
        } else if cfg!(windows) && term.is_empty() {
            // Windows 10+ consoles support 24-bit color through VT sequences.
            ColorDepth::Truecolor
        } else {
            ColorDepth::Ansi256
        };

        let unicode = cfg!(windows)
            || term == "linux"
            || {
                let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
                    .iter()
                    .find_map(|k| env.var(k))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                locale.contains("utf-8") || locale.contains("utf8")
            }
            || program == "apple_terminal"
            || program == "iterm.app";

        let graphics = if env.var("KITTY_WINDOW_ID").is_some()
            || term.contains("kitty")
            || term.contains("ghostty")
            || program == "ghostty"
        {
            Some(GraphicsProtocol::Kitty)
        } else if program == "iterm.app" || program == "wezterm" {
            Some(GraphicsProtocol::Iterm2)
        } else if term.starts_with("foot") || term.starts_with("mlterm") || term.contains("sixel") {
            Some(GraphicsProtocol::Sixel)
        } else {
            None
        };

        let imageless = if program == "apple_terminal" {
            Some("Terminal.app")
        } else if term == "linux" {
            Some("the Linux console")
        } else {
            None
        };

        TerminalCaps { color, unicode, graphics, cell_px, multiplexer, imageless, probe: None }
    }

    /// Whether to include the kitty graphics query when probing: not where
    /// it would be printed on the screen.
    pub fn probe_kitty(&self) -> bool {
        self.imageless.is_none()
    }

    /// Records the terminal's answers; its cell size is the one graphics use.
    pub fn apply_probe(&mut self, probe: Probe) {
        if probe.answered {
            if let Some(cell) = probe.cell_px {
                self.cell_px = Some(cell);
            }
            self.probe = Some(probe);
        }
    }

    /// Why the terminal cannot show `protocol`, when it is known or its
    /// answers say so.
    fn refusal(&self, protocol: GraphicsProtocol) -> Option<String> {
        // A later version announcing Sixel would be believed.
        let announces_sixel = self.probe.is_some_and(|p| p.sixel);
        if let Some(name) = self.imageless
            && !(protocol == GraphicsProtocol::Sixel && announces_sixel)
        {
            return Some(format!("{name} cannot display images"));
        }
        let probe = self.probe?;
        match protocol {
            GraphicsProtocol::Kitty if !probe.kitty => {
                Some("this terminal did not confirm support for the kitty graphics protocol".into())
            }
            GraphicsProtocol::Sixel if !probe.sixel => Some("this terminal does not report Sixel support".into()),
            GraphicsProtocol::Sixel => match probe.color_registers {
                Some(n) if n < SIXEL_REGISTERS_NEEDED => {
                    Some(format!("this terminal offers {n} Sixel colors; {SIXEL_REGISTERS_NEEDED} are needed"))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Resolves the configured choices into what will actually be used,
    /// with an explanation when a request cannot be honoured.
    pub fn resolve(&self, renderer: RendererChoice, color: ColorChoice) -> (RenderMode, ColorDepth, Option<String>) {
        let depth = match color {
            ColorChoice::Auto => self.color,
            ColorChoice::Truecolor => ColorDepth::Truecolor,
            ColorChoice::Ansi256 => ColorDepth::Ansi256,
            ColorChoice::Ansi16 => ColorDepth::Ansi16,
            ColorChoice::None => ColorDepth::Mono,
        };
        let text_mode =
            if self.unicode && depth != ColorDepth::Mono { RenderMode::Halfblock } else { RenderMode::Ascii };
        let forced = |protocol: GraphicsProtocol| {
            if let Some(reason) = self.refusal(protocol) {
                (text_mode, depth, Some(format!("{reason}; using {} instead", text_mode.label())))
            } else if self.cell_px.is_some() {
                (RenderMode::Graphics(protocol), depth, None)
            } else {
                (
                    text_mode,
                    depth,
                    Some(format!(
                        "{} needs the terminal to report its pixel size; using {} instead",
                        protocol.label(),
                        text_mode.label()
                    )),
                )
            }
        };
        match renderer {
            RendererChoice::Auto => {
                // Known terminals first, unless their answers contradict it;
                // otherwise whatever the terminal says it supports.
                let candidates = [self.graphics, Some(GraphicsProtocol::Kitty), Some(GraphicsProtocol::Sixel)];
                let usable = |p: GraphicsProtocol| {
                    self.refusal(p).is_none()
                        && (Some(p) == self.graphics
                            || self.probe.is_some_and(|probe| match p {
                                GraphicsProtocol::Kitty => probe.kitty,
                                GraphicsProtocol::Sixel => probe.sixel,
                                GraphicsProtocol::Iterm2 => false,
                            }))
                };
                match candidates.into_iter().flatten().find(|p| usable(*p)) {
                    Some(p) if !self.multiplexer && self.cell_px.is_some() && depth != ColorDepth::Mono => {
                        (RenderMode::Graphics(p), depth, None)
                    }
                    _ => (text_mode, depth, None),
                }
            }
            RendererChoice::Kitty => forced(GraphicsProtocol::Kitty),
            RendererChoice::Iterm2 => forced(GraphicsProtocol::Iterm2),
            RendererChoice::Sixel => forced(GraphicsProtocol::Sixel),
            RendererChoice::Halfblock => {
                if depth == ColorDepth::Mono {
                    (RenderMode::Ascii, depth, Some("half-blocks need colors; using ASCII".into()))
                } else {
                    (RenderMode::Halfblock, depth, None)
                }
            }
            RendererChoice::Ascii => (RenderMode::Ascii, depth, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapEnv(HashMap<&'static str, &'static str>);

    impl Env for MapEnv {
        fn var(&self, key: &str) -> Option<String> {
            self.0.get(key).map(|v| v.to_string())
        }
    }

    fn caps(vars: &[(&'static str, &'static str)], cell: Option<(u16, u16)>) -> TerminalCaps {
        TerminalCaps::from_env(&MapEnv(vars.iter().copied().collect()), cell)
    }

    #[test]
    fn ghostty_uses_kitty_graphics() {
        let c = caps(&[("TERM", "xterm-ghostty"), ("TERM_PROGRAM", "ghostty"), ("LANG", "en_US.UTF-8")], Some((9, 18)));
        assert_eq!(c.color, ColorDepth::Truecolor);
        assert_eq!(c.graphics, Some(GraphicsProtocol::Kitty));
        let (mode, depth, note) = c.resolve(RendererChoice::Auto, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Graphics(GraphicsProtocol::Kitty));
        assert_eq!(depth, ColorDepth::Truecolor);
        assert!(note.is_none());
    }

    #[test]
    fn plain_terminal_uses_halfblocks() {
        let c = caps(&[("TERM", "xterm-256color"), ("LANG", "fr_FR.UTF-8")], None);
        assert_eq!(c.color, ColorDepth::Ansi256);
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Halfblock);
    }

    #[test]
    fn tmux_disables_automatic_graphics() {
        let c = caps(
            &[("TERM", "tmux-256color"), ("TMUX", "/tmp/x"), ("KITTY_WINDOW_ID", "1"), ("LANG", "C.UTF-8")],
            Some((8, 16)),
        );
        assert!(c.multiplexer);
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Halfblock);
        // An explicit request is honoured.
        assert_eq!(
            c.resolve(RendererChoice::Kitty, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Kitty)
        );
    }

    #[test]
    fn fallbacks() {
        let dumb = caps(&[("TERM", "dumb")], None);
        assert_eq!(dumb.color, ColorDepth::Mono);
        assert_eq!(dumb.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
        let no_locale = caps(&[("TERM", "xterm-256color"), ("LANG", "C")], None);
        if cfg!(windows) {
            // Windows consoles handle Unicode whatever the locale variables say.
            assert!(no_locale.unicode);
        } else {
            assert!(!no_locale.unicode);
            assert_eq!(no_locale.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
        }
        let linux = caps(&[("TERM", "linux")], None);
        assert_eq!(linux.color, ColorDepth::Ansi16);
        let (mode, _, note) = linux.resolve(RendererChoice::Sixel, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Halfblock);
        assert!(note.unwrap().contains("Linux console"));
        // Graphics need the cell size in pixels.
        let unknown = caps(&[("TERM", "xterm-256color"), ("LANG", "C.UTF-8")], None);
        let (mode, _, note) = unknown.resolve(RendererChoice::Sixel, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Halfblock);
        assert!(note.unwrap().contains("pixel size"));
        let (mode, depth, note) = linux.resolve(RendererChoice::Halfblock, ColorChoice::None);
        assert_eq!((mode, depth), (RenderMode::Ascii, ColorDepth::Mono));
        assert!(note.is_some());
        let no_color = caps(&[("TERM", "xterm-kitty"), ("NO_COLOR", "1")], Some((8, 16)));
        assert_eq!(no_color.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
    }

    #[test]
    fn parses_terminal_answers() {
        let answer = b"\x1b_Gi=31;OK\x1b\\\x1b[6;36;17t\x1b[?1;0;1024S\x1b[?62;4;22c";
        assert!(Probe::complete(answer));
        let p = Probe::parse(answer);
        assert!(p.answered && p.kitty && p.sixel);
        assert_eq!(p.cell_px, Some((17, 36)));
        assert_eq!(p.color_registers, Some(1024));
        // Apple Terminal style: no graphics at all.
        let plain = Probe::parse(b"\x1b[?1;2c");
        assert!(plain.answered && !plain.kitty && !plain.sixel);
        assert!(!Probe::complete(b"\x1b[6;36;17t"));
        assert_eq!(Probe::parse(b"garbage"), Probe::default());
    }

    #[test]
    fn apple_terminal_never_gets_images() {
        let mut c = caps(
            &[("TERM", "xterm-256color"), ("TERM_PROGRAM", "Apple_Terminal"), ("LANG", "fr_FR.UTF-8")],
            Some((7, 16)),
        );
        // Its kitty query would be printed as text, so it is not asked.
        assert!(!c.probe_kitty());
        for renderer in [RendererChoice::Sixel, RendererChoice::Kitty, RendererChoice::Iterm2] {
            let (mode, _, note) = c.resolve(renderer, ColorChoice::Auto);
            assert_eq!(mode, RenderMode::Halfblock, "{renderer:?}");
            assert!(note.unwrap().contains("Terminal.app cannot display images"));
        }
        // What Terminal 2.15 (macOS 26) answers.
        c.apply_probe(Probe::parse(b"\x1b[?1;2c"));
        assert_eq!(c.resolve(RendererChoice::Sixel, ColorChoice::Auto).0, RenderMode::Halfblock);
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Halfblock);
        // A version announcing Sixel would get it.
        c.apply_probe(Probe::parse(b"\x1b[?1;2;4c"));
        assert_eq!(
            c.resolve(RendererChoice::Sixel, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Sixel)
        );
        assert_eq!(c.resolve(RendererChoice::Kitty, ColorChoice::Auto).0, RenderMode::Halfblock);
        let linux = caps(&[("TERM", "linux")], Some((8, 16)));
        assert!(!linux.probe_kitty());
        assert!(caps(&[("TERM", "xterm-256color")], None).probe_kitty());
    }

    #[test]
    fn probe_overrides_guesses() {
        let mut c = caps(&[("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        // Forced Sixel in a terminal that does not support it: refused.
        c.apply_probe(Probe::parse(b"\x1b[?1;2c"));
        let (mode, _, note) = c.resolve(RendererChoice::Sixel, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Halfblock);
        assert!(note.unwrap().contains("Sixel"));
        let (mode, _, note) = c.resolve(RendererChoice::Kitty, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Halfblock);
        assert!(note.unwrap().contains("kitty"));
        // A terminal announcing Sixel gets it automatically, with its own
        // cell size.
        let mut s = caps(&[("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        s.apply_probe(Probe::parse(b"\x1b[6;20;10t\x1b[?64;4c"));
        assert_eq!(s.cell_px, Some((10, 20)));
        assert_eq!(s.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Graphics(GraphicsProtocol::Sixel));
        // Too few color registers.
        let mut few = s.clone();
        few.apply_probe(Probe::parse(b"\x1b[?1;0;16S\x1b[?64;4c"));
        assert_eq!(few.resolve(RendererChoice::Sixel, ColorChoice::Auto).0, RenderMode::Halfblock);
        // Ghostty: kitty confirmed.
        let mut g = caps(&[("TERM", "xterm-ghostty"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        g.apply_probe(Probe::parse(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c"));
        assert_eq!(g.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Graphics(GraphicsProtocol::Kitty));
    }

    #[test]
    fn config_names_round_trip() {
        #[derive(Serialize, Deserialize)]
        struct T {
            r: RendererChoice,
            c: ColorChoice,
        }
        let t: T = toml::from_str("r = \"iterm2\"\nc = \"16\"").unwrap();
        assert_eq!((t.r, t.c), (RendererChoice::Iterm2, ColorChoice::Ansi16));
        for c in ColorChoice::ALL {
            let text = toml::to_string(&T { r: RendererChoice::Auto, c }).unwrap();
            assert!(text.contains(c.label()), "{text}");
        }
    }
}
