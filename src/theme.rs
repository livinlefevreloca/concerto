//! Dark Nocturne by default. `CONCERTO_THEME=terminal` uses named colors.
//! `NO_COLOR` resets the palette. Reverse mode chips when
//! [`inverse_mode_labels`] is true.

use std::sync::OnceLock;

use ratatui::style::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: Color,
    pub panel: Color,
    pub selected: Color,
    pub accent: Color,
    pub you: Color,
    pub claude: Color,
    pub running: Color,
    pub waiting: Color,
    pub muted: Color,
    pub text: Color,
    pub error: Color,
    pub rule: Color,
}

#[derive(Clone, Copy)]
struct Theme {
    palette: Palette,
    inverse_mode_labels: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

fn nocturne() -> Palette {
    Palette {
        bg: rgb(0x15, 0x15, 0x1E),
        panel: rgb(0x1C, 0x1C, 0x28),
        selected: rgb(0x30, 0x30, 0x4A),
        accent: rgb(0xB4, 0xA1, 0xFF),
        you: rgb(0x89, 0xDC, 0xEB),
        claude: rgb(0xF5, 0xA9, 0x7F),
        running: rgb(0xA6, 0xDA, 0x95),
        waiting: rgb(0xEE, 0xD4, 0x9F),
        muted: rgb(0x80, 0x87, 0xA2),
        text: rgb(0xCD, 0xD6, 0xF4),
        error: rgb(0xF3, 0x8B, 0xA8),
        rule: rgb(0x45, 0x45, 0x5D),
    }
}

fn terminal() -> Palette {
    Palette {
        bg: Color::Reset,
        panel: Color::Reset,
        selected: Color::Reset,
        accent: Color::Cyan,
        you: Color::Cyan,
        claude: Color::Magenta,
        running: Color::Green,
        waiting: Color::Yellow,
        muted: Color::DarkGray,
        text: Color::Reset,
        error: Color::Red,
        rule: Color::DarkGray,
    }
}

fn monochrome() -> Palette {
    Palette {
        bg: Color::Reset,
        panel: Color::Reset,
        selected: Color::Reset,
        accent: Color::Reset,
        you: Color::Reset,
        claude: Color::Reset,
        running: Color::Reset,
        waiting: Color::Reset,
        muted: Color::Reset,
        text: Color::Reset,
        error: Color::Reset,
        rule: Color::Reset,
    }
}

fn no_color() -> bool {
    crossterm::style::Colored::ansi_color_disabled()
}

fn terminal_theme() -> bool {
    std::env::var("CONCERTO_THEME").ok().as_deref() == Some("terminal")
}

fn current() -> Theme {
    static CURRENT: OnceLock<Theme> = OnceLock::new();
    *CURRENT.get_or_init(|| {
        let no_color = no_color();
        let use_terminal = terminal_theme();
        Theme {
            palette: if no_color {
                monochrome()
            } else if use_terminal {
                terminal()
            } else {
                nocturne()
            },
            inverse_mode_labels: no_color || use_terminal,
        }
    })
}

/// Mode labels need reverse video on the terminal palette and under `NO_COLOR`.
pub fn inverse_mode_labels() -> bool {
    current().inverse_mode_labels
}

pub fn palette() -> Palette {
    current().palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nocturne_matches_the_approved_truecolor_values() {
        let p = nocturne();
        assert_eq!(p.bg, Color::Rgb(0x15, 0x15, 0x1E));
        assert_eq!(p.panel, Color::Rgb(0x1C, 0x1C, 0x28));
        assert_eq!(p.selected, Color::Rgb(0x30, 0x30, 0x4A));
        assert_eq!(p.accent, Color::Rgb(0xB4, 0xA1, 0xFF));
        assert_eq!(p.you, Color::Rgb(0x89, 0xDC, 0xEB));
        assert_eq!(p.claude, Color::Rgb(0xF5, 0xA9, 0x7F));
        assert_eq!(p.running, Color::Rgb(0xA6, 0xDA, 0x95));
        assert_eq!(p.waiting, Color::Rgb(0xEE, 0xD4, 0x9F));
        assert_eq!(p.muted, Color::Rgb(0x80, 0x87, 0xA2));
        assert_eq!(p.text, Color::Rgb(0xCD, 0xD6, 0xF4));
        assert_eq!(p.error, Color::Rgb(0xF3, 0x8B, 0xA8));
        assert_eq!(p.rule, Color::Rgb(0x45, 0x45, 0x5D));
        assert_ne!(p.you, p.claude);
        assert_ne!(p.text, p.muted);
        assert_ne!(p.bg, p.panel);
    }

    #[test]
    fn terminal_palette_uses_named_colors() {
        let p = terminal();
        assert_eq!(p.bg, Color::Reset);
        assert_eq!(p.accent, Color::Cyan);
        assert_eq!(p.you, Color::Cyan);
        assert_eq!(p.claude, Color::Magenta);
        assert_eq!(p.running, Color::Green);
        assert_eq!(p.waiting, Color::Yellow);
        assert_eq!(p.error, Color::Red);
        assert_eq!(p.muted, Color::DarkGray);
        assert_eq!(p.rule, Color::DarkGray);
        assert_eq!(p.selected, Color::Reset);
        assert_eq!(p.text, Color::Reset);
        assert_ne!(p.selected, p.muted);
    }

    #[test]
    fn monochrome_palette_resets_every_field() {
        let p = monochrome();
        for color in [
            p.bg, p.panel, p.selected, p.accent, p.you, p.claude, p.running, p.waiting, p.muted,
            p.text, p.error, p.rule,
        ] {
            assert_eq!(color, Color::Reset);
        }
    }

    #[test]
    fn palette_follows_env_selection() {
        let selected = palette();
        if no_color() {
            assert_eq!(selected, monochrome());
            assert!(inverse_mode_labels());
        } else if terminal_theme() {
            assert_eq!(selected, terminal());
            assert!(inverse_mode_labels());
        } else {
            assert_eq!(selected, nocturne());
            assert!(!inverse_mode_labels());
        }
        assert_eq!(palette(), selected);
        assert_eq!(inverse_mode_labels(), current().inverse_mode_labels);
    }
}
