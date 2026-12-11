//! The app's colors, in a dark and a light form, and its sizes.

use std::sync::atomic::{AtomicBool, Ordering};

use ctx_core::config::{Appearance, TerminalColors};
use ctx_core::item::Tone;
use gpui_kit::prelude::*;
use gpui_kit::*;

pub const UI_FONT: &str = ".SystemUIFont";

/// A color in both of the app's appearances, as `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    dark: u32,
    light: u32,
}

impl Color {
    pub const fn new(dark: u32, light: u32) -> Color {
        Color { dark, light }
    }
}

/// Whether the app shows its light colors, and whether its terminals do.
static LIGHT: AtomicBool = AtomicBool::new(false);
static LIGHT_TERMINALS: AtomicBool = AtomicBool::new(false);

/// The color as the app shows it now.
pub fn themed(color: Color) -> Rgba {
    rgb(if LIGHT.load(Ordering::Relaxed) {
        color.light
    } else {
        color.dark
    })
}

pub fn terminals_are_light() -> bool {
    LIGHT_TERMINALS.load(Ordering::Relaxed)
}

/// Whether the app is light, with what the user chose and what the system shows.
pub fn is_light(appearance: Appearance, system: WindowAppearance) -> bool {
    match appearance {
        Appearance::System => matches!(
            system,
            WindowAppearance::Light | WindowAppearance::VibrantLight
        ),
        Appearance::Light => true,
        Appearance::Dark => false,
    }
}

/// Puts the app in its light or dark colors from the next frame on.
pub fn set_light(light: bool, terminals: TerminalColors) {
    LIGHT.store(light, Ordering::Relaxed);
    let terminals = light && terminals == TerminalColors::App;
    LIGHT_TERMINALS.store(terminals, Ordering::Relaxed);
}

pub const BACKGROUND: Color = Color::new(0x0e1013, 0xfbfbfc);
pub const SURFACE: Color = Color::new(0x121418, 0xf3f4f6);
pub const CARD: Color = Color::new(0x15181d, 0xffffff);
pub const RAISED: Color = Color::new(0x1a1d22, 0xe9ebef);
pub const SELECTED: Color = Color::new(0x22262d, 0xdfe3e9);
pub const BORDER: Color = Color::new(0x23272e, 0xdfe2e7);
pub const CONTROL_BORDER: Color = Color::new(0x2a2f37, 0xc9ced6);

pub const TEXT: Color = Color::new(0xe6e8eb, 0x1c1f24);
pub const SECONDARY: Color = Color::new(0x9aa1ab, 0x565d68);
pub const MUTED: Color = Color::new(0x858c96, 0x5f6671);
pub const FAINT: Color = Color::new(0x4a5059, 0xa4abb5);

/// Text on a filled button.
const ON_FILL: Color = Color::new(0xe6e8eb, 0xffffff);

pub const ACCENT: Color = Color::new(0x79aeff, 0x1f5fc4);
pub const LINK_HOVER: Color = Color::new(0xa9cbff, 0x164a9b);
pub const LIVE: Color = Color::new(0x7fd6c2, 0x0c6f5d);
pub const WAIT: Color = Color::new(0xe3a857, 0x8a5306);
pub const BAD: Color = Color::new(0xe5767b, 0xb02a33);
/// Claude's own entries and sessions.
pub const CLAUDE: Color = Color::new(0xb9a3f5, 0x6645bd);
/// Freezing.
pub const ICE: Color = Color::new(0x8ccfee, 0x0d688c);

/// The type scale. Every text size in the app is one of these.
/// Section headings, chips and key hints.
pub const SIZE_XS: f32 = 11.0;
/// Meta lines, links and small buttons.
pub const SIZE_SM: f32 = 12.0;
/// Body text.
pub const SIZE_BODY: f32 = 13.0;
/// The titles of dialogs, cards and the panel.
pub const SIZE_TITLE: f32 = 16.0;
/// The title of a page: the greeting, a note or a PR.
pub const SIZE_PAGE: f32 = 20.0;

pub const SIDEBAR_WIDTH: f32 = 248.0;
pub const PANEL_WIDTH: f32 = 340.0;
pub const PANEL_MIN_WIDTH: f32 = 260.0;
/// The narrowest the workspace gets when the panel is widened: room for a PR tab's toolbar and
/// an 80-column terminal.
pub const MAIN_MIN_WIDTH: f32 = 520.0;
pub const HEADER_HEIGHT: f32 = 40.0;
pub const TABS_HEIGHT: f32 = 36.0;

/// A chip's background and text colors for an item's tone.
pub fn chip(tone: Tone) -> (Color, Color) {
    match tone {
        Tone::Good => (Color::new(0x183b35, 0xd8f1ea), LIVE),
        Tone::Bad => (Color::new(0x3b1c20, 0xfae0e1), BAD),
        Tone::Busy => (Color::new(0x1f2b40, 0xdfeafb), LINK_HOVER),
        Tone::Warn => (Color::new(0x3a2e1a, 0xfaedd2), WAIT),
        Tone::Neutral => (
            Color::new(0x2a2f37, 0xe4e7eb),
            Color::new(0xc9cdd3, 0x434a54),
        ),
        Tone::Muted => (RAISED, MUTED),
    }
}

/// A section heading: small, spaced capitals.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(SIZE_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(themed(MUTED))
        .child(text.into().to_uppercase())
}

/// A section heading with an icon before it.
pub fn icon_heading(
    name: gpui_kit::assets::IconName,
    color: Color,
    text: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(super::icons::icon(name, 12.0, color))
        .child(heading(text))
}

/// The arrow beside a section that folds, pointing down while it is open.
pub fn disclosure(open: bool) -> Div {
    div()
        .flex_none()
        .w(px(10.0))
        .text_size(px(SIZE_XS))
        .text_color(themed(MUTED))
        .child(if open { "▾" } else { "▸" })
}

/// A count beside a heading, set apart from the heading's own text.
pub fn count_badge(n: usize) -> Div {
    pill(n.to_string(), chip(Tone::Muted))
}

/// A small rounded label.
pub fn pill(text: impl Into<SharedString>, (bg, fg): (Color, Color)) -> Div {
    div()
        .flex_none()
        .px(px(7.0))
        .py(px(1.0))
        .rounded(px(10.0))
        .bg(themed(bg))
        .text_color(themed(fg))
        .text_size(px(SIZE_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(text.into())
}

pub fn dot(color: Color) -> Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded(px(4.0))
        .bg(themed(color))
}

/// A dot drawn as a ring, for something at rest, such as a frozen project.
pub fn ring(color: Color) -> Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(themed(color))
}

/// What every full-size button starts from. GPUI allows one hover style, so each kind of button
/// adds its own colors and hover on top.
fn button_base(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .h(px(26.0))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(6.0))
        .border_1()
        .text_color(themed(TEXT))
        .cursor_pointer()
        .child(label.into())
}

/// An outlined button with a label, for most actions.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .border_color(themed(CONTROL_BORDER))
        .hover(|s| s.bg(themed(RAISED)))
}

/// A filled button for the main action of a view or dialog.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .text_color(themed(ON_FILL))
        .border_color(themed(Color::new(0x3d6bb0, 0x1c57b5)))
        .bg(themed(Color::new(0x2b4f86, 0x2463c7)))
        .hover(|s| s.bg(themed(Color::new(0x335d9c, 0x1c57b5))))
}

/// A red button for an action that ends or removes something.
pub fn danger(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .text_color(themed(ON_FILL))
        .border_color(themed(Color::new(0x8a3a40, 0xa3262f)))
        .bg(themed(Color::new(0x5c262b, 0xb9303a)))
        .hover(|s| s.bg(themed(Color::new(0x6e2d33, 0xa3262f))))
}

/// A small, quiet button for the title bar and the tab strip.
pub fn small_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .px(px(10.0))
        .py(px(3.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(themed(CONTROL_BORDER))
        .text_size(px(SIZE_SM))
        .text_color(themed(SECONDARY))
        .cursor_pointer()
        .hover(|s| s.bg(themed(RAISED)).text_color(themed(TEXT)))
        .child(label.into())
}

/// A text link for a secondary action beside other content, such as Show all.
pub fn link(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .text_size(px(SIZE_SM))
        .text_color(themed(ACCENT))
        .cursor_pointer()
        .hover(|s| s.text_color(themed(LINK_HOVER)))
        .child(label.into())
}

/// The keys that run a button's action, shown quietly inside the button, such as `⌘↩`.
pub fn keys(text: &'static str) -> Div {
    div().text_size(px(SIZE_XS)).opacity(0.7).child(text)
}

/// A check box, with a check mark when it is on.
pub fn checkbox(on: bool) -> Div {
    div()
        .flex_none()
        .size(px(14.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(themed(if on { ACCENT } else { CONTROL_BORDER }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| {
            d.bg(themed(ACCENT))
                .text_color(themed(BACKGROUND))
                .text_size(px(10.0))
                .line_height(px(10.0))
                .font_weight(FontWeight::BOLD)
                .child("✓")
        })
}

/// A row of choices of which one is on, with what choosing each does.
pub fn segmented(buttons: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    div()
        .flex_none()
        .flex()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(themed(RAISED))
        .children(buttons)
}

/// One choice of a `segmented` row.
pub fn segment(id: impl Into<ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .map(|d| {
            if on {
                d.bg(themed(CARD)).border_color(themed(CONTROL_BORDER))
            } else {
                d.text_color(themed(SECONDARY))
                    .hover(|s| s.text_color(themed(TEXT)))
            }
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::{
        ACCENT, Appearance, BACKGROUND, BAD, CARD, CLAUDE, Color, ICE, LINK_HOVER, LIVE, MUTED,
        RAISED, SECONDARY, SURFACE, TEXT, Tone, WAIT, WindowAppearance, chip, is_light,
    };

    /// The WCAG contrast ratio of two colors.
    fn contrast(a: u32, b: u32) -> f64 {
        let luminance = |c: u32| {
            let channel = |shift: u32| {
                let v = f64::from(c >> shift & 0xff) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_easy_to_read_on_every_surface() {
        let texts = [
            TEXT, SECONDARY, MUTED, ACCENT, LINK_HOVER, LIVE, WAIT, BAD, CLAUDE, ICE,
        ];
        let surfaces = [BACKGROUND, SURFACE, CARD, RAISED];
        let mut pairs: Vec<(Color, Color)> = texts
            .iter()
            .flat_map(|t| surfaces.iter().map(|s| (*s, *t)))
            .collect();
        pairs.extend(
            [
                Tone::Good,
                Tone::Bad,
                Tone::Busy,
                Tone::Warn,
                Tone::Neutral,
                Tone::Muted,
            ]
            .map(chip),
        );
        for (under, text) in pairs {
            assert!(
                contrast(text.dark, under.dark) >= 4.5,
                "{text:x?} on {under:x?}"
            );
            assert!(
                contrast(text.light, under.light) >= 4.5,
                "{text:x?} on {under:x?}"
            );
        }
    }

    #[test]
    fn the_system_decides_only_when_the_user_leaves_it_to() {
        use WindowAppearance::{Dark, Light, VibrantDark, VibrantLight};
        for system in [Light, VibrantLight] {
            assert!(is_light(Appearance::System, system));
            assert!(!is_light(Appearance::Dark, system));
        }
        for system in [Dark, VibrantDark] {
            assert!(!is_light(Appearance::System, system));
            assert!(is_light(Appearance::Light, system));
        }
    }
}
