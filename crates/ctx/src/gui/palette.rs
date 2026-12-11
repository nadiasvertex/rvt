//! The terminal's colors: a dark and a light theme for the 16 ANSI colors, xterm's 256-color cube and gray
//! ramp, and the colors a program set for itself.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

struct Scheme {
    ansi: [u32; 16],
    foreground: Rgb,
    background: Rgb,
    selection: Rgb,
}

const DARK: Scheme = Scheme {
    ansi: [
        0x1d1f21, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7,
        0xc5c8c6, // normal
        0x666666, 0xd54e53, 0xb9ca4a, 0xe7c547, 0x7aa6da, 0xc397d8, 0x70c0b1,
        0xeaeaea, // bright
    ],
    foreground: hex(0xd8dadb),
    background: hex(0x17181a),
    selection: hex(0x3a4250),
};

/// White and bright white are grays here, so text in them shows.
const LIGHT: Scheme = Scheme {
    ansi: [
        0x24272d, 0xb3261e, 0x2b7420, 0x845c00, 0x1f5fbf, 0x8a3fa8, 0x0c6f7a,
        0x666d78, // normal
        0x57606a, 0xcf222e, 0x1a7f37, 0x9a6700, 0x0969da, 0x8250df, 0x1b7c83,
        0x4b535c, // bright
    ],
    foreground: hex(0x24272d),
    background: hex(0xfdfdfd),
    selection: hex(0xc9dcf8),
};

fn scheme() -> &'static Scheme {
    if super::theme::terminals_are_light() {
        &LIGHT
    } else {
        &DARK
    }
}

pub fn background() -> Rgb {
    scheme().background
}

pub fn selection() -> Rgb {
    scheme().selection
}

const fn hex(v: u32) -> Rgb {
    Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

/// Color `i` of the 256-color palette, before a program changes it.
pub fn indexed(i: u8) -> Rgb {
    match i {
        0..=15 => hex(scheme().ansi[i as usize]),
        16..=231 => {
            let i = i - 16;
            let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            Rgb {
                r: level(i / 36),
                g: level(i / 6 % 6),
                b: level(i % 6),
            }
        }
        _ => {
            let v = 8 + 10 * (i - 232);
            Rgb { r: v, g: v, b: v }
        }
    }
}

/// A color a third of the way to what is under it.
pub fn dim(c: Rgb, under: Rgb) -> Rgb {
    mix(c, under, 1, 3)
}

/// `c` moved `part / whole` of the way to `to`.
fn mix(c: Rgb, to: Rgb, part: u16, whole: u16) -> Rgb {
    let f = |a: u8, b: u8| ((u16::from(a) * (whole - part) + u16::from(b) * part) / whole) as u8;
    Rgb {
        r: f(c.r, to.r),
        g: f(c.g, to.g),
        b: f(c.b, to.b),
    }
}

/// How bright a color looks, from 0 to 255.
fn brightness(c: Rgb) -> i32 {
    (i32::from(c.r) * 299 + i32::from(c.g) * 587 + i32::from(c.b) * 114) / 1000
}

/// The least difference in brightness that keeps text readable.
const READABLE: i32 = 100;

/// The color to draw `text` in on `under`. A light terminal darkens or lightens text that would
/// not show, since a program that started in a dark one may still use its colors for it. Box and
/// block characters draw shapes, so they keep their color.
pub fn readable(text: char, fg: Rgb, under: Rgb) -> Rgb {
    if super::theme::terminals_are_light() && !('\u{2500}'..='\u{259f}').contains(&text) {
        contrasting(fg, under)
    } else {
        fg
    }
}

fn contrasting(fg: Rgb, under: Rgb) -> Rgb {
    let to = if brightness(under) > 127 {
        hex(0x000000)
    } else {
        hex(0xffffff)
    };
    (0..=8)
        .map(|part| mix(fg, to, part, 8))
        .find(|c| (brightness(*c) - brightness(under)).abs() >= READABLE)
        .unwrap_or(to)
}

/// A named color, unless the program changed it, which `colors` records.
pub fn named(name: NamedColor, colors: &Colors) -> Rgb {
    if let Some(c) = colors[name] {
        return c;
    }
    let n = name as usize;
    match name {
        NamedColor::Foreground | NamedColor::BrightForeground => scheme().foreground,
        NamedColor::Background => scheme().background,
        NamedColor::Cursor => scheme().foreground,
        NamedColor::DimForeground => dim(scheme().foreground, scheme().background),
        _ if n < 16 => resolve_index(n as u8, colors),
        // The dim colors follow Cursor in order, from DimBlack.
        _ => dim(
            resolve_index((n - NamedColor::DimBlack as usize) as u8, colors),
            scheme().background,
        ),
    }
}

fn resolve_index(i: u8, colors: &Colors) -> Rgb {
    colors[i as usize].unwrap_or_else(|| indexed(i))
}

/// The color of a cell's foreground or background.
pub fn resolve(color: Color, colors: &Colors) -> Rgb {
    match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => resolve_index(i, colors),
        Color::Named(name) => named(name, colors),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cube_and_ramp_follow_xterm() {
        assert_eq!(indexed(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            indexed(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(indexed(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(indexed(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            indexed(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }

    #[test]
    fn a_color_set_by_the_program_wins() {
        let mut colors = Colors::default();
        assert_eq!(named(NamedColor::Red, &colors), indexed(1));
        colors[NamedColor::Red] = Some(hex(0x123456));
        assert_eq!(named(NamedColor::Red, &colors), hex(0x123456));
        assert_eq!(resolve(Color::Indexed(1), &colors), hex(0x123456));
        assert_eq!(
            named(NamedColor::DimRed, &colors),
            dim(hex(0x123456), background())
        );
    }

    #[test]
    fn text_that_would_not_show_is_made_to() {
        let white = hex(0xffffff);
        let shown = contrasting(hex(0xe6e8eb), white);
        assert!(brightness(white) - brightness(shown) >= READABLE);
        let on_dark = contrasting(hex(0x24272d), hex(0x303030));
        assert!(brightness(on_dark) - brightness(hex(0x303030)) >= READABLE);
        // Text that already shows keeps its color.
        assert_eq!(contrasting(hex(0xb3261e), white), hex(0xb3261e));
    }

    #[test]
    fn the_themes_own_colors_are_readable() {
        for scheme in [&DARK, &LIGHT] {
            assert_eq!(
                contrasting(scheme.foreground, scheme.background),
                scheme.foreground
            );
        }
        for color in LIGHT.ansi {
            assert_eq!(contrasting(hex(color), LIGHT.background), hex(color));
        }
    }
}
