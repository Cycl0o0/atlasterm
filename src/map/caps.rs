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
    /// A map drawn from vector data with braille dots (2×4 per cell),
    /// background colors and names as text.
    Braille,
    /// The same map with plain ASCII characters.
    Ascii,
}

impl RendererChoice {
    pub const ALL: [RendererChoice; 7] = [
        RendererChoice::Auto,
        RendererChoice::Kitty,
        RendererChoice::Iterm2,
        RendererChoice::Sixel,
        RendererChoice::Halfblock,
        RendererChoice::Braille,
        RendererChoice::Ascii,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RendererChoice::Auto => "auto",
            RendererChoice::Kitty => "kitty",
            RendererChoice::Iterm2 => "iterm2",
            RendererChoice::Sixel => "sixel",
            RendererChoice::Halfblock => "halfblock",
            RendererChoice::Braille => "braille",
            RendererChoice::Ascii => "ascii",
        }
    }
}

impl std::str::FromStr for RendererChoice {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        RendererChoice::ALL.into_iter().find(|r| r.label().eq_ignore_ascii_case(s.trim())).ok_or_else(|| {
            format!("unknown renderer {s:?} (expected auto, kitty, iterm2, sixel, halfblock, braille or ascii)")
        })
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
    Braille,
    Ascii,
}

impl RenderMode {
    pub fn label(self) -> &'static str {
        match self {
            RenderMode::Graphics(p) => p.label(),
            RenderMode::Halfblock => "half-blocks",
            RenderMode::Braille => "braille",
            RenderMode::Ascii => "ASCII",
        }
    }

    /// Maps drawn from vector data with characters, rather than from
    /// raster tiles.
    pub fn is_text(self) -> bool {
        matches!(self, RenderMode::Braille | RenderMode::Ascii)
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
    /// terminals (Terminal.app, the Linux console, Termux before its image
    /// support) also print strings that carry images as text instead of
    /// ignoring them.
    pub imageless: Option<&'static str>,
    /// The terminal's font is expected to have braille characters, which
    /// the map drawn without images uses (see [`TerminalCaps::braille`]).
    pub braille_font: bool,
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
    /// Whether it decodes UTF-8, when the place of the cursor after a
    /// three-byte character told.
    pub utf8: Option<bool>,
}

impl Probe {
    /// kitty graphics query. It is an APC string, which terminals without
    /// support for such strings print as text.
    pub const KITTY_QUERY: &'static str = "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
    /// A braille character in the screen's corner and the cursor position
    /// after it (one column further where UTF-8 is decoded, three where each
    /// byte is taken for a character; none of its bytes is a control
    /// character of an 8-bit character set), cell size, Sixel color
    /// registers, then the primary device attributes, which every terminal
    /// answers, last.
    pub const QUERY: &'static str = "\x1b[1;1H\u{28ff}\x1b[6n\x1b[16t\x1b[?1;1;0S\x1b[c";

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
                // Cursor position: the column after the test character.
                (false, b'R') if numbers.len() == 2 => {
                    probe.utf8 = match numbers[1] {
                        2 => Some(true),
                        4 => Some(false),
                        _ => None,
                    };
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

        // Termux 0.118 gives up on a control string after 8192 characters
        // and prints the rest, which an iTerm2 image always exceeds. Its
        // environment is also found in sessions opened from elsewhere (SSH),
        // where the terminal is another one.
        let termux = env.var("TERMUX_VERSION").is_some()
            && graphics.is_none()
            && env.var("SSH_CONNECTION").is_none()
            && env.var("SSH_TTY").is_none();
        let imageless = if program == "apple_terminal" {
            Some("Terminal.app")
        } else if term == "linux" {
            Some("the Linux console")
        } else if termux {
            Some("Termux")
        } else {
            None
        };

        // Braille characters are missing from the fonts of the Linux console
        // and from the usual ones of the old Windows console (Windows
        // Terminal and the other terminals announce themselves).
        let announced = env.var("WT_SESSION").is_some() || !program.is_empty() || !term.is_empty();
        let braille_font = !matches!(term.as_str(), "linux" | "dumb") && (!cfg!(windows) || announced);

        TerminalCaps { color, unicode, graphics, cell_px, multiplexer, imageless, braille_font, probe: None }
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
            // What the terminal did with a UTF-8 character says more than
            // the locale variables, which containers and remote sessions
            // often lack. A multiplexer answers for its own screen, not for
            // the terminal behind it, to which it may send plain ASCII.
            if let Some(utf8) = probe.utf8.filter(|_| !self.multiplexer) {
                self.unicode = utf8;
            }
            self.probe = Some(probe);
        }
    }

    /// Whether maps can be drawn with braille characters.
    pub fn braille(&self) -> bool {
        self.unicode && self.braille_font
    }

    /// Why the terminal cannot show braille characters, if it cannot.
    fn no_braille(&self) -> Option<String> {
        if !self.unicode {
            Some("braille needs a UTF-8 terminal".into())
        } else if self.imageless == Some("the Linux console") {
            // Its fonts hold a few hundred characters, braille not among them.
            Some("the Linux console has no braille characters".into())
        } else {
            None
        }
    }

    /// Why the terminal cannot show `protocol`, when it is known or its
    /// answers say so.
    fn refusal(&self, protocol: GraphicsProtocol) -> Option<String> {
        // A later version announcing Sixel would be believed; the versions
        // of Termux that do also show iTerm2 images.
        let announces_sixel = self.probe.is_some_and(|p| p.sixel);
        if let Some(name) = self.imageless {
            let shown = announces_sixel
                && (protocol == GraphicsProtocol::Sixel || (protocol == GraphicsProtocol::Iterm2 && name == "Termux"));
            if !shown {
                return Some(format!("{name} cannot display images"));
            }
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

    /// Whether the settings offer `renderer` in this terminal. Choosing
    /// there takes effect at once, so an image protocol is only offered
    /// where it is known to work: confirmed by the terminal's answers, or,
    /// for iTerm2 images, which cannot be asked about, in the terminals
    /// known for them. (The command line and the configuration file can
    /// still ask for a protocol the terminal does not rule out.)
    pub fn offers(&self, renderer: RendererChoice) -> bool {
        let protocol = match renderer {
            RendererChoice::Kitty => GraphicsProtocol::Kitty,
            RendererChoice::Iterm2 => GraphicsProtocol::Iterm2,
            RendererChoice::Sixel => GraphicsProtocol::Sixel,
            _ => return true,
        };
        let known = self.graphics == Some(protocol)
            || self.probe.is_some_and(|probe| match protocol {
                GraphicsProtocol::Kitty => probe.kitty,
                GraphicsProtocol::Sixel => probe.sixel,
                GraphicsProtocol::Iterm2 => false,
            });
        known && self.refusal(protocol).is_none() && self.cell_px.is_some()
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
        // Without images: the braille map where the font has it, else half
        // blocks where there are colors, else ASCII.
        let text_mode = if self.braille() {
            RenderMode::Braille
        } else if self.unicode && depth != ColorDepth::Mono {
            RenderMode::Halfblock
        } else {
            RenderMode::Ascii
        };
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
                    let plain = if self.braille() { RenderMode::Braille } else { RenderMode::Ascii };
                    (plain, depth, Some(format!("half-blocks need colors; using {} instead", plain.label())))
                } else {
                    (RenderMode::Halfblock, depth, None)
                }
            }
            RendererChoice::Braille => match self.no_braille() {
                None => (RenderMode::Braille, depth, None),
                Some(reason) => (RenderMode::Ascii, depth, Some(format!("{reason}; using ASCII instead"))),
            },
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
    fn terminals_without_images_get_the_braille_map() {
        let c = caps(&[("TERM", "xterm-256color"), ("LANG", "fr_FR.UTF-8")], None);
        assert_eq!(c.color, ColorDepth::Ansi256);
        assert!(c.braille());
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Braille);
        // Also without colors, where half blocks cannot be used.
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::None).0, RenderMode::Braille);
        let (mode, _, note) = c.resolve(RendererChoice::Halfblock, ColorChoice::None);
        assert_eq!(mode, RenderMode::Braille);
        assert!(note.unwrap().contains("half-blocks need colors"));
        // Half blocks remain a choice.
        assert_eq!(c.resolve(RendererChoice::Halfblock, ColorChoice::Auto).0, RenderMode::Halfblock);
        // The Linux console has colors and Unicode, but no braille font.
        let console = caps(&[("TERM", "linux")], None);
        assert!(!console.braille());
        assert_eq!(console.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Halfblock);
    }

    #[test]
    fn tmux_disables_automatic_graphics() {
        let c = caps(
            &[("TERM", "tmux-256color"), ("TMUX", "/tmp/x"), ("KITTY_WINDOW_ID", "1"), ("LANG", "C.UTF-8")],
            Some((8, 16)),
        );
        assert!(c.multiplexer);
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Braille);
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
        assert!(!dumb.braille());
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
        assert_eq!(mode, RenderMode::Braille);
        assert!(note.unwrap().contains("pixel size; using braille instead"));
        let (mode, depth, note) = linux.resolve(RendererChoice::Halfblock, ColorChoice::None);
        assert_eq!((mode, depth), (RenderMode::Ascii, ColorDepth::Mono));
        assert!(note.is_some());
        // No colors: never images. (Without a UTF-8 locale, only Windows
        // consoles are taken to show Unicode.)
        let no_color = caps(&[("TERM", "xterm-kitty"), ("NO_COLOR", "1")], Some((8, 16)));
        let expected = if cfg!(windows) { RenderMode::Braille } else { RenderMode::Ascii };
        assert_eq!(no_color.resolve(RendererChoice::Auto, ColorChoice::Auto).0, expected);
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
        // The cursor after the test character: one column further where
        // UTF-8 is decoded, three where every byte is a character.
        assert_eq!(plain.utf8, None);
        assert_eq!(Probe::parse(b"\x1b[1;2R\x1b[?1;2c").utf8, Some(true));
        assert_eq!(Probe::parse(b"\x1b[1;4R\x1b[?1;2c").utf8, Some(false));
        assert_eq!(Probe::parse(b"\x1b[1;3R\x1b[?1;2c").utf8, None);
        // The character is sent as three bytes, none a control character.
        assert!(Probe::QUERY.starts_with("\x1b[1;1H\u{28ff}\x1b[6n"));
        assert!("\u{28ff}".bytes().all(|b| b >= 0xa0) && "\u{28ff}".len() == 3);
    }

    #[test]
    fn the_terminal_says_whether_it_decodes_utf8() {
        let utf8 = Probe::parse(b"\x1b[1;2R\x1b[?1;2c");
        let bytes = Probe::parse(b"\x1b[1;4R\x1b[?1;2c");
        // A container or a remote session without locale variables, in a
        // terminal that decodes UTF-8: the braille map, not the ASCII one.
        let mut c = caps(&[("TERM", "xterm-256color"), ("LANG", "C")], None);
        c.unicode = false;
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
        c.apply_probe(utf8);
        assert!(c.unicode && c.braille());
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Braille);
        // A UTF-8 locale in a terminal that shows every byte: ASCII.
        let mut latin = caps(&[("TERM", "xterm"), ("LANG", "fr_FR.UTF-8")], None);
        latin.apply_probe(bytes);
        assert!(!latin.unicode);
        assert_eq!(latin.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
        let (mode, _, note) = latin.resolve(RendererChoice::Braille, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Ascii);
        assert!(note.unwrap().contains("UTF-8"));
        // No answer about the cursor, or an odd one: the locale decides.
        let mut silent = caps(&[("TERM", "xterm"), ("LANG", "fr_FR.UTF-8")], None);
        silent.apply_probe(Probe::parse(b"\x1b[1;3R\x1b[?1;2c"));
        assert!(silent.unicode);
        // tmux answers for its own screen, whatever it sends on: there the
        // locale decides too.
        let mut tmux = caps(&[("TERM", "tmux-256color"), ("TMUX", "/tmp/x"), ("LANG", "C")], None);
        tmux.unicode = false;
        tmux.apply_probe(utf8);
        assert!(!tmux.unicode);
        assert_eq!(tmux.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Ascii);
        // The Linux console decodes UTF-8, but its font has no braille.
        let mut console = caps(&[("TERM", "linux")], None);
        console.apply_probe(utf8);
        assert!(console.unicode && !console.braille());
        assert_eq!(console.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Halfblock);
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
            assert_eq!(mode, RenderMode::Braille, "{renderer:?}");
            assert!(note.unwrap().contains("Terminal.app cannot display images; using braille instead"));
        }
        // What Terminal 2.15 (macOS 26) answers.
        c.apply_probe(Probe::parse(b"\x1b[?1;2c"));
        assert_eq!(c.resolve(RendererChoice::Sixel, ColorChoice::Auto).0, RenderMode::Braille);
        assert_eq!(c.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Braille);
        // A version announcing Sixel would get it.
        c.apply_probe(Probe::parse(b"\x1b[?1;2;4c"));
        assert_eq!(
            c.resolve(RendererChoice::Sixel, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Sixel)
        );
        assert_eq!(c.resolve(RendererChoice::Kitty, ColorChoice::Auto).0, RenderMode::Braille);
        let linux = caps(&[("TERM", "linux")], Some((8, 16)));
        assert!(!linux.probe_kitty());
        assert!(caps(&[("TERM", "xterm-256color")], None).probe_kitty());
    }

    #[test]
    fn termux_prints_long_strings_so_its_images_are_refused() {
        let env = [("TERM", "xterm-256color"), ("TERMUX_VERSION", "0.118.3"), ("LANG", "en_US.UTF-8")];
        let mut termux = caps(&env, Some((12, 26)));
        assert_eq!(termux.imageless, Some("Termux"));
        // What Termux 0.118 answers.
        termux.apply_probe(Probe::parse(b"\x1b[1;2R\x1b[?64;1;2;6;9;15;18;21;22c"));
        assert_eq!(termux.resolve(RendererChoice::Auto, ColorChoice::Auto).0, RenderMode::Braille);
        for renderer in [RendererChoice::Iterm2, RendererChoice::Kitty, RendererChoice::Sixel] {
            let (mode, _, note) = termux.resolve(renderer, ColorChoice::Auto);
            assert_eq!(mode, RenderMode::Braille, "{renderer:?}");
            assert!(note.unwrap().contains("Termux cannot display images; using braille instead"));
            assert!(!termux.offers(renderer));
        }
        // The versions with images announce Sixel, and show iTerm2 images.
        let mut newer = caps(&env, Some((12, 26)));
        newer.apply_probe(Probe::parse(b"\x1b[1;2R\x1b[6;26;12t\x1b[?64;1;2;4;6;9;15;18;21;22c"));
        assert_eq!(
            newer.resolve(RendererChoice::Auto, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Sixel)
        );
        assert_eq!(
            newer.resolve(RendererChoice::Iterm2, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Iterm2)
        );
        assert_eq!(newer.resolve(RendererChoice::Kitty, ColorChoice::Auto).0, RenderMode::Braille);
        // Termux's environment in a session opened from another terminal.
        let remote = caps(
            &[
                ("TERM", "xterm-256color"),
                ("TERMUX_VERSION", "0.118.3"),
                ("SSH_CONNECTION", "192.0.2.1 5 192.0.2.2 22"),
            ],
            None,
        );
        assert_eq!(remote.imageless, None);
        let kitty = caps(&[("TERM", "xterm-kitty"), ("TERMUX_VERSION", "0.118.3")], None);
        assert_eq!(kitty.imageless, None);
    }

    #[test]
    fn settings_offer_only_what_the_terminal_shows() {
        let offered = |c: &TerminalCaps| -> Vec<RendererChoice> {
            RendererChoice::ALL.into_iter().filter(|r| c.offers(*r)).collect()
        };
        let text = [RendererChoice::Auto, RendererChoice::Halfblock, RendererChoice::Braille, RendererChoice::Ascii];
        // A terminal that answers, without graphics.
        let mut plain = caps(&[("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        plain.apply_probe(Probe::parse(b"\x1b[?1;2c"));
        assert_eq!(offered(&plain), text);
        // iTerm2 images cannot be asked about: on demand they are used,
        // but stepping through the settings does not switch them on.
        assert_eq!(
            plain.resolve(RendererChoice::Iterm2, ColorChoice::Auto).0,
            RenderMode::Graphics(GraphicsProtocol::Iterm2)
        );
        // A silent terminal: nothing is known to work.
        assert_eq!(offered(&caps(&[("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")], Some((8, 16)))), text);
        // kitty, confirmed.
        let mut kitty = caps(&[("TERM", "xterm-kitty"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        kitty.apply_probe(Probe::parse(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;c"));
        assert_eq!(
            offered(&kitty),
            [
                RendererChoice::Auto,
                RendererChoice::Kitty,
                RendererChoice::Halfblock,
                RendererChoice::Braille,
                RendererChoice::Ascii
            ]
        );
        // iTerm2: its own images, and Sixel, which it announces.
        let mut iterm =
            caps(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "iTerm.app"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        iterm.apply_probe(Probe::parse(b"\x1b[?1;0;256S\x1b[?62;4c"));
        assert!(iterm.offers(RendererChoice::Iterm2) && iterm.offers(RendererChoice::Sixel));
        assert!(!iterm.offers(RendererChoice::Kitty));
        // Without the size of a cell in pixels no image can be drawn.
        let mut blind = caps(&[("TERM", "xterm-kitty"), ("LANG", "en_US.UTF-8")], None);
        blind.apply_probe(Probe::parse(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;c"));
        assert_eq!(offered(&blind), text);
    }

    #[test]
    fn braille_needs_unicode_and_a_font() {
        let utf8 = caps(&[("TERM", "xterm-256color"), ("LANG", "fr_FR.UTF-8")], None);
        assert_eq!(
            utf8.resolve(RendererChoice::Braille, ColorChoice::Auto),
            (RenderMode::Braille, ColorDepth::Ansi256, None)
        );
        // Without colors the map is still drawn with dots.
        assert_eq!(utf8.resolve(RendererChoice::Braille, ColorChoice::None).0, RenderMode::Braille);
        assert!(RenderMode::Braille.is_text() && RenderMode::Ascii.is_text() && !RenderMode::Halfblock.is_text());
        // (Windows consoles are taken to show Unicode whatever the locale.)
        let mut plain = caps(&[("TERM", "xterm"), ("LANG", "C")], None);
        plain.unicode = false;
        let (mode, _, note) = plain.resolve(RendererChoice::Braille, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Ascii);
        assert!(note.unwrap().contains("UTF-8"));
        let (mode, _, note) = caps(&[("TERM", "linux")], None).resolve(RendererChoice::Braille, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Ascii);
        assert!(note.unwrap().contains("Linux console"));
        assert_eq!("Braille".parse::<RendererChoice>(), Ok(RendererChoice::Braille));
    }

    #[test]
    fn probe_overrides_guesses() {
        let mut c = caps(&[("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")], Some((8, 16)));
        // Forced Sixel in a terminal that does not support it: refused.
        c.apply_probe(Probe::parse(b"\x1b[?1;2c"));
        let (mode, _, note) = c.resolve(RendererChoice::Sixel, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Braille);
        assert!(note.unwrap().contains("Sixel"));
        let (mode, _, note) = c.resolve(RendererChoice::Kitty, ColorChoice::Auto);
        assert_eq!(mode, RenderMode::Braille);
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
        assert_eq!(few.resolve(RendererChoice::Sixel, ColorChoice::Auto).0, RenderMode::Braille);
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
