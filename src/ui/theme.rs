// SPDX-License-Identifier: AGPL-3.0-only
//! Colors and styles: dark background, muted tones, green and cyan accents,
//! adapted to the terminal's color depth.

use crate::map::caps::ColorDepth;
use crate::map::renderer::to_color;
use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub depth: ColorDepth,
}

impl Theme {
    pub fn new(depth: ColorDepth) -> Self {
        Self { depth }
    }

    fn rgb(&self, rgb: [u8; 3], fallback16: Color) -> Color {
        match self.depth {
            ColorDepth::Ansi16 => fallback16,
            ColorDepth::Mono => Color::Reset,
            d => to_color(rgb, d),
        }
    }

    pub fn background(&self) -> Color {
        self.rgb([17, 20, 24], Color::Reset)
    }

    pub fn surface(&self) -> Color {
        self.rgb([26, 30, 36], Color::Reset)
    }

    pub fn text(&self) -> Style {
        Style::new().fg(self.rgb([214, 219, 224], Color::Gray))
    }

    pub fn strong(&self) -> Style {
        Style::new().fg(self.rgb([240, 243, 246], Color::White)).add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        Style::new().fg(self.rgb([128, 137, 148], Color::DarkGray))
    }

    pub fn accent(&self) -> Style {
        Style::new().fg(self.rgb([96, 208, 128], Color::Green))
    }

    pub fn accent2(&self) -> Style {
        Style::new().fg(self.rgb([72, 200, 224], Color::Cyan))
    }

    pub fn warning(&self) -> Style {
        Style::new().fg(self.rgb([236, 184, 72], Color::Yellow))
    }

    pub fn error(&self) -> Style {
        Style::new().fg(self.rgb([240, 96, 96], Color::Red))
    }

    pub fn key(&self) -> Style {
        Style::new().fg(self.rgb([17, 20, 24], Color::Black)).bg(self.rgb([96, 208, 128], Color::Green))
    }

    pub fn border(&self, focused: bool) -> Style {
        if focused { self.accent() } else { Style::new().fg(self.rgb([62, 70, 80], Color::DarkGray)) }
    }

    pub fn selected(&self) -> Style {
        match self.depth {
            ColorDepth::Mono => Style::new().add_modifier(Modifier::REVERSED),
            _ => Style::new()
                .bg(self.rgb([40, 64, 58], Color::DarkGray))
                .fg(self.rgb([240, 243, 246], Color::White))
                .add_modifier(Modifier::BOLD),
        }
    }

    pub fn header(&self) -> Style {
        Style::new().bg(self.surface()).fg(self.rgb([214, 219, 224], Color::Gray))
    }
}
