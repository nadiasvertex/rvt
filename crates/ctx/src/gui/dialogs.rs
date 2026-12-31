//! The dialogs for actions that need input: setting a wait, making a project, freezing one,
//! editing its handoff and picking from a list.
//! Each runs its ctx operation on a background thread and closes when it succeeds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use ctx_core::brief::{self, Draft, Stage};
use ctx_core::config::{self, Appearance, Config, TerminalColors};
use ctx_core::item::{self, Hosts, ItemRef, ItemState, ParseContext};
use ctx_core::plan::{Plan, StepStatus};
use ctx_core::store::{self, Handoff, Project};
use ctx_core::wait::{self, Condition};
use ctx_core::{ops, refresh};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::bridge::Bridge;
use super::text;
use super::theme::*;

actions!(dialog, [Confirm]);

/// What a dialog tells the window.
pub enum DialogEvent {
    Close,
    /// A project was made; the window selects it.
    Created(String),
    /// The user confirmed the action a `ConfirmDialog` asked about.
    Confirmed,
    /// The user picked the option at this index in a `PickDialog`.
    Picked(usize),
    /// The user changed a setting, which the window takes up.
    SettingsChanged,
    /// The dialog finished its work on a project; the window goes home and shows this note.
    Home(String),
}

/// The wait condition the user typed, in the form `ctx wait` takes.
pub fn parse_wait(project: &Project, text: &str) -> Result<Option<Condition>, String> {
    let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if words.is_empty() {
        return Ok(None);
    }
    ops::parse_wait(project, &words).map(Some)
}

/// Runs a ctx operation on a background thread.
fn run(
    cx: &mut App,
    op: impl FnOnce() -> Result<Option<String>> + Send + 'static,
) -> Task<Result<Option<String>>> {
    cx.background_spawn(async move { op() })
}

/// A dialog's frame: a title, the body, an error line and the buttons.
fn frame(
    title: &str,
    body: impl IntoElement,
    error: Option<&str>,
    buttons: impl IntoElement,
    width: f32,
) -> Div {
    div()
        .w(px(width))
        .p(px(20.0))
        .rounded(px(12.0))
        .bg(themed(SURFACE))
        .border_1()
        .border_color(themed(CONTROL_BORDER))
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .text_size(px(SIZE_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .child(body)
        .children(error.map(|e| div().text_color(themed(BAD)).child(e.to_string())))
        .child(div().flex().justify_end().gap(px(8.0)).child(buttons))
}

fn label(text: &str) -> Div {
    div()
        .text_size(px(SIZE_SM))
        .text_color(themed(SECONDARY))
        .child(text.to_string())
}

/// Asks before an action that is hard to undo, saying what it will do.
pub struct ConfirmDialog {
    title: String,
    lines: Vec<String>,
    action: String,
}

impl EventEmitter<DialogEvent> for ConfirmDialog {}

impl ConfirmDialog {
    pub fn new(title: String, lines: Vec<String>, action: String) -> Self {
        ConfirmDialog {
            title,
            lines,
            action,
        }
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_color(themed(SECONDARY))
            .children(self.lines.iter().map(|l| div().child(l.clone())));
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("confirm-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                danger("confirm-ok", self.action.clone())
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Confirmed))),
            );
        frame(&self.title, body, None, buttons, 460.0)
            .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(DialogEvent::Confirmed)))
    }
}

/// The app's settings. Each change is saved to the config file and takes effect at once.
pub struct SettingsDialog {
    settings: Option<Config>,
    error: Option<String>,
}

impl EventEmitter<DialogEvent> for SettingsDialog {}

impl SettingsDialog {
    pub fn new() -> Self {
        let mut dialog = SettingsDialog {
            settings: None,
            error: None,
        };
        dialog.read();
        dialog
    }

    fn read(&mut self) {
        match config::read() {
            Ok(settings) => self.settings = Some(settings),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn set<V: Into<config::Value>>(
        &mut self,
        section: &str,
        key: &str,
        to: V,
        cx: &mut Context<Self>,
    ) {
        self.error = config::set(section, key, to)
            .err()
            .map(|e| format!("Could not save the setting: {e:#}"));
        self.read();
        cx.emit(DialogEvent::SettingsChanged);
        cx.notify();
    }

    fn rows(&self, settings: &Config, cx: &mut Context<Self>) -> Div {
        let appearance = [
            ("System", Appearance::System),
            ("Light", Appearance::Light),
            ("Dark", Appearance::Dark),
        ]
        .map(|(name, to)| {
            segment(name, name, settings.app.appearance == to).on_click(
                cx.listener(move |d, _, _, cx| d.set("app", "appearance", to.as_str(), cx)),
            )
        });
        let terminals = [
            ("Match the app", TerminalColors::App),
            ("Always dark", TerminalColors::Dark),
        ]
        .map(|(name, to)| {
            segment(name, name, settings.app.terminals == to).on_click(
                cx.listener(move |d, _, _, cx| d.set("app", "terminals", to.as_str(), cx)),
            )
        });
        let (close, summarize) = (
            settings.workspace.close_on_freeze,
            settings.claude.summarize_on_freeze,
        );
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(heading("Appearance"))
            .child(setting("App", segmented(appearance)))
            .child(setting("Terminals", segmented(terminals)))
            .child(heading("When you freeze a project").mt(px(8.0)))
            .child(
                check_row(
                    "set-close",
                    close,
                    "Start with closing the project's tabs checked",
                )
                .on_click(
                    cx.listener(move |d, _, _, cx| {
                        d.set("workspace", "close_on_freeze", !close, cx)
                    }),
                ),
            )
            .child(
                check_row(
                    "set-summary",
                    summarize,
                    "Have Claude suggest a summary afterward",
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.set("claude", "summarize_on_freeze", !summarize, cx)
                })),
            )
            .child(heading("Project data").mt(px(8.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .child(ctx_core::paths::tilde(&store::home())),
                    )
                    .child(
                        link("settings-data", "Show in Finder")
                            .on_click(cx.listener(|d, _, _, cx| d.show_data(cx))),
                    ),
            )
    }

    fn show_data(&mut self, cx: &mut Context<Self>) {
        let dir = store::home();
        if let Err(e) = std::process::Command::new("open").arg(&dir).spawn() {
            self.error = Some(format!("Could not open {}: {e}", dir.display()));
            cx.notify();
        }
    }

    fn open_file(&mut self, cx: &mut Context<Self>) {
        let opened = std::process::Command::new("open")
            .arg("-t")
            .arg(config::path())
            .spawn();
        if let Err(e) = opened {
            self.error = Some(format!("Could not open the config file: {e}"));
            cx.notify();
        }
    }
}

/// A setting's name with its control at the right.
fn setting(name: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(name)
        .child(control)
}

/// A setting that is on or off.
fn check_row(id: &'static str, on: bool, text: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .child(checkbox(on))
        .child(text)
}

impl Render for SettingsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.settings.clone() {
            Some(settings) => self.rows(&settings, cx),
            None => div(),
        };
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("settings-file", "Open config file")
                    .on_click(cx.listener(|d, _, _, cx| d.open_file(cx))),
            )
            .child(
                primary("settings-done", "Done")
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            );
        frame("Settings", body, self.error.as_deref(), buttons, 480.0)
            .on_action(cx.listener(|_, _: &Confirm, _, cx| cx.emit(DialogEvent::Close)))
    }
}

/// One thing a project can wait on, offered in the wait dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub condition: Condition,
    /// A second line, such as the item's title.
    pub detail: String,
}

/// A wait condition in words for the wait dialog's list, such as `Any activity on PR 4711`.
pub fn choice_title(condition: &Condition) -> String {
    match condition {
        Condition::Manual { text } => text.clone(),
        Condition::Review { label, .. } => format!("Any activity on {label}"),
        Condition::Closed { item, label } if item.starts_with("wi-") => {
            format!("{label} to be done or closed")
        }
        Condition::Closed { label, .. } => format!("{label} to merge or close"),
        Condition::CiDone { label, .. } => format!("CI to finish on {label}"),
        Condition::Comment { label, .. } => format!("A comment on {label}"),
        Condition::WorkItemState { label, state, .. } => format!("{label} to reach {state}"),
        Condition::Until { .. } => {
            let mut text = condition.describe();
            text.replace_range(..1, "U");
            text
        }
        Condition::Claude { .. } => "Claude to stop or ask for input".into(),
        Condition::Command { .. } => "A command started with ctx run to finish".into(),
        Condition::Any { .. } => format!("Any {}", condition.describe()),
        Condition::OpenReviews { .. } => "Any activity on any open PR or MR".into(),
    }
}

/// The waits the dialog offers for a project: what ctx can watch on each open item, a Claude
/// session, and a few times.
pub fn wait_choices(
    project: &Project,
    items: &BTreeMap<String, ItemState>,
    now: DateTime<Utc>,
) -> Vec<Choice> {
    let mut choices = Vec::new();
    let reviews = ops::open_reviews(project, items);
    if !reviews.is_empty() {
        choices.push(Choice {
            condition: wait::open_reviews(reviews),
            detail: "Whichever moves first, and the ones you add to the project later.".into(),
        });
    }
    for item in project.refs() {
        let state = items.get(&item.key());
        if state.is_some_and(|s| !s.open) {
            continue;
        }
        choices.extend(item_choices(item, state));
    }
    choices.push(Choice {
        condition: Condition::Claude { terminal: None },
        detail: "Any Claude session in this project.".into(),
    });
    let tomorrow = (now.with_timezone(&chrono::Local) + chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    for when in ["1h", tomorrow.as_str(), "mon"] {
        if let Some(at) = wait::parse_when(when, now) {
            choices.push(Choice {
                condition: Condition::Until { at },
                detail: String::new(),
            });
        }
    }
    first_of_each(choices)
}

/// The waits the dialog offers for one item: what ctx can watch on it.
pub fn item_wait_choices(item: &ItemRef, items: &BTreeMap<String, ItemState>) -> Vec<Choice> {
    item_choices(item, items.get(&item.key()))
}

/// What ctx can watch on an item: activity, CI on a PR or MR, and the item closing.
fn item_choices(item: &ItemRef, state: Option<&ItemState>) -> Vec<Choice> {
    let (key, label) = (item.key(), item.label());
    let activity = Condition::Review {
        item: key.clone(),
        label: label.clone(),
        after: None,
        status: None,
    };
    let conditions = match item {
        item if item.is_review() => vec![
            activity,
            Condition::CiDone {
                item: key.clone(),
                label: label.clone(),
            },
            Condition::Closed { item: key, label },
        ],
        ItemRef::WorkItem { .. } => vec![activity, Condition::Closed { item: key, label }],
        _ => Vec::new(),
    };
    let detail = state.map(|s| s.title.clone()).unwrap_or_default();
    conditions
        .into_iter()
        .map(|condition| Choice {
            condition,
            detail: detail.clone(),
        })
        .collect()
}

/// Keeps only the first of the choices that describe the same wait.
fn first_of_each(mut choices: Vec<Choice>) -> Vec<Choice> {
    let mut seen = std::collections::HashSet::new();
    choices.retain(|c| seen.insert(c.condition.describe()));
    choices
}

/// The round mark of a choice in the wait dialog, filled when picked.
fn mark(on: bool) -> Div {
    div()
        .size(px(12.0))
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(themed(if on { ACCENT } else { MUTED }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| {
            d.child(div().size(px(6.0)).rounded_full().bg(themed(ACCENT)))
        })
}

/// The square mark of a choice in a list that takes several, filled when picked.
fn check_mark(on: bool) -> Div {
    div()
        .size(px(12.0))
        .flex_none()
        .rounded(px(3.0))
        .border_1()
        .border_color(themed(if on { ACCENT } else { MUTED }))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| {
            d.child(div().size(px(6.0)).rounded(px(1.0)).bg(themed(ACCENT)))
        })
}

/// A row of a list to pick one from: a round mark, the title, and a second line.
fn choice_row(id: ElementId, on: bool, title: String, detail: &str) -> Stateful<Div> {
    marked_row(id, mark(on), on, title, detail)
}

/// A row of a list to pick from: its mark, the title, and a second line.
fn marked_row(id: ElementId, mark: Div, on: bool, title: String, detail: &str) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .flex()
        .gap(px(10.0))
        .cursor_pointer()
        .when(on, |d| d.bg(themed(SELECTED)))
        .when(!on, |d| d.hover(|s| s.bg(themed(RAISED))))
        .child(mark.mt(px(3.0)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(title)
                .when(!detail.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(SIZE_SM))
                            .text_color(themed(SECONDARY))
                            .truncate()
                            .child(detail.to_string()),
                    )
                }),
        )
}

/// Which of `choices` the project waits on now. What it waits on that the list lacks is added
/// to the list, so saving the dialog keeps it unless the user takes it out.
fn standing_choices(choices: &mut Vec<Choice>, standing: Option<&Condition>) -> BTreeSet<usize> {
    let parts = standing.map(Condition::alternatives).unwrap_or_default();
    parts
        .into_iter()
        .map(|part| {
            let said = part.describe();
            let listed = choices.iter().position(|c| c.condition.describe() == said);
            listed.unwrap_or_else(|| {
                choices.push(Choice {
                    condition: part.clone(),
                    detail: String::new(),
                });
                choices.len() - 1
            })
        })
        .collect()
}

/// Sets or removes the project's wait, picked from a list or typed. With several picked, the
/// first to be met ends the wait.
pub struct WaitDialog {
    project: Project,
    title: String,
    bridge: Bridge,
    choices: Vec<Choice>,
    picked: BTreeSet<usize>,
    /// Whether what the user typed counts as picked too.
    typed: bool,
    input: Entity<InputState>,
    error: Option<String>,
    busy: bool,
    _events: Subscription,
}

impl EventEmitter<DialogEvent> for WaitDialog {}

impl WaitDialog {
    pub fn new(
        project: Project,
        title: String,
        mut choices: Vec<Choice>,
        bridge: Bridge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Something else, such as ci 4711 or until thu")
        });
        let events = cx.subscribe_in(&input, window, |d, input, event, _, cx| match event {
            InputEvent::Change => {
                d.typed = !input.read(cx).value().trim().is_empty();
                d.error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => d.save(cx),
            _ => {}
        });
        let standing = project.wait.as_ref().filter(|w| w.is_waiting());
        let picked = standing_choices(&mut choices, standing.map(|w| &w.condition));
        WaitDialog {
            project,
            title,
            bridge,
            choices,
            picked,
            typed: false,
            input,
            error: None,
            busy: false,
            _events: events,
        }
    }

    /// The condition the dialog would save, or why it cannot.
    fn condition(&self, cx: &App) -> Result<Condition, String> {
        let picked = self
            .picked
            .iter()
            .map(|&i| self.choices[i].condition.clone());
        let typed = match self.typed {
            true => parse_wait(&self.project, &self.input.read(cx).value())?,
            false => None,
        };
        wait::any_of(picked.chain(typed)).ok_or_else(|| "Pick what the project waits on.".into())
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        match self.condition(cx) {
            Ok(condition) => self.set(Some(condition), cx),
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn set(&mut self, condition: Option<Condition>, cx: &mut Context<Self>) {
        self.busy = true;
        let bridge = self.bridge.clone();
        let slug = self.project.slug.clone();
        let what = condition.as_ref().map(Condition::describe);
        let task = run(cx, move || {
            let step = ops::wait_on(&bridge, &slug, condition)?;
            what.map(|what| ops::wait_note(&slug, &what, step.as_ref()))
                .transpose()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| d.finish(result, cx));
        })
        .detach();
        cx.notify();
    }

    /// Setting a wait goes home, so the project is seen moving to Waiting; clearing one stays.
    fn finish(&mut self, result: Result<Option<String>>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(Some(note)) => cx.emit(DialogEvent::Home(note)),
            Ok(None) => cx.emit(DialogEvent::Close),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }
}

impl Render for WaitDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.project.waiting();
        let mut list = div()
            .id("wait-choices")
            .max_h(px(440.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (i, choice) in self.choices.iter().enumerate() {
            let on = self.picked.contains(&i);
            list = list.child(
                marked_row(
                    ElementId::NamedInteger("wait-choice".into(), i as u64),
                    check_mark(on),
                    on,
                    choice_title(&choice.condition),
                    &choice.detail,
                )
                .on_click(cx.listener(move |d, _, _, cx| {
                    if !d.picked.remove(&i) {
                        d.picked.insert(i);
                    }
                    d.error = None;
                    cx.notify();
                })),
            );
        }
        // Something else: the mark sits beside the input, and typing picks it.
        let typed = self.typed;
        let typed_row = div()
            .id("wait-typed")
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .when(typed, |d| d.bg(themed(SELECTED)))
            .on_click(cx.listener(|d, _, window, cx| {
                d.error = None;
                d.input.update(cx, |i, cx| i.focus(window, cx));
                cx.notify();
            }))
            .child(check_mark(typed))
            .child(div().flex_1().child(Input::new(&self.input)));
        // What a typed wait comes to, so the user knows whether ctx can check it.
        let typed_note = typed
            .then(|| parse_wait(&self.project, &self.input.read(cx).value()))
            .and_then(|r| r.ok().flatten())
            .map(|c| match c {
                Condition::Manual { .. } => None,
                c => Some(label(&format!("ctx will watch for {}.", c.describe()))),
            });
        let manual = matches!(self.condition(cx), Ok(Condition::Manual { .. }));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(
                self.project
                    .wait
                    .as_ref()
                    .filter(|w| w.is_waiting())
                    .map(|w| label(&format!("Now waiting on {}.", w.condition.describe()))),
            )
            .child(label(
                "Pick one or more. The first to happen ends the wait.",
            ))
            .child(list)
            .child(typed_row)
            .children(typed_note.flatten().map(|n| n.pl(px(32.0))))
            .when(manual, |d| {
                d.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(themed(WAIT))
                        .text_color(themed(WAIT))
                        .text_size(px(SIZE_SM))
                        .child(
                            "ctx can't check this, so no alarm will be set. You will need to \
                             check it yourself and remove the wait when it is done.",
                        ),
                )
            });
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .when(waiting, |d| {
                d.child(
                    button("wait-remove", "Remove wait")
                        .on_click(cx.listener(|d, _, _, cx| d.set(None, cx))),
                )
            })
            .child(
                button("wait-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                primary("wait-save", if self.busy { "Saving…" } else { "Wait" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.save(cx))),
            );
        frame(&self.title, body, self.error.as_deref(), buttons, 520.0)
            .on_action(cx.listener(|d, _: &Confirm, _, cx| d.save(cx)))
    }
}

/// An option in a `PickDialog`.
pub struct Pick {
    pub title: String,
    pub detail: String,
}

/// Picks one option from a list, such as the project to add an item to. The window runs what
/// the pick means.
pub struct PickDialog {
    title: String,
    action: &'static str,
    empty: &'static str,
    options: Vec<Pick>,
    picked: Option<usize>,
    error: Option<String>,
}

impl EventEmitter<DialogEvent> for PickDialog {}

impl PickDialog {
    /// `empty` is what the dialog says when there is nothing to pick.
    pub fn new(
        title: String,
        action: &'static str,
        empty: &'static str,
        options: Vec<Pick>,
    ) -> Self {
        PickDialog {
            title,
            action,
            empty,
            picked: (options.len() == 1).then_some(0),
            options,
            error: None,
        }
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        match self.picked {
            Some(i) => cx.emit(DialogEvent::Picked(i)),
            None => {
                self.error = Some("Pick one from the list.".into());
                cx.notify();
            }
        }
    }
}

impl Render for PickDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("pick-options")
            .max_h(px(440.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (i, option) in self.options.iter().enumerate() {
            list = list.child(
                choice_row(
                    ElementId::NamedInteger("pick".into(), i as u64),
                    self.picked == Some(i),
                    option.title.clone(),
                    &option.detail,
                )
                .on_click(cx.listener(move |d, event: &ClickEvent, _, cx| {
                    d.picked = Some(i);
                    d.error = None;
                    // A double click picks at once.
                    if event.click_count() == 2 {
                        d.pick(cx);
                    }
                    cx.notify();
                })),
            );
        }
        let body = if self.options.is_empty() {
            div().text_color(themed(SECONDARY)).child(self.empty)
        } else {
            div().child(list)
        };
        let has_options = !self.options.is_empty();
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("pick-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .when(has_options, |d| {
                d.child(
                    primary("pick-ok", self.action)
                        .child(keys("⌘↩"))
                        .on_click(cx.listener(|d, _, _, cx| d.pick(cx))),
                )
            });
        frame(&self.title, body, self.error.as_deref(), buttons, 520.0)
            .on_action(cx.listener(|d, _: &Confirm, _, cx| d.pick(cx)))
    }
}

/// Adds an item to a project: one the user types in a form `ctx link` takes, or one of their
/// unfiled items.
pub struct AddItemDialog {
    project: Project,
    config: Arc<Option<Config>>,
    input: Entity<InputState>,
    unfiled: Vec<(ItemRef, Pick)>,
    picked: Option<usize>,
    error: Option<String>,
    busy: bool,
    _events: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for AddItemDialog {}

impl AddItemDialog {
    pub fn new(
        project: Project,
        unfiled: Vec<(ItemRef, Pick)>,
        config: Arc<Option<Config>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("URL, pr 123, #456, !78, owner/repo#12 or branch")
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let events = vec![
            cx.subscribe_in(&input, window, |d, input, event, _, cx| match event {
                InputEvent::PressEnter { .. } => d.add(cx),
                // Typing replaces the picked unfiled item. Picking one clears the text, which must
                // not clear the pick.
                InputEvent::Change if !input.read(cx).value().trim().is_empty() => {
                    d.picked = None;
                    d.error = None;
                    cx.notify();
                }
                _ => {}
            }),
        ];
        AddItemDialog {
            project,
            config,
            input,
            unfiled,
            picked: None,
            error: None,
            busy: false,
            _events: events,
        }
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let typed = self.input.read(cx).value().trim().to_string();
        let picked = self.picked.map(|i| self.unfiled[i].0.clone());
        if typed.is_empty() && picked.is_none() {
            self.error = Some(if self.unfiled.is_empty() {
                "Type the item to add.".into()
            } else {
                "Type the item to add, or pick one from the list.".into()
            });
            cx.notify();
            return;
        }
        let (slug, config) = (self.project.slug.clone(), self.config.clone());
        let cwd = self
            .project
            .dir
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_default();
        self.busy = true;
        self.error = None;
        let task = run(cx, move || {
            let cfg = config.as_ref().as_ref();
            let item = match picked {
                Some(item) => item,
                None => parse_item(&typed, cfg, &cwd)?,
            };
            if !ops::add_item(&slug, item.clone())? {
                return Err(anyhow!("{} is already in the project.", item.label()));
            }
            if let Some(cfg) = cfg {
                refresh::fetch(cfg, std::slice::from_ref(&item), &|_| {});
            }
            Ok(None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| {
                d.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Close),
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// Reads an item the user typed, as `ctx link` does, with `cwd` for a branch or a path.
fn parse_item(text: &str, cfg: Option<&Config>, cwd: &std::path::Path) -> Result<ItemRef> {
    let context = ParseContext {
        cwd,
        gitlab_host: cfg.and_then(|c| c.gitlab.as_ref()).map(|g| g.host.as_str()),
        gitlab_group: cfg
            .and_then(|c| c.gitlab.as_ref())
            .map(|g| g.group.as_str()),
        hosts: cfg.map(Hosts::of).unwrap_or_default(),
    };
    item::parse(text, &context)
}

impl Render for AddItemDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(Input::new(&self.input))
            .child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .child("A branch is read in the project's directory: `branch` for the current one, or `branch:name`."),
            );
        if !self.unfiled.is_empty() {
            let mut list = div()
                .id("add-unfiled")
                .max_h(px(320.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));
            for (i, (_, option)) in self.unfiled.iter().enumerate() {
                list = list.child(
                    choice_row(
                        ElementId::NamedInteger("add-unfiled".into(), i as u64),
                        self.picked == Some(i),
                        option.title.clone(),
                        &option.detail,
                    )
                    .on_click(cx.listener(
                        move |d, event: &ClickEvent, window, cx| {
                            d.picked = Some(i);
                            d.error = None;
                            d.input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            if event.click_count() == 2 {
                                d.add(cx);
                            }
                            cx.notify();
                        },
                    )),
                );
            }
            body = body
                .child(
                    div()
                        .pt(px(6.0))
                        .child(label("Or one of your unfiled items")),
                )
                .child(list);
        }
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("add-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                primary("add-ok", if self.busy { "Adding…" } else { "Add" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.add(cx))),
            );
        let title = format!("Add an item to {}", self.project.name);
        frame(&title, body, self.error.as_deref(), buttons, 560.0)
            .on_action(cx.listener(|d, _: &Confirm, _, cx| d.add(cx)))
    }
}

/// Makes a new project.
pub struct NewProjectDialog {
    name: Entity<InputState>,
    dir: Entity<InputState>,
    error: Option<String>,
    busy: bool,
    _events: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for NewProjectDialog {}

impl NewProjectDialog {
    pub fn new(dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Project name"));
        let dir = cx.new(|cx| {
            InputState::new(window, cx).default_value(dir.to_string_lossy().into_owned())
        });
        name.update(cx, |i, cx| i.focus(window, cx));
        let mut events = Vec::new();
        for input in [&name, &dir] {
            events.push(cx.subscribe_in(input, window, |d, _, event, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    d.create(cx);
                }
            }));
        }
        NewProjectDialog {
            name,
            dir,
            error: None,
            busy: false,
            _events: events,
        }
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let dir = PathBuf::from(self.dir.read(cx).value().trim());
        if name.is_empty() {
            self.error = Some("Give the project a name.".into());
            cx.notify();
            return;
        }
        if !dir.is_dir() {
            self.error = Some(format!("{} is not a directory.", dir.display()));
            cx.notify();
            return;
        }
        self.busy = true;
        let task = run(cx, move || ops::create(&name, &dir).map(|p| Some(p.slug)));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| {
                d.busy = false;
                match result {
                    Ok(slug) => cx.emit(DialogEvent::Created(slug.unwrap_or_default())),
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for NewProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(label("Name"))
            .child(Input::new(&self.name))
            .child(label("Directory"))
            .child(Input::new(&self.dir))
            .child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .child("In a git repository, the current branch becomes the first item."),
            );
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("new-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                primary("new-create", if self.busy { "Creating…" } else { "Create" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.create(cx))),
            );
        frame("New project", body, self.error.as_deref(), buttons, 520.0)
            .on_action(cx.listener(|d, _: &Confirm, _, cx| d.create(cx)))
    }
}

/// Edits what the user is doing and the next step, without freezing the project.
pub struct HandoffDialog {
    project: Project,
    /// The active plan's step in progress and next step, which stand in for Doing and Next.
    steps: Option<PlanSteps>,
    doing: Entity<TextareaState>,
    next: Entity<TextareaState>,
    error: Option<String>,
    busy: bool,
}

impl EventEmitter<DialogEvent> for HandoffDialog {}

/// What the active plan says the user is doing and does next, shown in place of the fields.
#[derive(Clone)]
struct PlanSteps {
    doing: String,
    next: String,
    /// The step a wait set now would block.
    current: String,
}

impl PlanSteps {
    fn of(project: &Project) -> Option<PlanSteps> {
        let plan = ctx_core::planning::active(&project.slug)?;
        let (doing, next) = ctx_core::planning::doing_and_next(project);
        let current = plan
            .current()
            .map(|s| format!("{} {}", s.id, s.title))
            .unwrap_or_default();
        Some(PlanSteps {
            doing,
            next,
            current,
        })
    }

    fn view(&self) -> Div {
        let row = |label: &str, value: &str| {
            div()
                .flex()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(56.0))
                        .flex_none()
                        .text_color(themed(MUTED))
                        .child(label.to_string()),
                )
                .child(div().flex_1().min_w(px(0.0)).child(value.to_string()))
        };
        let none = |text: &str| {
            if text.trim().is_empty() {
                "Nothing".to_string()
            } else {
                text.to_string()
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(themed(BORDER))
            .child(label("From the plan"))
            .child(row("Doing", &none(&self.doing)))
            .child(row("Next", &none(&self.next)))
    }
}

impl HandoffDialog {
    pub fn new(project: Project, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: String, placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 6)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let steps = PlanSteps::of(&project);
        let (doing, next) = match &steps {
            Some(_) => {
                let left = project
                    .left_off
                    .as_ref()
                    .map(|l| l.text.clone())
                    .unwrap_or_default();
                (
                    field(
                        left,
                        "What the plan does not record: work half done, a thread to pick up",
                        cx,
                    ),
                    field(String::new(), "", cx),
                )
            }
            None => {
                let (doing, next) = ctx_core::planning::doing_and_next(&project);
                (
                    field(doing, "What you are doing", cx),
                    field(next, "The next step", cx),
                )
            }
        };
        doing.update(cx, |i, cx| i.focus(window, cx));
        HandoffDialog {
            project,
            steps,
            doing,
            next,
            error: None,
            busy: false,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let slug = self.project.slug.clone();
        let doing = self.doing.read(cx).value().to_string();
        let next = self.next.read(cx).value().to_string();
        let planned = self.steps.is_some();
        self.busy = true;
        self.error = None;
        let task = run(cx, move || {
            if planned {
                ops::set_left_off(&slug, &doing)?;
            } else {
                ops::set_handoff(&slug, &doing, &next)?;
            }
            Ok(None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| {
                d.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Close),
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for HandoffDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.steps {
            Some(steps) => div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(steps.view())
                .child(label("Left off"))
                .child(Textarea::new(&self.doing))
                .child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(themed(MUTED))
                        .child("To do something before the next step, add a step to the plan."),
                ),
            None => div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(label("Doing"))
                .child(Textarea::new(&self.doing))
                .child(label("Next"))
                .child(Textarea::new(&self.next))
                .child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(themed(MUTED))
                        .child("To change what the project waits on, use Wait…"),
                ),
        };
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("handoff-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                primary("handoff-save", if self.busy { "Saving…" } else { "Save" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.save(cx))),
            );
        frame(
            &format!("Handoff for {}", self.project.name),
            body,
            self.error.as_deref(),
            buttons,
            520.0,
        )
        .on_action(cx.listener(|d, _: &Confirm, _, cx| d.save(cx)))
    }
}

/// Changes what the user does next. With an active plan this adds a step to it, so the plan
/// records the detour.
pub struct NextStepDialog {
    project: Project,
    hint: String,
    next: Entity<InputState>,
    error: Option<String>,
    busy: bool,
}

impl EventEmitter<DialogEvent> for NextStepDialog {}

impl NextStepDialog {
    pub fn new(
        project: Project,
        plan: Option<&Plan>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (written, hint) = match plan {
            Some(plan) => {
                let doing = plan.current().filter(|s| s.status == StepStatus::Doing);
                let hint = match doing {
                    Some(s) => format!("Goes in the plan after the step in progress, {}.", s.title),
                    None => "Goes in the plan before the steps left to do.".to_string(),
                };
                (String::new(), hint)
            }
            None => (
                super::text::one_paragraph(&project.written_next()),
                "Name one thing to do, starting with a verb.".to_string(),
            ),
        };
        let next = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What to do next")
                .default_value(written)
        });
        next.update(cx, |i, cx| i.focus(window, cx));
        NextStepDialog {
            project,
            hint,
            next,
            error: None,
            busy: false,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let next = self.next.read(cx).value().trim().to_string();
        if next.is_empty() {
            self.error = Some("Say what to do next.".into());
            cx.notify();
            return;
        }
        let slug = self.project.slug.clone();
        self.busy = true;
        self.error = None;
        let task = run(cx, move || {
            let stamp = ctx_core::plan::Stamp {
                time: Utc::now(),
                author: ctx_core::plan::Author::User,
            };
            ops::set_next(&slug, &next, &stamp)?;
            Ok(None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| {
                d.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Close),
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for NextStepDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(Input::new(&self.next))
            .child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .child(self.hint.clone()),
            );
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("next-step-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .child(
                primary("next-step-save", if self.busy { "Saving…" } else { "Save" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.save(cx))),
            );
        frame(
            &format!("What's next in {}?", self.project.name),
            body,
            self.error.as_deref(),
            buttons,
            480.0,
        )
        .on_action(cx.listener(|d, _: &Confirm, _, cx| d.save(cx)))
    }
}

/// Where the freeze dialog's draft stands.
#[derive(Clone, PartialEq)]
enum DraftState {
    /// The user has not asked Claude for a draft.
    Idle,
    Running(Stage),
    Arrived,
    /// The user chose to write the handoff, so a later draft is dropped.
    Skipped,
    Failed(String),
}

/// What the draft thread reports.
enum DraftMessage {
    Stage(Stage),
    Done(Result<Draft>),
}

/// Freezes a project with a handoff the user writes, or has Claude draft and then checks.
pub struct FreezeDialog {
    project: Project,
    /// With an active plan, its steps stand in for Doing and Next, and `doing` holds Left off.
    steps: Option<PlanSteps>,
    config: Arc<Option<Config>>,
    bridge: Bridge,
    doing: Entity<TextareaState>,
    next: Entity<TextareaState>,
    wait: Entity<InputState>,
    /// What the project can wait on, for the list under Waiting on.
    choices: Vec<Choice>,
    /// Whether the list under Waiting on is open.
    choosing: bool,
    /// The wait picked from the list and the text it put in the field, kept while the text is.
    chosen: Option<(String, Condition)>,
    /// The fields the user typed in, which a late draft leaves alone.
    touched: [bool; 3],
    /// Set while the dialog fills the fields, so their change events are not the user's.
    filling: bool,
    draft: DraftState,
    progress: f32,
    close_tabs: bool,
    error: Option<String>,
    busy: bool,
    _events: Vec<Subscription>,
    _draft: Option<Task<()>>,
}

impl EventEmitter<DialogEvent> for FreezeDialog {}

impl FreezeDialog {
    pub fn new(
        project: Project,
        choices: Vec<Choice>,
        config: Arc<Option<Config>>,
        bridge: Bridge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let steps = PlanSteps::of(&project);
        let doing_hint = match steps {
            Some(_) => "What the plan does not record: work half done, a thread to pick up",
            None => "What you were doing",
        };
        let doing = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder(doing_hint)
        });
        let next = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("The next step")
        });
        let wait = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nothing, or review PR 4711, until 2h, …")
        });
        // The project's own wait starts in the field, so freezing keeps it unless the user
        // changes it. A plan step's wait stays with the step.
        let standing = project
            .wait
            .as_ref()
            .filter(|w| w.is_waiting() && w.step.is_none() && !w.is_session())
            .map(|w| (choice_title(&w.condition), w.condition.clone()));
        if let Some((text, _)) = &standing {
            wait.update(cx, |w, cx| w.set_value(text.clone(), window, cx));
        }
        let kept = standing.is_some();
        // Doing and Next start as the project has them, so freezing without a draft keeps them.
        if steps.is_none() {
            let (was_doing, was_next) = (project.written_doing(), project.written_next());
            doing.update(cx, |i, cx| i.set_value(was_doing, window, cx));
            next.update(cx, |i, cx| i.set_value(was_next, window, cx));
        }
        let events = vec![
            cx.subscribe_in(&doing, window, |d, _, e, _, _| d.touch(0, e)),
            cx.subscribe_in(&next, window, |d, _, e, _, _| d.touch(1, e)),
            cx.subscribe_in(&wait, window, |d, _, e, _, _| d.touch(2, e)),
        ];
        let close_tabs = config
            .as_ref()
            .as_ref()
            .is_some_and(|c| c.workspace.close_on_freeze);
        FreezeDialog {
            project,
            steps,
            config,
            bridge,
            doing,
            next,
            wait,
            choices,
            choosing: false,
            chosen: standing,
            touched: [false, false, kept],
            filling: false,
            draft: DraftState::Idle,
            progress: 0.0,
            close_tabs,
            error: None,
            busy: false,
            _events: events,
            _draft: None,
        }
    }

    fn touch(&mut self, field: usize, event: &InputEvent) {
        if matches!(event, InputEvent::Change) && !self.filling {
            self.touched[field] = true;
        }
    }

    /// Puts a wait from the list in the Waiting on field.
    fn choose(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.choices.get(i) else {
            return;
        };
        let text = choice_title(&choice.condition);
        self.chosen = Some((text.clone(), choice.condition.clone()));
        self.choosing = false;
        self.touched[2] = true;
        self.filling = true;
        self.wait.update(cx, |w, cx| w.set_value(text, window, cx));
        self.filling = false;
        cx.notify();
    }

    /// The wait to freeze with: the one picked from the list while its text is unchanged, or
    /// what the field's text says.
    fn wait_condition(&self, text: &str) -> Result<Option<Condition>, String> {
        match &self.chosen {
            Some((chosen, condition)) if chosen == text => Ok(Some(condition.clone())),
            _ => parse_wait(&self.project, text),
        }
    }

    /// Asks Claude to draft the handoff. It runs only when the user asks, since it takes a while
    /// and a dialog opened for a look, or to freeze with what is there, has no use for it.
    fn start_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.config.as_ref().clone() else {
            self.draft = DraftState::Failed("ctx has no config, so Claude cannot draft.".into());
            cx.notify();
            return;
        };
        self.draft = DraftState::Running(Stage::ReadingClaude);
        self.progress = Stage::ReadingClaude.progress();
        cx.notify();
        let (tx, rx) = async_channel::unbounded();
        let slug = self.project.slug.clone();
        cx.background_spawn(async move {
            let stage_tx = tx.clone();
            let result = brief::draft_handoff(&config, &slug, &move |s| {
                let _ = stage_tx.try_send(DraftMessage::Stage(s));
            });
            let _ = tx.try_send(DraftMessage::Done(result));
        })
        .detach();
        // Moves the bar while Claude writes, which reports nothing until it is done.
        let tick = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let going = this
                    .update(cx, |d, cx| {
                        if d.draft == DraftState::Running(Stage::Writing) {
                            d.progress += (0.95 - d.progress) * 0.02;
                            cx.notify();
                        }
                        matches!(d.draft, DraftState::Running(_))
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        });
        tick.detach();
        self._draft = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let done = matches!(message, DraftMessage::Done(_));
                let _ = this.update_in(cx, |d, window, cx| d.on_draft(message, window, cx));
                if done {
                    break;
                }
            }
        }));
    }

    fn on_draft(&mut self, message: DraftMessage, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.draft, DraftState::Running(_)) {
            return;
        }
        match message {
            DraftMessage::Stage(stage) => {
                self.draft = DraftState::Running(stage);
                self.progress = self.progress.max(stage.progress());
            }
            DraftMessage::Done(Ok(draft)) => {
                self.progress = 1.0;
                self.draft = DraftState::Arrived;
                self.filling = true;
                if !self.touched[0] {
                    let text = match self.steps {
                        Some(_) => draft.left_off.clone(),
                        None => draft.doing.clone(),
                    };
                    self.doing.update(cx, |i, cx| i.set_value(text, window, cx));
                }
                if !self.touched[1] && self.steps.is_none() {
                    self.next
                        .update(cx, |i, cx| i.set_value(draft.next.clone(), window, cx));
                }
                if !self.touched[2] {
                    let wait = draft.wait.clone().unwrap_or_default();
                    self.wait.update(cx, |i, cx| i.set_value(wait, window, cx));
                }
                self.filling = false;
            }
            DraftMessage::Done(Err(e)) => {
                self.draft =
                    DraftState::Failed(format!("Claude could not draft the handoff: {e:#}"));
            }
        }
        cx.notify();
    }

    fn write_myself(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = DraftState::Skipped;
        self.doing.update(cx, |i, cx| i.focus(window, cx));
        cx.notify();
    }

    fn freeze(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.as_ref().clone() else {
            self.error = Some(
                "ctx has no config, so it cannot freeze. Run ctx once in a terminal to write one."
                    .into(),
            );
            cx.notify();
            return;
        };
        let waiting = self.wait.read(cx).value().trim().to_string();
        let condition = match self.wait_condition(&waiting) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("Waiting on: {e}"));
                cx.notify();
                return;
            }
        };
        let written = self.doing.read(cx).value().trim().to_string();
        let handoff = match &self.steps {
            Some(steps) => Handoff {
                time: Utc::now(),
                doing: steps.doing.clone(),
                next: steps.next.clone(),
                waiting,
                left_off: written,
            },
            None => Handoff {
                time: Utc::now(),
                doing: written,
                next: self.next.read(cx).value().trim().to_string(),
                waiting,
                left_off: String::new(),
            },
        };
        self.busy = true;
        self.error = None;
        let bridge = self.bridge.clone();
        let slug = self.project.slug.clone();
        let close = self.close_tabs;
        let note = match &condition {
            Some(c) => format!("Froze {}, waiting on {}.", self.project.name, c.describe()),
            None => format!("Froze {}.", self.project.name),
        };
        let task = run(cx, move || {
            ops::freeze(&config, &bridge, &slug, handoff, condition, close)?;
            Ok(None)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |d, cx| {
                d.busy = false;
                match result {
                    Ok(_) => cx.emit(DialogEvent::Home(note)),
                    Err(e) => d.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The waits the project can have, under the Waiting on field. Picking one fills the field.
    fn choice_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.wait.read(cx).value().trim().to_string();
        let mut list = div()
            .id("freeze-wait-choices")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(themed(BORDER))
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (i, choice) in self.choices.iter().enumerate() {
            let title = choice_title(&choice.condition);
            let on = self
                .chosen
                .as_ref()
                .is_some_and(|(t, c)| *t == text && *c == choice.condition);
            list = list.child(
                choice_row(
                    ElementId::NamedInteger("freeze-wait-choice".into(), i as u64),
                    on,
                    title,
                    &choice.detail,
                )
                .on_click(cx.listener(move |d, _, window, cx| d.choose(i, window, cx))),
            );
        }
        list
    }

    fn progress_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let DraftState::Running(stage) = self.draft else {
            return match &self.draft {
                DraftState::Failed(e) => Some(label(e).text_color(themed(WAIT)).into_any_element()),
                DraftState::Idle => {
                    Some(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .p(px(12.0))
                            .rounded(px(8.0))
                            .bg(themed(RAISED))
                            .child(div().text_color(themed(SECONDARY)).child(
                                "Claude can draft this from the project's sessions and items.",
                            ))
                            .child(
                                button("draft-start", "Draft with Claude")
                                    .text_size(px(SIZE_SM))
                                    .on_click(
                                        cx.listener(|d, _, window, cx| d.start_draft(window, cx)),
                                    ),
                            )
                            .into_any_element(),
                    )
                }
                _ => None,
            };
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .p(px(12.0))
                .rounded(px(8.0))
                .bg(themed(RAISED))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(div().child(format!("Claude is drafting · {}", stage.label())))
                        .child(
                            link("draft-skip", "Write it myself").on_click(
                                cx.listener(|d, _, window, cx| d.write_myself(window, cx)),
                            ),
                        ),
                )
                .child(
                    div()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(themed(CONTROL_BORDER))
                        .child(
                            div()
                                .h_full()
                                .rounded(px(2.0))
                                .bg(themed(ACCENT))
                                .w(relative(self.progress.clamp(0.0, 1.0))),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for FreezeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let last = self.project.handoff.as_ref().map(|h| {
            let mut lines = Vec::new();
            if !h.doing.trim().is_empty() {
                lines.push(format!("Doing: {}", text::plain(&h.doing)));
            }
            if !h.next.trim().is_empty() {
                lines.push(format!("Next: {}", text::plain(&h.next)));
            }
            if !h.waiting.trim().is_empty() {
                lines.push(format!("Waiting on: {}", h.waiting.trim()));
            }
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(themed(BORDER))
                .child(label(&format!(
                    "Last handoff, {}",
                    text::ago(h.time, Utc::now())
                )))
                .children(
                    lines
                        .into_iter()
                        .map(|l| div().text_color(themed(SECONDARY)).child(l)),
                )
        });
        let close_tabs = self.close_tabs;
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(self.progress_view(cx))
            // The last handoff comes first, as the context for writing the new one.
            .children(last)
            .children(self.steps.as_ref().map(PlanSteps::view))
            .child(label(if self.steps.is_some() {
                "Left off"
            } else {
                "Doing"
            }))
            .child(Textarea::new(&self.doing))
            .when(self.steps.is_none(), |d| {
                d.child(label("Next")).child(Textarea::new(&self.next))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(label(&match &self.steps {
                        Some(steps) if !steps.current.is_empty() => {
                            format!("Waiting on, which blocks {}", steps.current)
                        }
                        _ => "Waiting on".to_string(),
                    }))
                    .when(!self.choices.is_empty(), |d| {
                        d.child(
                            link(
                                "wait-choose",
                                if self.choosing {
                                    "Hide the list"
                                } else {
                                    "Choose from a list"
                                },
                            )
                            .on_click(cx.listener(|d, _, _, cx| {
                                d.choosing = !d.choosing;
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(Input::new(&self.wait))
            .when(self.choosing, |d| d.child(self.choice_list(cx)))
            .child(
                div()
                    .id("close-tabs")
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .mt(px(4.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.close_tabs = !d.close_tabs;
                        cx.notify();
                    }))
                    .child(checkbox(close_tabs))
                    .child("Close the project's tabs and end what runs in them"),
            );
        let freezing = self.busy;
        let buttons = div()
            .flex()
            .gap(px(8.0))
            .child(
                button("freeze-cancel", "Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close))),
            )
            .when(matches!(self.draft, DraftState::Running(_)), |d| {
                d.child(
                    button("freeze-now", "Freeze without a draft")
                        .on_click(cx.listener(|d, _, _, cx| d.freeze(cx))),
                )
            })
            .child(
                primary("freeze", if freezing { "Freezing…" } else { "Freeze" })
                    .child(keys("⌘↩"))
                    .on_click(cx.listener(|d, _, _, cx| d.freeze(cx))),
            );
        frame(
            &format!("Freeze {}", self.project.name),
            body,
            self.error.as_deref(),
            buttons,
            580.0,
        )
        .on_action(cx.listener(|d, _: &Confirm, _, cx| d.freeze(cx)))
    }
}

/// Loads a project for an action, from the store so the action sees its latest state.
pub fn load(slug: &str) -> Result<Project> {
    store::load(slug).map_err(|e| anyhow!("could not read {slug}: {e:#}"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        Choice, choice_title, item_wait_choices, parse_wait, standing_choices, wait_choices,
    };
    use ctx_core::item::ItemRef;
    use ctx_core::item::ItemState;
    use ctx_core::store::{Entry, Project, State};
    use ctx_core::wait::Condition;

    #[test]
    fn a_typed_wait_names_an_item_of_the_project_or_is_free_text() {
        let project = Project {
            name: "p".into(),
            slug: "p".into(),
            state: State::Live,
            created: chrono::Utc::now(),
            workspace: "p".into(),
            dir: None,
            doing: String::new(),
            next: String::new(),
            handoff: None,
            left_off: None,
            wait: None,
            claude_sessions: Vec::new(),
            dismissed: Vec::new(),
            waits_checked: None,
            layout: Vec::new(),
            items: vec![Entry {
                added: chrono::Utc::now(),
                item: ItemRef::AdoPr { id: 4711 },
            }],
        };
        assert_eq!(parse_wait(&project, "  "), Ok(None));
        assert!(matches!(
            parse_wait(&project, "closed 4711"),
            Ok(Some(Condition::Closed { .. }))
        ));
        assert!(parse_wait(&project, "closed 99").is_err());
        assert_eq!(
            parse_wait(&project, "answer from jdoe"),
            Ok(Some(Condition::Manual {
                text: "answer from jdoe".into()
            }))
        );
    }

    #[test]
    fn the_wait_list_offers_open_items_claude_and_times_with_the_suggestion_first() {
        let item = |i: ItemRef| Entry {
            added: chrono::Utc::now(),
            item: i,
        };
        let project = Project {
            name: "p".into(),
            slug: "p".into(),
            state: State::Live,
            created: chrono::Utc::now(),
            workspace: "p".into(),
            dir: None,
            doing: String::new(),
            next: String::new(),
            handoff: None,
            left_off: None,
            wait: None,
            claude_sessions: Vec::new(),
            dismissed: Vec::new(),
            waits_checked: None,
            layout: Vec::new(),
            items: vec![
                item(ItemRef::AdoPr { id: 4711 }),
                item(ItemRef::AdoPr { id: 4712 }),
                item(ItemRef::WorkItem { id: 99 }),
            ],
        };
        let state = |open: bool| -> ItemState {
            serde_json::from_value(serde_json::json!({
                "title": "Fix the parser", "status": "s", "open": open,
                "fetched": chrono::Utc::now()
            }))
            .unwrap()
        };
        let items = BTreeMap::from([
            ("pr-4711".to_string(), state(true)),
            ("pr-4712".to_string(), state(false)),
        ]);
        let choices = wait_choices(&project, &items, chrono::Utc::now());
        let titles: Vec<String> = choices.iter().map(|c| choice_title(&c.condition)).collect();
        assert_eq!(
            &titles[..7],
            [
                "Any activity on any open PR or MR",
                "Any activity on PR 4711",
                "CI to finish on PR 4711",
                "PR 4711 to merge or close",
                "Any activity on #99",
                "#99 to be done or closed",
                "Claude to stop or ask for input",
            ]
        );
        assert_eq!(choices[1].detail, "Fix the parser");
        assert_eq!(choices.len(), 10);
        assert!(titles[7..].iter().all(|t| t.starts_with("Until ")));

        let titles = |item: ItemRef| -> Vec<String> {
            item_wait_choices(&item, &items)
                .iter()
                .map(|c| choice_title(&c.condition))
                .collect()
        };
        assert_eq!(
            titles(ItemRef::AdoPr { id: 4711 }),
            [
                "Any activity on PR 4711",
                "CI to finish on PR 4711",
                "PR 4711 to merge or close",
            ]
        );
        assert_eq!(
            titles(ItemRef::WorkItem { id: 99 }),
            ["Any activity on #99", "#99 to be done or closed"]
        );
    }
    #[test]
    fn the_wait_list_starts_with_any_open_pr_and_marks_what_the_project_waits_on() {
        let project: Project = serde_json::from_value(serde_json::json!({
            "name": "p", "state": "live", "created": "2026-12-01T00:00:00Z", "session": "p",
            "items": [
                {"added": "2026-12-01T00:00:00Z", "item": ItemRef::AdoPr { id: 1 }},
                {"added": "2026-12-01T00:00:00Z", "item": ItemRef::AdoPr { id: 2 }},
            ],
        }))
        .unwrap();
        let mut choices = wait_choices(&project, &BTreeMap::new(), chrono::Utc::now());
        assert_eq!(
            choice_title(&choices[0].condition),
            "Any activity on any open PR or MR"
        );
        assert_eq!(choice_title(&choices[1].condition), "Any activity on PR 1");
        // A standing wait on any open PR is the one choice, not a choice for each PR it holds.
        let following = choices[0].condition.clone();
        assert_eq!(
            standing_choices(&mut choices, Some(&following)),
            std::collections::BTreeSet::from([0])
        );

        let title = |c: &Choice| choice_title(&c.condition);
        let ci = choices
            .iter()
            .position(|c| title(c) == "CI to finish on PR 2");
        let listed = choices.len();
        let standing = ctx_core::wait::any_of([
            choices[ci.unwrap()].condition.clone(),
            Condition::Manual {
                text: "answer from jdoe".into(),
            },
        ]);
        let picked = standing_choices(&mut choices, standing.as_ref());
        assert_eq!(
            picked.into_iter().collect::<Vec<_>>(),
            [ci.unwrap(), listed],
            "what the list lacks is added to it"
        );
        assert_eq!(title(&choices[listed]), "answer from jdoe");
        assert!(standing_choices(&mut choices, None).is_empty());
    }
}
