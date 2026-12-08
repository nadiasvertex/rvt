//! The app's colors and sizes, from the mock-up.

use ctx_core::item::Tone;
use gpui_kit::prelude::*;
use gpui_kit::*;

pub const UI_FONT: &str = ".SystemUIFont";

pub const BACKGROUND: u32 = 0x0e1013;
pub const SURFACE: u32 = 0x121418;
pub const CARD: u32 = 0x15181d;
pub const RAISED: u32 = 0x1a1d22;
pub const SELECTED: u32 = 0x22262d;
pub const BORDER: u32 = 0x23272e;
pub const CONTROL_BORDER: u32 = 0x2a2f37;

pub const TEXT: u32 = 0xe6e8eb;
pub const SECONDARY: u32 = 0x9aa1ab;
pub const MUTED: u32 = 0x858c96;
pub const FAINT: u32 = 0x4a5059;

pub const ACCENT: u32 = 0x79aeff;
pub const LINK_HOVER: u32 = 0xa9cbff;
pub const LIVE: u32 = 0x7fd6c2;
pub const WAIT: u32 = 0xe3a857;
pub const BAD: u32 = 0xe5767b;
/// Claude's own entries and sessions.
pub const CLAUDE: u32 = 0xb9a3f5;
/// Freezing.
pub const ICE: u32 = 0x8ccfee;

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
pub fn chip(tone: Tone) -> (u32, u32) {
    match tone {
        Tone::Good => (0x183b35, LIVE),
        Tone::Bad => (0x3b1c20, BAD),
        Tone::Busy => (0x1f2b40, LINK_HOVER),
        Tone::Warn => (0x3a2e1a, WAIT),
        Tone::Neutral => (CONTROL_BORDER, 0xc9cdd3),
        Tone::Muted => (RAISED, MUTED),
    }
}

/// A section heading: small, spaced capitals.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(SIZE_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(text.into().to_uppercase())
}

/// A section heading with an icon before it.
pub fn icon_heading(
    name: gpui_kit::assets::IconName,
    color: u32,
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
        .text_color(rgb(MUTED))
        .child(if open { "▾" } else { "▸" })
}

/// A count beside a heading, set apart from the heading's own text.
pub fn count_badge(n: usize) -> Div {
    pill(n.to_string(), chip(Tone::Muted))
}

/// A small rounded label.
pub fn pill(text: impl Into<SharedString>, (bg, fg): (u32, u32)) -> Div {
    div()
        .flex_none()
        .px(px(7.0))
        .py(px(1.0))
        .rounded(px(10.0))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(SIZE_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(text.into())
}

pub fn dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded(px(4.0))
        .bg(rgb(color))
}

/// A dot drawn as a ring, for something at rest, such as a frozen project.
pub fn ring(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(rgb(color))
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
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .child(label.into())
}

/// An outlined button with a label, for most actions.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .border_color(rgb(CONTROL_BORDER))
        .hover(|s| s.bg(rgb(RAISED)))
}

/// A filled button for the main action of a view or dialog.
pub fn primary(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .border_color(rgb(0x3d6bb0))
        .bg(rgb(0x2b4f86))
        .hover(|s| s.bg(rgb(0x335d9c)))
}

/// A red button for an action that ends or removes something.
pub fn danger(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id, label)
        .border_color(rgb(0x8a3a40))
        .bg(rgb(0x5c262b))
        .hover(|s| s.bg(rgb(0x6e2d33)))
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
        .border_color(rgb(CONTROL_BORDER))
        .text_size(px(SIZE_SM))
        .text_color(rgb(SECONDARY))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
        .child(label.into())
}

/// A text link for a secondary action beside other content, such as Show all.
pub fn link(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .text_size(px(SIZE_SM))
        .text_color(rgb(ACCENT))
        .cursor_pointer()
        .hover(|s| s.text_color(rgb(LINK_HOVER)))
        .child(label.into())
}

/// The keys that run a button's action, shown quietly inside the button, such as `⌘↩`.
pub fn keys(text: &'static str) -> Div {
    div()
        .text_size(px(SIZE_XS))
        .text_color(rgb(MUTED))
        .child(text)
}

/// A check box, with a check mark when it is on.
pub fn checkbox(on: bool) -> Div {
    div()
        .flex_none()
        .size(px(14.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(rgb(if on { ACCENT } else { CONTROL_BORDER }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| {
            d.bg(rgb(ACCENT))
                .text_color(rgb(BACKGROUND))
                .text_size(px(10.0))
                .line_height(px(10.0))
                .font_weight(FontWeight::BOLD)
                .child("✓")
        })
}
