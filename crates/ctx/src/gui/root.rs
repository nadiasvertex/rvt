//! The app's window: a header, the project sidebar, the home view or the selected project's
//! workspace, and the project panel.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use ctx_core::brief::{self, Assessment, Check};
use ctx_core::config::Config;
use ctx_core::item::{ItemRef, Tone};
use ctx_core::live::Status;
use ctx_core::ops;
use ctx_core::order::{self, Group};
use ctx_core::plan::{Plan, Step, StepStatus};
use ctx_core::store::{Project, State};
use ctx_core::wait;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::bridge::{self, Bridge, Command};
use super::commands::{Action, Choice, DoubleShift, Listed, Palette, PaletteEvent};
use super::dialogs::{
    self, ConfirmDialog, DialogEvent, FreezeDialog, HandoffDialog, NewProjectDialog,
    NextStepDialog, Pick, PickDialog, PromptDialog, WaitDialog,
};
use super::icons::{self, icon};
use super::plan::CONTINUE_PROMPT;
use super::snapshot::{JournalEntry, Snapshot, fingerprint};
use super::text;
use super::theme::*;
use super::workspace::{ClaudeLaunch, Workspace};
use gpui_kit::assets::IconName;

actions!(
    ctx,
    [
        TogglePanel,
        ToggleSidebar,
        NewProject,
        OpenPalette,
        WaitOnTab
    ]
);

/// The width of the labels beside values in the panel, such as Next and Waiting on.
const LABEL_WIDTH: f32 = 84.0;

/// How long a message stays on screen.
const TOAST_FOR: Duration = Duration::from_secs(6);

/// How often the app reads Claude's session registry when nothing in the store changed.
const CLAUDE_EVERY: Duration = Duration::from_secs(5);

/// What a confirmation dialog runs once the user confirms.
type OnConfirm = Box<dyn FnOnce(&mut Root, &mut Window, &mut Context<Root>)>;

/// What a pick dialog runs with the index of the option the user picked.
type OnPick = Box<dyn FnOnce(&mut Root, usize, &mut Window, &mut Context<Root>)>;

/// A project being dragged in the sidebar.
#[derive(Clone)]
struct Dragged {
    slug: String,
    name: String,
    group: Group,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .bg(rgb(SELECTED))
            .border_1()
            .border_color(rgb(CONTROL_BORDER))
            .font_family(UI_FONT)
            .text_size(px(SIZE_BODY))
            .text_color(rgb(TEXT))
            .child(self.name.clone())
    }
}

/// Where a dragged project would land: just above or below `target`.
#[derive(Clone, PartialEq)]
struct DropAt {
    target: String,
    above: bool,
}

/// What the panel's right edge carries while it is dragged to resize the panel.
#[derive(Clone)]
struct PanelResize;

impl Render for PanelResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The panel's width, kept in the `panel-width` file in the ctx home between runs.
fn panel_width_path() -> std::path::PathBuf {
    ctx_core::store::home().join("panel-width")
}

fn load_panel_width() -> f32 {
    std::fs::read_to_string(panel_width_path())
        .ok()
        .and_then(|t| t.trim().parse::<f32>().ok())
        .filter(|w| w.is_finite())
        .map_or(PANEL_WIDTH, |w| w.max(PANEL_MIN_WIDTH))
}

/// Present while the project list is hidden, in the ctx home, so it stays hidden between runs.
fn sidebar_hidden_path() -> std::path::PathBuf {
    ctx_core::store::home().join("sidebar-hidden")
}

/// What a "What's next?" check sends back while it runs.
enum Assessing {
    Check(Check),
    Done(anyhow::Result<Assessment>),
}

/// How much of the window's left side the sidebar takes.
fn sidebar_width(sidebar_open: bool) -> f32 {
    if sidebar_open { SIDEBAR_WIDTH } else { 0.0 }
}

/// The widest the panel gets in this window, leaving the sidebar, when it shows, and
/// `MAIN_MIN_WIDTH` for the workspace.
fn most_panel_width(window: &Window, sidebar_open: bool) -> f32 {
    let viewport = f32::from(window.viewport_size().width);
    (viewport - sidebar_width(sidebar_open) - MAIN_MIN_WIDTH).max(PANEL_MIN_WIDTH)
}

pub struct Root {
    snapshot: Snapshot,
    /// The selected project, or `None` for the home view.
    selected: Option<String>,
    /// Whether the project list shows on the left.
    sidebar_open: bool,
    /// The projects whose "What's next?" check is running, with its stage.
    assessing: HashMap<String, Check>,
    /// The projects whose folded "What's next?" answer the user opened to read.
    next_open: HashSet<String>,
    panel_open: bool,
    /// The panel's width in pixels, set by dragging its right edge.
    panel_width: f32,
    journal_open: bool,
    /// Whether the panel shows the project's merged and closed items, which it folds away.
    closed_items_open: bool,
    /// Whether the sidebar lists the unfiled items, or folds them to one line.
    unfiled_open: bool,
    /// Whether the user hid the home view's warning about Claude hooks that need updating.
    hooks_hidden: bool,
    drop_at: Option<DropAt>,
    /// Each project's workspace, opened the first time the project is shown.
    workspaces: HashMap<String, Entity<Workspace>>,
    claude: ClaudeLaunch,
    config: Arc<Option<Config>>,
    bridge: Bridge,
    /// Messages shown at the bottom right, newest last, with their numbers.
    toasts: Vec<(u64, String)>,
    next_toast: u64,
    dialog: Option<(AnyView, Subscription)>,
    /// Whether the dialog sits near the top, as the palette does, rather than in the middle.
    dialog_top: bool,
    /// Focus for the dialog layer, so keys go to the dialog and not the terminal behind it.
    dialog_focus: FocusHandle,
    /// What the open confirmation dialog runs when confirmed.
    on_confirm: Option<OnConfirm>,
    /// What the open pick dialog runs with the pick.
    on_pick: Option<OnPick>,
    double_shift: DoubleShift,
    focus: FocusHandle,
    shown_title: String,
    _reload: Task<()>,
    _commands: Task<()>,
}

impl Root {
    pub fn new(config: Option<Config>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let claude = ClaudeLaunch::from_config(config.as_ref());
        let config = Arc::new(config);
        let (bridge, commands) = Bridge::new();
        // The watcher refreshes items and clears wait conditions while the app runs, unless
        // ctx 0.3.0's watcher already does.
        if let Some(cfg) = config.as_ref().clone() {
            let terminals = bridge.clone();
            std::thread::spawn(move || {
                if let Err(e) = ctx_core::watch::run(&cfg, &terminals, true, false) {
                    eprintln!("ctx: the watcher stopped: {e:#}");
                }
            });
        }
        let commands = cx.spawn_in(window, async move |this, cx| {
            while let Ok(command) = commands.recv().await {
                if this
                    .update_in(cx, |root, window, cx| root.apply(command, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let reload_config = config.clone();
        let reload = cx.spawn_in(window, async move |this, cx| {
            let config = reload_config;
            let mut last = None;
            let mut loaded = Instant::now();
            let mut titles = HashMap::new();
            loop {
                let now = cx.background_spawn(async { fingerprint() }).await;
                if last != Some(now) || loaded.elapsed() >= CLAUDE_EVERY {
                    let config = config.clone();
                    let snapshot = cx
                        .background_spawn(async move {
                            Snapshot::load(config.as_ref().as_ref(), &titles)
                        })
                        .await;
                    titles = snapshot.session_titles.clone();
                    last = Some(now);
                    loaded = Instant::now();
                    let updated = this.update_in(cx, |root, window, cx| {
                        root.snapshot = snapshot;
                        root.restore_thawed(window, cx);
                        root.mark_working(cx);
                        root.sync(cx);
                        // A project selected before the store was read gets its workspace now.
                        if root.workspace_entity().is_none() {
                            root.open_workspace(window, cx);
                            // Debug builds can also open the project's newest note.
                            if cfg!(debug_assertions) && std::env::var_os("CTX_GUI_NOTE").is_some()
                            {
                                let note = root
                                    .selected
                                    .as_ref()
                                    .and_then(|s| root.snapshot.notes.get(s))
                                    .and_then(|n| n.first())
                                    .map(|n| n.path.clone());
                                if let Some(path) = note {
                                    root.open_note(path, window, cx);
                                }
                            }
                            // Debug builds can also open a dialog, to check how it looks.
                            if cfg!(debug_assertions) {
                                let slug = root.selected.clone().unwrap_or_default();
                                match std::env::var("CTX_GUI_DIALOG").as_deref() {
                                    Ok("freeze") => root.freeze(&slug, window, cx),
                                    Ok("wait") => root.wait(&slug, window, cx),
                                    Ok("new") => root.new_project(window, cx),
                                    Ok("palette") => root.open_palette(window, cx),
                                    _ => {}
                                }
                                // And open an item's review tab, by item key.
                                if let Ok(key) = std::env::var("CTX_GUI_REVIEW") {
                                    let item = root
                                        .selected_project()
                                        .and_then(|p| p.refs().find(|r| r.key() == key).cloned());
                                    if let Some(item) = item {
                                        root.open_review(item, window, cx);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
                // Keeps the operations' copy of the window current, such as tab directories.
                if this.update(cx, |root, cx| root.sync(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // Debug builds can start on a project, or on its journal, to check the views.
        let (selected, journal_open) = if cfg!(debug_assertions) {
            (
                std::env::var("CTX_GUI_SELECT").ok(),
                std::env::var_os("CTX_GUI_JOURNAL").is_some(),
            )
        } else {
            (None, false)
        };
        Root {
            snapshot: Snapshot::default(),
            selected,
            sidebar_open: !sidebar_hidden_path().exists(),
            assessing: HashMap::new(),
            next_open: HashSet::new(),
            panel_open: true,
            panel_width: load_panel_width(),
            journal_open,
            closed_items_open: false,
            unfiled_open: false,
            hooks_hidden: false,
            drop_at: None,
            workspaces: HashMap::new(),
            claude,
            config,
            bridge,
            toasts: Vec::new(),
            next_toast: 0,
            dialog: None,
            dialog_top: false,
            dialog_focus: cx.focus_handle(),
            on_confirm: None,
            on_pick: None,
            double_shift: DoubleShift::default(),
            focus,
            shown_title: String::new(),
            _reload: reload,
            _commands: commands,
        }
    }

    fn select(&mut self, slug: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.journal_open = false;
        self.closed_items_open = false;
        // Leaving a project records the visit, so "since you left" starts from now.
        if let Some(from) = self.selected.clone().filter(|f| Some(f) != slug.as_ref()) {
            self.sync(cx);
            let bridge = self.bridge.clone();
            cx.background_spawn(async move { ops::leave(&bridge, &from) })
                .detach();
        }
        self.selected = slug;
        self.open_workspace(window, cx);
        match self.workspace_entity() {
            Some(ws) => ws.read(cx).focus_target(cx).focus(window, cx),
            None => self.focus.focus(window, cx),
        }
        self.sync(cx);
        cx.notify();
    }

    /// Gives ctx's operations a fresh copy of the window's state.
    fn sync(&self, cx: &App) {
        let mut state = bridge::State {
            selected: self.selected.clone(),
            focused: self
                .workspace_entity()
                .and_then(|ws| ws.read(cx).active_terminal()),
            ..bridge::State::default()
        };
        for (slug, ws) in &self.workspaces {
            let name = self
                .snapshot
                .project(slug)
                .map(|p| p.workspace.clone())
                .unwrap_or_else(|| slug.clone());
            let (open, writers) = ws.read(cx).describe(&name, cx);
            state.writers.extend(writers);
            state.open.insert(slug.clone(), open);
        }
        self.bridge.set(state);
    }

    /// Carries out what an operation asked of the window.
    fn apply(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Open(slug) => self.open_workspace_of(&slug, window, cx),
            Command::Show { slug, note } => {
                self.select(Some(slug), window, cx);
                if let Some(note) = note {
                    self.toast(note, cx);
                }
            }
            Command::ShowHome => self.select(None, window, cx),
            Command::Close(slug) => {
                if self.selected.as_deref() == Some(slug.as_str()) {
                    self.select(None, window, cx);
                }
                // Dropping the workspace ends its terminals.
                self.workspaces.remove(&slug);
                self.sync(cx);
            }
            Command::Message(text) => self.toast(text, cx),
        }
        cx.notify();
    }

    fn toast(&mut self, text: String, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push((id, text));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor().timer(TOAST_FOR).await;
            let _ = this.update(cx, |root, cx| {
                root.toasts.retain(|(i, _)| *i != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Runs a ctx operation on a background thread and shows its error, if any.
    fn run_op(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        op: impl FnOnce(&Bridge) -> anyhow::Result<()> + Send + 'static,
    ) {
        let bridge = self.bridge.clone();
        let task = cx.background_spawn(async move { op(&bridge) });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Err(e) = task.await {
                let _ = this.update(cx, |root, cx| {
                    root.toast(format!("Could not {what}: {e:#}"), cx)
                });
            }
        })
        .detach();
    }

    fn show_dialog<V: Render + EventEmitter<DialogEvent>>(
        &mut self,
        dialog: Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = cx.subscribe_in(&dialog, window, |root, _, event, window, cx| match event {
            DialogEvent::Close => root.close_dialog(window, cx),
            DialogEvent::Created(slug) => {
                let slug = slug.clone();
                root.close_dialog(window, cx);
                root.select(Some(slug), window, cx);
            }
            DialogEvent::Confirmed => {
                let run = root.on_confirm.take();
                root.close_dialog(window, cx);
                if let Some(run) = run {
                    run(root, window, cx);
                }
            }
            DialogEvent::Picked(i) => {
                let (i, run) = (*i, root.on_pick.take());
                root.close_dialog(window, cx);
                if let Some(run) = run {
                    run(root, i, window, cx);
                }
            }
            DialogEvent::SendToClaude { slug, prompt } => {
                let (slug, prompt) = (slug.clone(), prompt.clone());
                root.close_dialog(window, cx);
                root.send_to_claude(&slug, prompt, window, cx);
            }
            DialogEvent::Home(note) => {
                let note = note.clone();
                root.close_dialog(window, cx);
                root.select(None, window, cx);
                root.toast(note, cx);
            }
        });
        self.dialog = Some((dialog.into(), events));
        self.focus_dialog(window, cx);
        cx.notify();
    }

    /// Once the dialog is drawn, focuses its layer unless one of its inputs took focus, so
    /// Escape, ⌘↩ and typing reach the dialog rather than the terminal behind it.
    fn focus_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |root, window, cx| {
            if root.dialog.is_some() && !root.dialog_focus.contains_focused(window, cx) {
                root.dialog_focus.focus(window, cx);
            }
        });
    }

    /// Asks before running `run`, with a red button named `action`.
    fn confirm(
        &mut self,
        title: String,
        lines: Vec<String>,
        action: &str,
        run: OnConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|_| ConfirmDialog::new(title, lines, action.to_string()));
        self.show_dialog(dialog, window, cx);
        self.on_confirm = Some(run);
    }

    fn pick(
        &mut self,
        dialog: PickDialog,
        run: OnPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|_| dialog);
        self.show_dialog(dialog, window, cx);
        self.on_pick = Some(run);
    }

    /// Asks which project to add an unfiled item to, adds it and shows that project.
    fn file_item(&mut self, item: ItemRef, window: &mut Window, cx: &mut Context<Self>) {
        let now = Utc::now();
        let mut slugs = Vec::new();
        let mut options = Vec::new();
        for (group, members) in self.snapshot.groups() {
            if group == Group::Done {
                continue;
            }
            for p in members {
                slugs.push(p.slug.clone());
                options.push(Pick {
                    title: p.name.clone(),
                    detail: text::group_status(
                        group.label(),
                        &text::status(&self.snapshot, p, now),
                    ),
                });
            }
        }
        let title = format!("Add {} to a project", item.label());
        let dialog = PickDialog::new(title, "Add", "There are no projects yet.", options);
        let run: OnPick =
            Box::new(move |root, i, window, cx| root.add_item(slugs[i].clone(), item, window, cx));
        self.pick(dialog, run, window, cx);
    }

    /// Asks which unfiled item to add to the project, and adds it.
    fn add_unfiled(&mut self, slug: String, window: &mut Window, cx: &mut Context<Self>) {
        let now = Utc::now();
        let items = self.snapshot.unfiled.clone();
        let options = items
            .iter()
            .map(|item| {
                let state = self.snapshot.state(item);
                Pick {
                    title: text::item_title(item, state.map(|s| s.title.as_str()), item.label()),
                    detail: text::item_detail(state, now),
                }
            })
            .collect();
        let name = self
            .snapshot
            .project(&slug)
            .map_or_else(|| slug.clone(), |p| p.name.clone());
        let dialog = PickDialog::new(
            format!("Add an unfiled item to {name}"),
            "Add",
            "Every PR, MR and work item of yours is in a project.",
            options,
        );
        let run: OnPick =
            Box::new(move |root, i, window, cx| root.add_item(slug, items[i].clone(), window, cx));
        self.pick(dialog, run, window, cx);
    }

    fn add_item(
        &mut self,
        slug: String,
        item: ItemRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = slug.clone();
        self.run_op("add the item", cx, move |_| {
            ops::add_item(&s, item).map(|_| ())
        });
        self.select(Some(slug), window, cx);
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Utc::now();
        let mut projects = Vec::new();
        for (group, members) in self.snapshot.groups() {
            for p in members {
                projects.push(Listed {
                    slug: p.slug.clone(),
                    name: p.name.clone(),
                    detail: text::group_status(
                        group.label(),
                        &text::status(&self.snapshot, p, now),
                    ),
                });
            }
        }
        let state = self.selected_project().map(|p| p.state);
        let has_plan = self
            .selected
            .as_ref()
            .is_some_and(|s| self.snapshot.plans.contains_key(s));
        let palette = cx.new(|cx| Palette::new(projects, state, has_plan, window, cx));
        let events = cx.subscribe_in(&palette, window, |root, _, event, window, cx| match event {
            PaletteEvent::Close => root.close_dialog(window, cx),
            PaletteEvent::Run(choice) => {
                let choice = choice.clone();
                root.close_dialog(window, cx);
                root.run_choice(choice, window, cx);
            }
        });
        self.dialog = Some((palette.into(), events));
        self.dialog_top = true;
        cx.notify();
    }

    fn run_choice(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Project(slug) => self.select(Some(slug), window, cx),
            Choice::Note { slug, path } => {
                self.select(Some(slug), window, cx);
                self.open_note(path, window, cx);
            }
            Choice::Item { slug, key } => {
                self.select(Some(slug.clone()), window, cx);
                let item = self
                    .snapshot
                    .project(&slug)
                    .and_then(|p| p.refs().find(|r| r.key() == key).cloned());
                match item {
                    Some(item) if reviewable(&item) => self.open_review(item, window, cx),
                    // Other items open their web page, such as a work item's.
                    Some(item) => {
                        let url = self
                            .snapshot
                            .state(&item)
                            .and_then(|s| s.url.clone())
                            .filter(|u| !u.is_empty());
                        if let Some(url) = url {
                            self.open_on_web(&url, cx);
                        }
                    }
                    None => {}
                }
            }
            Choice::Journal { slug } => {
                self.select(Some(slug), window, cx);
                self.journal_open = true;
                self.panel_open = false;
                self.toggle_panel(cx);
            }
            Choice::Plan { slug } => {
                self.select(Some(slug), window, cx);
                self.open_plan(window, cx);
            }
            Choice::Action(action) => self.run_action(action, window, cx),
        }
    }

    fn run_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let slug = self.selected.clone();
        let ws = self.workspace_entity().cloned();
        match (action, slug) {
            (Action::Home, _) => self.select(None, window, cx),
            (Action::NewProject, _) => self.new_project(window, cx),
            (Action::TogglePanel, _) => self.toggle_panel(cx),
            (Action::ToggleSidebar, _) => self.toggle_sidebar(cx),
            (Action::WhatsNext, Some(s)) => self.assess(&s, cx),
            (Action::Freeze, Some(s)) => self.freeze(&s, window, cx),
            (Action::Thaw, Some(s)) => self.thaw(&s, window, cx),
            (Action::Wait, Some(s)) => self.wait(&s, window, cx),
            (Action::WaitOnTab, Some(s)) => self.wait_on_tab(&s, window, cx),
            (Action::Done, Some(s)) => self.done(&s, window, cx),
            (Action::AddItem, Some(s)) => self.add_unfiled(s, window, cx),
            (Action::EditHandoff, Some(s)) => self.edit_handoff(&s, window, cx),
            (Action::OpenPlan, Some(_)) => self.open_plan(window, cx),
            (Action::ContinuePlan, Some(s)) => self.continue_plan(&s, window, cx),
            (Action::ShowJournal, Some(_)) => {
                self.journal_open = true;
                if !self.panel_open {
                    self.toggle_panel(cx);
                }
            }
            (
                Action::NewTerminal
                | Action::NewClaude
                | Action::NewBriefedClaude
                | Action::RenameTab
                | Action::CloseTab,
                _,
            ) => {
                if let Some(ws) = ws {
                    ws.update(cx, |ws, cx| match action {
                        Action::NewTerminal => ws.new_shell(window, cx),
                        Action::NewClaude => ws.new_claude(window, cx),
                        Action::NewBriefedClaude => ws.new_briefed_claude(window, cx),
                        Action::RenameTab => ws.rename_active(window, cx),
                        _ => window.dispatch_action(Box::new(super::workspace::CloseTab), cx),
                    });
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Shows the item's review replies in a tab of the selected project.
    fn open_review(
        &mut self,
        item: ctx_core::item::ItemRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = self
            .snapshot
            .state(&item)
            .and_then(|s| s.url.clone())
            .unwrap_or_default();
        let config = self.config.clone();
        if let Some(ws) = self.workspace_entity().cloned() {
            ws.update(cx, |ws, cx| ws.open_review(item, url, config, window, cx));
        }
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.on_confirm = None;
        self.on_pick = None;
        self.dialog_top = false;
        match self.workspace_entity() {
            Some(ws) => ws.read(cx).focus_target(cx).focus(window, cx),
            None => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    fn load(&mut self, slug: &str, cx: &mut Context<Self>) -> Option<Project> {
        match dialogs::load(slug) {
            Ok(p) => Some(p),
            Err(e) => {
                self.toast(format!("{e:#}"), cx);
                None
            }
        }
    }

    fn freeze(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        self.sync(cx);
        let choices = self.wait_choices(&project);
        let (config, bridge) = (self.config.clone(), self.bridge.clone());
        let dialog = cx.new(|cx| FreezeDialog::new(project, choices, config, bridge, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// What the project can wait on, with Claude's suggestion first when there is one.
    fn wait_choices(&self, project: &Project) -> Vec<dialogs::Choice> {
        dialogs::wait_choices(
            project,
            &self.snapshot.cache.items,
            self.suggested_wait(&project.slug),
            Utc::now(),
        )
    }

    /// The wait Claude suggested when it last checked the project.
    fn suggested_wait(&self, slug: &str) -> Option<&str> {
        self.snapshot.assessments.get(slug)?.wait.as_deref()
    }

    fn wait(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let bridge = self.bridge.clone();
        let choices = self.wait_choices(&project);
        let title = format!("Wait in {}", project.name);
        let dialog = cx.new(|cx| WaitDialog::new(project, title, choices, bridge, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Sets the project to wait on what the active tab shows: its Claude session or its PR. A
    /// shell or note tab has nothing of its own to wait on, so the wait dialog opens instead.
    fn wait_on_tab(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .workspaces
            .get(slug)
            .and_then(|ws| ws.read(cx).active_wait(cx));
        let Some(target) = target else {
            self.wait(slug, window, cx);
            return;
        };
        let (s, bridge) = (slug.to_string(), self.bridge.clone());
        let task = cx.background_spawn(async move {
            let project = ctx_core::store::load(&s)?;
            ops::set_wait(&bridge, &s, Some(target.condition()))?;
            anyhow::Ok(format!("{} waits on {}.", project.name, target.describe()))
        });
        self.finish_wait(task, window, cx);
    }

    /// Goes home once a wait is set, as the wait dialog does, so the project is seen moving to
    /// Waiting, and says what it waits on.
    fn finish_wait(
        &mut self,
        task: Task<anyhow::Result<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |root, window, cx| match result {
                Ok(note) => {
                    root.select(None, window, cx);
                    root.toast(note, cx);
                }
                Err(e) => root.toast(format!("Could not set the wait: {e:#}"), cx),
            });
        })
        .detach();
    }

    /// Opens the wait dialog with only what ctx can watch on one of the project's items.
    fn wait_on_item(
        &mut self,
        slug: &str,
        item: &ItemRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let bridge = self.bridge.clone();
        let choices = dialogs::item_wait_choices(
            &project,
            item,
            &self.snapshot.cache.items,
            self.suggested_wait(slug),
        );
        let title = format!("Wait on {} in {}", item.label(), project.name);
        let dialog = cx.new(|cx| WaitDialog::new(project, title, choices, bridge, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn edit_handoff(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let dialog = cx.new(|cx| HandoffDialog::new(project, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    fn add_next_step(
        &mut self,
        slug: &str,
        plan: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let plan = plan.to_string();
        let dialog = cx.new(|cx| NextStepDialog::new(project, plan, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Shows the prompt that hands the project's next step to Claude, for the user to check.
    fn ask_claude(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let step = project.written_next();
        let dialog = cx.new(|cx| PromptDialog::new(project, &step, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Starts Claude with the prompt in a new tab of the project's workspace.
    fn send_to_claude(
        &mut self,
        slug: &str,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workspace_of(slug, window, cx);
        if let Some(ws) = self.workspaces.get(slug).cloned() {
            ws.update(cx, |ws, cx| ws.ask_claude(prompt, window, cx));
            ws.read(cx).focus_target(cx).focus(window, cx);
        }
    }

    fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default();
        let dialog = cx.new(|cx| NewProjectDialog::new(dir, window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Makes a frozen project live and shows its workspace with its saved tabs.
    fn thaw(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let s = slug.to_string();
        self.run_op("thaw the project", cx, move |_| ops::thaw(&s));
        self.select(Some(slug.to_string()), window, cx);
        if let Some(ws) = self.workspaces.get(slug).cloned() {
            ws.update(cx, |ws, cx| ws.restore(window, cx));
            ws.read(cx).focus_target(cx).focus(window, cx);
        }
        self.sync(cx);
    }

    /// Tells each workspace which of its terminals have Claude working in them.
    fn mark_working(&mut self, cx: &mut Context<Self>) {
        for (slug, ws) in &self.workspaces {
            let working = self
                .snapshot
                .claude
                .get(slug)
                .into_iter()
                .flatten()
                .filter(|(_, live)| live.status != Status::Idle)
                .filter_map(|(session, live)| session.terminal.clone().or(live.terminal.clone()))
                .collect();
            ws.update(cx, |ws, cx| ws.set_working(working, cx));
        }
    }

    /// Opens the held tabs of projects that are no longer frozen, such as one thawed with
    /// `ctx thaw`.
    fn restore_thawed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let thawed: Vec<Entity<Workspace>> = self
            .workspaces
            .iter()
            .filter(|(slug, ws)| {
                ws.read(cx).is_held()
                    && self
                        .snapshot
                        .project(slug)
                        .is_some_and(|p| p.state != State::Frozen)
            })
            .map(|(_, ws)| ws.clone())
            .collect();
        for ws in thawed {
            ws.update(cx, |ws, cx| ws.restore(window, cx));
        }
    }

    /// Asks before marking the project done, since that ends what runs in its tabs.
    fn done(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .snapshot
            .projects
            .iter()
            .find(|p| p.slug == slug)
            .map_or(slug.to_string(), |p| p.name.clone());
        let tabs = self
            .workspaces
            .get(slug)
            .map_or(0, |ws| ws.read(cx).tab_count());
        let mut lines = vec![match tabs {
            0 => format!("ctx marks {name} done and takes it off the project list."),
            1 => format!("ctx marks {name} done, closes its tab and ends what runs in it."),
            n => format!("ctx marks {name} done, closes its {n} tabs and ends what runs in them."),
        }];
        let working = self.snapshot.claude.get(slug).map_or(0, |s| {
            s.iter().filter(|(_, l)| l.status != Status::Idle).count()
        });
        if working > 0 {
            lines.push(match working {
                1 => "A Claude session in it is still working.".to_string(),
                n => format!("{n} Claude sessions in it are still working."),
            });
        }
        lines.push(format!(
            "ctx reopen {slug} brings the project back, but not its tabs."
        ));
        let s = slug.to_string();
        self.confirm(
            format!("Mark {name} done?"),
            lines,
            "Mark done",
            Box::new(move |root, window, cx| root.mark_done(&s, window, cx)),
            window,
            cx,
        );
    }

    /// Marks the project done, closes its workspace and goes home.
    fn mark_done(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let s = slug.to_string();
        self.run_op("mark the project done", cx, move |bridge| {
            ops::done(&s)?;
            if let Ok(project) = ctx_core::store::load(&s) {
                ctx_core::terminals::Terminals::close(bridge, &project)?;
            }
            Ok(())
        });
        if self.selected.as_deref() == Some(slug) {
            self.select(None, window, cx);
        }
    }

    /// The selected project's workspace, if it is open.
    fn workspace_entity(&self) -> Option<&Entity<Workspace>> {
        self.selected.as_ref().and_then(|s| self.workspaces.get(s))
    }

    /// Opens the selected project's workspace unless it is open.
    fn open_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(slug) = self.selected.clone() {
            self.open_workspace_of(&slug, window, cx);
        }
    }

    /// Opens the project's workspace unless it is open. A project the snapshot does not have
    /// yet, such as one just made, is read from the store. A frozen project's workspace holds
    /// its saved tabs closed until it is thawed, so looking at it starts nothing.
    fn open_workspace_of(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspaces.contains_key(slug) {
            return;
        }
        let project = match self.snapshot.project(slug) {
            Some(p) => p.clone(),
            None => match ctx_core::store::load(slug) {
                Ok(p) => p,
                Err(_) => return,
            },
        };
        let claude = self.claude.clone();
        let ws = match project.state {
            State::Frozen => cx.new(|cx| Workspace::held(&project, claude, cx)),
            _ => cx.new(|cx| Workspace::new(&project, claude, window, cx)),
        };
        if self.selected.as_deref() == Some(slug) {
            ws.read(cx).focus_target(cx).focus(window, cx);
        }
        self.workspaces.insert(project.slug, ws);
    }

    fn open_note(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace_entity().cloned() {
            ws.update(cx, |ws, cx| ws.open_note(path, window, cx));
        }
    }

    /// Shows the selected project's plan in a tab.
    fn open_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace_entity().cloned() {
            ws.update(cx, |ws, cx| ws.open_plan(window, cx));
        }
    }

    /// Starts Claude on the current step of the project's active plan.
    fn continue_plan(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.send_to_claude(slug, CONTINUE_PROMPT.to_string(), window, cx);
    }

    fn open_file(&mut self, path: std::path::PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace_entity().cloned() {
            ws.update(cx, |ws, cx| ws.open_file(path, window, cx));
        }
    }

    /// Shows the selected project's tab for the terminal with this ID.
    fn show_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ws) = self.workspace_entity().cloned() {
            ws.update(cx, |ws, cx| ws.show_terminal(id, window, cx));
        }
    }

    /// Resumes a frozen Claude session in a new tab of the selected project.
    fn resume_session(
        &mut self,
        session: &ctx_core::store::ClaudeSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(slug), Some(ws)) = (self.selected.clone(), self.workspace_entity().cloned())
        else {
            return;
        };
        ws.update(cx, |ws, cx| ws.resume_claude(session, window, cx));
        let id = session.id.clone();
        self.run_op("mark the Claude session resumed", cx, move |_| {
            ops::mark_claude_thawed(&slug, &id)
        });
    }

    /// Opens an item in the browser.
    fn open_on_web(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(e) = std::process::Command::new("open").arg(url).spawn() {
            self.toast(format!("Could not open {url}: {e}"), cx);
        }
    }

    fn selected_project(&self) -> Option<&Project> {
        self.selected
            .as_deref()
            .and_then(|s| self.snapshot.project(s))
    }

    /// The panel's buttons for the project's state.
    fn actions(&self, p: &Project, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let frozen = p.state == State::Frozen;
        let (a, b, c, d) = (
            p.slug.clone(),
            p.slug.clone(),
            p.slug.clone(),
            p.slug.clone(),
        );
        let checking = self.assessing.contains_key(&p.slug);
        div()
            .flex()
            .gap(px(6.0))
            .px(px(18.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(rgb(BORDER))
            .text_size(px(SIZE_SM))
            .child(if frozen {
                primary("act-thaw", "Thaw")
                    .on_click(cx.listener(move |root, _, window, cx| root.thaw(&a, window, cx)))
            } else {
                primary("act-freeze", "Freeze…")
                    .on_click(cx.listener(move |root, _, window, cx| root.freeze(&a, window, cx)))
            })
            .child(
                button("act-wait", "Wait…")
                    .on_click(cx.listener(move |root, _, window, cx| root.wait(&b, window, cx))),
            )
            .child(
                button("act-done", "Mark done…")
                    .on_click(cx.listener(move |root, _, window, cx| root.done(&c, window, cx))),
            )
            .child(
                button(
                    "act-next",
                    if checking {
                        "Checking…"
                    } else {
                        "What's next?"
                    },
                )
                .ml_auto()
                .on_click(cx.listener(move |root, _, _, cx| root.assess(&d, cx))),
            )
    }

    fn toasts(&self) -> impl IntoElement + use<> {
        div()
            .absolute()
            .right(px(16.0))
            .bottom(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(self.toasts.iter().map(|(_, text)| {
                div()
                    .max_w(px(420.0))
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(8.0))
                    .bg(rgb(RAISED))
                    .border_1()
                    .border_color(rgb(CONTROL_BORDER))
                    .shadow_lg()
                    .child(text.clone())
            }))
    }

    fn drop_project(&mut self, dragged: &Dragged, cx: &mut Context<Self>) {
        let Some(at) = self.drop_at.take() else {
            return;
        };
        if let Err(e) = order::place(&self.snapshot.projects, &dragged.slug, &at.target, at.above) {
            eprintln!("ctx: could not save the project order: {e:#}");
        }
        self.snapshot.order = order::load();
        cx.notify();
    }

    fn header(&self, title: &str, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("header")
            .relative()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(BORDER))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.titlebar_double_click();
                } else {
                    window.start_window_move();
                }
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .text_color(rgb(SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title.to_string()),
            )
            // The layout controls, together: the project list and, with a project open, its panel.
            .child(
                div()
                    .absolute()
                    // Clear of the window's traffic lights.
                    .left(px(84.0))
                    .flex()
                    .gap(px(6.0))
                    .child(
                        header_toggle("sidebar-button", "Projects  ⌘B", self.sidebar_open)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|root, _, _, cx| {
                                    cx.stop_propagation();
                                    root.toggle_sidebar(cx);
                                }),
                            ),
                    )
                    .when(self.selected_project().is_some(), |d| {
                        d.child(
                            header_toggle("panel-button", "Panel  ⌘I", self.panel_open)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|root, _, _, cx| {
                                        cx.stop_propagation();
                                        root.toggle_panel(cx);
                                    }),
                                ),
                        )
                    }),
            )
            .child(
                small_button("palette-button", "Search  ⌘K")
                    .absolute()
                    .right(px(12.0))
                    // A mouse down here must not start moving the window.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|root, _, window, cx| {
                            cx.stop_propagation();
                            root.open_palette(window, cx);
                        }),
                    ),
            )
    }

    fn sidebar(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> impl IntoElement {
        let home = self.selected.is_none();
        let mut list = div()
            .id("projects")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(8.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .id("home-row")
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(6.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(home, |d| d.bg(rgb(SELECTED)))
                    .when(!home, |d| d.hover(|s| s.bg(rgb(RAISED))))
                    .on_click(cx.listener(|root, _, window, cx| root.select(None, window, cx)))
                    .child("Home"),
            )
            .child(
                div()
                    .id("new-project")
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .text_color(rgb(SECONDARY))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
                    .on_click(cx.listener(|root, _, window, cx| root.new_project(window, cx)))
                    .child("+ New project  ⌘N"),
            );
        for (group, projects) in self.snapshot.groups() {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(group_heading(group, projects.len()));
            for project in projects {
                section = section.child(self.project_row(project, group, now, cx));
            }
            list = list.child(section);
        }
        if !self.snapshot.unfiled.is_empty() {
            // Unfiled folds to its heading, so it never pushes the projects off screen. Home lists
            // the items in full.
            let open = self.unfiled_open;
            let mut section = div().flex().flex_col().gap(px(2.0)).child(
                div()
                    .id("unfiled-toggle")
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(RAISED)))
                    .pt(px(4.0))
                    .on_click(cx.listener(|root, _, _, cx| {
                        root.unfiled_open = !root.unfiled_open;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(8.0))
                            .pb(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(disclosure(open))
                                    .child(icon_heading(icons::UNFILED, MUTED, "Unfiled")),
                            )
                            .child(count_badge(self.snapshot.unfiled.len())),
                    ),
            );
            if open {
                for (i, item) in self.snapshot.unfiled.iter().enumerate() {
                    section = section.child(self.unfiled_row(i, item, cx));
                }
            }
            list = list.child(section);
        }
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(SURFACE))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(list)
    }

    fn project_row(
        &self,
        project: &Project,
        group: Group,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected.as_deref() == Some(project.slug.as_str());
        let marker = self
            .drop_at
            .as_ref()
            .filter(|d| cx.has_active_drag() && d.target == project.slug)
            .map(|d| d.above);
        let color = match group {
            Group::Live => LIVE,
            Group::Ready => ACCENT,
            Group::Waiting => WAIT,
            Group::Done => MUTED,
        };
        let slug = project.slug.clone();
        let target = project.slug.clone();
        let dragged = Dragged {
            slug: project.slug.clone(),
            name: project.name.clone(),
            group,
        };
        div()
            .id(SharedString::from(format!("project-{}", project.slug)))
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(8.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(SELECTED)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(RAISED))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(dot(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(project.name.clone()),
                    ),
            )
            .child(
                div()
                    .pl(px(16.0))
                    .text_size(px(SIZE_SM))
                    .text_color(rgb(SECONDARY))
                    .truncate()
                    .child(text::status(&self.snapshot, project, now)),
            )
            .children(marker.map(|above| {
                div()
                    .absolute()
                    .left(px(4.0))
                    .right(px(4.0))
                    .h(px(2.0))
                    .rounded(px(1.0))
                    .bg(rgb(ACCENT))
                    .map(|d| {
                        if above {
                            d.top(px(-2.0))
                        } else {
                            d.bottom(px(-2.0))
                        }
                    })
            }))
            .on_click(
                cx.listener(move |root, _, window, cx| root.select(Some(slug.clone()), window, cx)),
            )
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .on_drag_move(
                cx.listener(move |root, event: &DragMoveEvent<Dragged>, _, cx| {
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    let (from, slug) = {
                        let dragged = event.drag(cx);
                        (dragged.group, dragged.slug.clone())
                    };
                    // A project moves only within its group; its group follows its state.
                    let at = (from == group && slug != target).then(|| DropAt {
                        target: target.clone(),
                        above: event.event.position.y < event.bounds.center().y,
                    });
                    if root.drop_at != at {
                        root.drop_at = at;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|root, dragged: &Dragged, _, cx| root.drop_project(dragged, cx)))
    }

    fn unfiled_row(&self, i: usize, item: &ItemRef, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.snapshot.state(item);
        let title = text::item_title(item, state.map(|s| s.title.as_str()), item.label());
        // An item with a web page opens it; the sidebar has nothing else to show for it.
        let url = state.and_then(|s| s.url.clone()).filter(|u| !u.is_empty());
        let (status, tone) = self.item_status(item);
        let filed = item.clone();
        div()
            .id(("unfiled", i))
            .group("unfiled-row")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(8.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .when_some(url.clone(), |d, url| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(RAISED)))
                    .on_click(cx.listener(move |root, _, _, cx| root.open_on_web(&url, cx)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon(icons::item(item), 12.0, chip(tone).1))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .id(("unfiled-add", i))
                            .flex_none()
                            .px(px(4.0))
                            .rounded(px(4.0))
                            .text_size(px(SIZE_SM))
                            .text_color(rgb(MUTED))
                            .invisible()
                            .group_hover("unfiled-row", |s| s.visible())
                            .hover(|s| s.bg(rgb(SELECTED)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| {
                                Tooltip::new("Add to a project").build(window, cx)
                            })
                            .on_click(cx.listener(move |root, _, window, cx| {
                                cx.stop_propagation();
                                root.file_item(filed.clone(), window, cx);
                            }))
                            .child("+"),
                    )
                    .when(url.is_some(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(SIZE_SM))
                                .text_color(rgb(MUTED))
                                .child("↗"),
                        )
                    }),
            )
            .child(div().pl(px(20.0)).flex().child(pill(status, chip(tone))))
    }

    /// Says which Claude settings files run older ctx hooks, so approved plans are not captured
    /// and answers to plan questions do not reach Claude there.
    fn hooks_warning(&self, cx: &mut Context<Self>) -> Div {
        let files = self
            .snapshot
            .hooks_lacking
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        div()
            .flex()
            .items_start()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(chip(Tone::Warn).0))
            .child(icon(IconName::TriangleAlert, 16.0, WAIT))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("ctx's Claude hooks need updating"),
                    )
                    .child(div().text_color(rgb(SECONDARY)).child(format!(
                        "{files} runs older ctx hooks. Until it has the new ones, plans you \
                         approve in plan mode are not added to the project, and your answers \
                         to a plan's questions do not reach Claude. Run ctx hooks and merge its \
                         output into the file."
                    ))),
            )
            .child(
                link("hooks-hide", "Hide").on_click(cx.listener(|root, _, _, cx| {
                    root.hooks_hidden = true;
                    cx.notify();
                })),
            )
    }

    fn home(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = self.snapshot.groups();
        let members = |g: Group| -> Vec<&Project> {
            groups
                .iter()
                .find(|(group, _)| *group == g)
                .map(|(_, ps)| ps.clone())
                .unwrap_or_default()
        };
        let ready = self.snapshot.ready();
        let waiting = members(Group::Waiting);
        let unfiled = &self.snapshot.unfiled;
        let mut page = div()
            .id("home")
            .flex_1()
            .min_w(px(0.0))
            .overflow_y_scroll()
            .px(px(40.0))
            .py(px(32.0))
            .flex()
            .flex_col()
            .gap(px(28.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(SIZE_PAGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(text::greeting(Local::now())),
                    )
                    .child(div().text_color(rgb(SECONDARY)).child(text::home_summary(
                        ready.len(),
                        waiting.len(),
                        unfiled.len(),
                    ))),
            );
        if !self.snapshot.hooks_lacking.is_empty() && !self.hooks_hidden {
            page = page.child(self.hooks_warning(cx));
        }
        if !ready.is_empty() {
            let mut grid = div().flex().flex_col().gap(px(12.0));
            for pair in ready.chunks(2) {
                let mut row = div().flex().gap(px(12.0));
                for p in pair {
                    row = row.child(self.ready_card(p, now, cx));
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1());
                }
                grid = grid.child(row);
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(icon_heading(
                        icons::group(Group::Ready).0,
                        ACCENT,
                        "Ready for you",
                    ))
                    .child(grid),
            );
        }
        if !waiting.is_empty() {
            let mut rows = div()
                .flex()
                .flex_col()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(BORDER))
                .overflow_hidden();
            for (i, p) in waiting.iter().enumerate() {
                let slug = p.slug.clone();
                let wait = p.wait.as_ref();
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("waiting-{}", p.slug)))
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .bg(rgb(CARD))
                        .when(i > 0, |d| d.border_t_1().border_color(rgb(BORDER)))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(RAISED)))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.select(Some(slug.clone()), window, cx)
                        }))
                        .child(
                            div()
                                .w(px(180.0))
                                .flex_none()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .children(wait.map(|w| icon(icons::wait(&w.condition), 14.0, WAIT)))
                                .child(div().min_w(px(0.0)).truncate().child(
                                    wait.map(|w| w.condition.describe()).unwrap_or_default(),
                                )),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(SIZE_SM))
                                .text_color(rgb(SECONDARY))
                                .child(
                                    wait.map(|w| format!("set {}", text::ago(w.set, now)))
                                        .unwrap_or_default(),
                                ),
                        ),
                );
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child({
                        let (name, color) = icons::group(Group::Waiting);
                        icon_heading(name, color, "Waiting")
                    })
                    .child(rows),
            );
        }
        // The newest journal entries across the projects, which the sidebar does not show.
        let mut recent: Vec<(&Project, &JournalEntry)> = groups
            .iter()
            .filter(|(g, _)| *g != Group::Done)
            .flat_map(|(_, ps)| ps.iter().copied())
            .flat_map(|p| {
                self.snapshot
                    .journals
                    .get(&p.slug)
                    .into_iter()
                    .flatten()
                    .filter(|e| e.time.is_some())
                    .map(move |e| (p, e))
            })
            .collect();
        recent.sort_by(|a, b| b.1.time.cmp(&a.1.time));
        recent.truncate(6);
        if !recent.is_empty() {
            let today = Local::now().date_naive();
            let mut rows = div()
                .flex()
                .flex_col()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(BORDER))
                .overflow_hidden();
            for (i, (p, entry)) in recent.into_iter().enumerate() {
                let slug = p.slug.clone();
                let (meta, body) = entry_text(entry);
                // One line per entry, so a long entry keeps to two lines here.
                let body = body
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let when = entry
                    .time
                    .map(|t| format!("{} {meta}", text::day(t.date(), today)))
                    .unwrap_or(meta);
                rows = rows.child(
                    div()
                        .id(("recent", i))
                        .flex()
                        .gap(px(14.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .bg(rgb(CARD))
                        .when(i > 0, |d| d.border_t_1().border_color(rgb(BORDER)))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(RAISED)))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.select(Some(slug.clone()), window, cx);
                            root.journal_open = true;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(180.0))
                                .flex_none()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(entry_meta(entry, when).truncate())
                                .child(
                                    div()
                                        .line_clamp(2)
                                        .text_ellipsis()
                                        .child(text::one_paragraph(&body)),
                                ),
                        ),
                );
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(icon_heading(icons::RECENT, MUTED, "Recent activity"))
                    .child(rows),
            );
        }
        if !unfiled.is_empty() {
            // One bordered list, as Waiting and Recent activity are.
            let mut rows = div()
                .flex()
                .flex_col()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(BORDER))
                .overflow_hidden();
            for (i, item) in unfiled.iter().enumerate() {
                let state = self.snapshot.state(item);
                let title = text::item_title(item, state.map(|s| s.title.as_str()), item.label());
                let (status, tone) = self.item_status(item);
                let commented = state.and_then(|s| text::last_comment(s, now));
                let url = state.and_then(|s| s.url.clone()).filter(|u| !u.is_empty());
                let filed = (*item).clone();
                rows = rows.child(
                    div()
                        .id(SharedString::from(format!("home-unfiled-{}", item.key())))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .bg(rgb(CARD))
                        .when(i > 0, |d| d.border_t_1().border_color(rgb(BORDER)))
                        .when_some(url, |d, url| {
                            d.cursor_pointer().hover(|s| s.bg(rgb(RAISED))).on_click(
                                cx.listener(move |root, _, _, cx| root.open_on_web(&url, cx)),
                            )
                        })
                        .child(icon(icons::item(item), 16.0, chip(tone).1))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                                .children(commented.map(|c| {
                                    div()
                                        .text_size(px(SIZE_SM))
                                        .text_color(rgb(SECONDARY))
                                        .child(c)
                                })),
                        )
                        .child(pill(status, chip(tone)))
                        .child(
                            button(
                                SharedString::from(format!("home-file-{}", item.key())),
                                "Add to project…",
                            )
                            .text_size(px(SIZE_SM))
                            .on_click(cx.listener(
                                move |root, _, window, cx| {
                                    cx.stop_propagation();
                                    root.file_item(filed.clone(), window, cx);
                                },
                            )),
                        ),
                );
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(icon_heading(icons::UNFILED, MUTED, "Unfiled"))
                    .child(rows),
            );
        }
        page
    }

    fn ready_card(
        &self,
        p: &Project,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // A live project's tagline is the one the sidebar shows; a frozen one's says why it is
        // ready.
        let live = p.state == State::Live;
        let (reason, tone) = if live {
            (text::status(&self.snapshot, p, now), Tone::Good)
        } else {
            (p.cleared().unwrap_or("ready").to_string(), Tone::Busy)
        };
        let handoff = p.handoff.as_ref().filter(|_| !live);
        let (doing, next) = match self.snapshot.plans.get(&p.slug) {
            Some(plan) => ctx_core::planning::plan_doing_and_next(plan),
            None => (p.written_doing(), p.written_next()),
        };
        let doing = Some(doing).filter(|d| !d.trim().is_empty());
        let written = doing.is_some() || !next.trim().is_empty();
        let changes = self
            .snapshot
            .since
            .get(&p.slug)
            .map(|s| s.changes.len())
            .unwrap_or(0);
        let mut since = Vec::new();
        if changes > 0 {
            since.push(match changes {
                1 => "1 change since you left".to_string(),
                n => format!("{n} changes since you left"),
            });
        }
        if let Some(h) = handoff {
            since.push(format!("frozen {}", text::ago(h.time, now)));
        }
        let slug = p.slug.clone();
        let thaw = p.slug.clone();
        div()
            .flex_1()
            .min_w(px(0.0))
            .p(px(16.0))
            .rounded(px(10.0))
            .bg(rgb(CARD))
            .border_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .gap(px(10.0))
            // The name gets the card's full width, and the reason sits under it, so a long reason
            // never cuts the name short.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(SIZE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .child(pill(reason, chip(tone))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .children(doing.map(|d| field("Doing", &d)))
                    .when(!next.trim().is_empty(), |d| d.child(field("Next", &next)))
                    // Says so rather than leaving a gap where the handoff would be.
                    .when(!written, |d| {
                        d.child(
                            div()
                                .text_color(rgb(SECONDARY))
                                .child("No handoff written."),
                        )
                    }),
            )
            .when(!since.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(rgb(SECONDARY))
                        .child(since.join(" · ")),
                )
            })
            // Cards in a row share a height, and the buttons line up along the bottom.
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .when(live, |d| {
                        let slug = slug.clone();
                        d.child(
                            primary(SharedString::from(format!("open-{}", p.slug)), "Open")
                                .on_click(cx.listener(move |root, _, window, cx| {
                                    root.select(Some(slug.clone()), window, cx)
                                })),
                        )
                    })
                    .when(!live, |d| {
                        d.child(
                            primary(SharedString::from(format!("thaw-{}", p.slug)), "Thaw")
                                .on_click(cx.listener(move |root, _, window, cx| {
                                    root.thaw(&thaw, window, cx)
                                })),
                        )
                        .child(
                            button(SharedString::from(format!("look-{}", p.slug)), "Look first")
                                .on_click(cx.listener(move |root, _, window, cx| {
                                    root.select(Some(slug.clone()), window, cx)
                                })),
                        )
                    }),
            )
    }

    /// Sets the panel's width so its right edge sits at `x`.
    fn resize_panel(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let width = (f32::from(x) - sidebar_width(self.sidebar_open))
            .clamp(PANEL_MIN_WIDTH, most_panel_width(window, self.sidebar_open))
            .round();
        if width != self.panel_width {
            self.panel_width = width;
            cx.notify();
        }
    }

    fn save_panel_width(&self) {
        let text = format!("{}\n", self.panel_width);
        if let Err(e) = ctx_core::store::write_atomic(&panel_width_path(), text.as_bytes()) {
            eprintln!("ctx: could not save the panel width: {e:#}");
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        let path = sidebar_hidden_path();
        let saved = if self.sidebar_open {
            std::fs::remove_file(&path).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e.into()),
            })
        } else {
            ctx_core::store::write_atomic(&path, b"")
        };
        if let Err(e) = saved {
            eprintln!("ctx: could not save whether the project list shows: {e:#}");
        }
        cx.notify();
    }

    /// Asks Claude where the project stands and what to do next, in the background. The panel
    /// shows the stages and then the answer.
    fn assess(&mut self, slug: &str, cx: &mut Context<Self>) {
        if self.assessing.contains_key(slug) {
            return;
        }
        let Some(config) = self.config.as_ref().clone() else {
            self.toast(
                "ctx has no config, so Claude cannot check the project.".into(),
                cx,
            );
            return;
        };
        self.assessing.insert(slug.to_string(), Check::Refreshing);
        cx.notify();
        let (tx, rx) = async_channel::unbounded();
        let s = slug.to_string();
        cx.background_spawn(async move {
            let check_tx = tx.clone();
            let result = brief::assess(&config, &s, &move |c| {
                let _ = check_tx.try_send(Assessing::Check(c));
            });
            let _ = tx.try_send(Assessing::Done(result));
        })
        .detach();
        let s = slug.to_string();
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            while let Ok(message) = rx.recv().await {
                let done = matches!(message, Assessing::Done(_));
                let _ = this.update(cx, |root, cx| {
                    match message {
                        Assessing::Check(c) => {
                            root.assessing.insert(s.clone(), c);
                        }
                        Assessing::Done(result) => {
                            root.assessing.remove(&s);
                            root.next_open.remove(&s);
                            match result {
                                Ok(a) => {
                                    root.snapshot.assessments.insert(s.clone(), a);
                                }
                                Err(e) => {
                                    root.toast(format!("Could not work out what's next: {e:#}"), cx)
                                }
                            }
                        }
                    }
                    cx.notify();
                });
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    /// Sets the project's wait condition from its shell form, as `ctx wait` takes it.
    /// Goes home once the wait is set, as the wait dialog does, so the project is seen moving
    /// to Waiting.
    fn set_wait_text(
        &mut self,
        slug: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (s, bridge) = (slug.to_string(), self.bridge.clone());
        let task = cx.background_spawn(async move {
            let project = ctx_core::store::load(&s)?;
            let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
            let condition = wait::parse_shell(&words, |arg| ops::find_item(&project, arg))
                .map_err(anyhow::Error::msg)?;
            let note = format!("{} waits on {}.", project.name, condition.describe());
            ops::set_wait(&bridge, &s, Some(condition))?;
            anyhow::Ok(note)
        });
        self.finish_wait(task, window, cx);
    }

    /// Records that the user took something from the project's last "What's next?" answer.
    fn act_on_answer(&mut self, slug: &str, cx: &mut Context<Self>) {
        match brief::act_on_answer(slug) {
            Ok(a) => {
                self.snapshot.assessments.insert(slug.to_string(), a);
                self.next_open.remove(slug);
            }
            Err(e) => self.toast(
                format!("Could not save that you used the answer: {e:#}"),
                cx,
            ),
        }
        cx.notify();
    }

    /// The "What's next?" card at the top of the panel: the running check's stage, or the
    /// last answer with buttons to use it.
    fn whats_next(&self, p: &Project, now: DateTime<Utc>, cx: &mut Context<Self>) -> Option<Div> {
        let card = div()
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .bg(rgb(RAISED))
            .flex()
            .flex_col()
            .gap(px(8.0));
        if let Some(check) = self.assessing.get(&p.slug) {
            return Some(
                section("What's next").child(
                    card.child(
                        div()
                            .text_color(rgb(SECONDARY))
                            .child(format!("{}…", check.label())),
                    ),
                ),
            );
        }
        let a = self.snapshot.assessments.get(&p.slug)?;
        let mut card = card.child(
            div()
                .text_size(px(SIZE_SM))
                .text_color(rgb(MUTED))
                .child(format!("Claude checked {}", text::ago(a.time, now))),
        );
        // Items that changed since the check make the answer out of date: say what changed and
        // dim the answer until it is checked again.
        let changes = a.changes(p, &self.snapshot.cache.items);
        let behind = !changes.is_empty();
        if behind {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(rgb(WAIT))
                    .text_size(px(SIZE_SM))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_color(rgb(WAIT))
                            .child("This answer may be out of date. Since Claude checked:"),
                    )
                    .children(changes.into_iter().map(|c| div().child(c))),
            );
        }
        if !a.status.is_empty() {
            card = card.child(
                div()
                    .when(behind, |d| d.text_color(rgb(SECONDARY)))
                    .child(text::plain(&a.status)),
            );
        }
        let mut fields = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .when(behind, |d| d.opacity(0.6));
        // With an active plan, its steps are what the user is doing and does next.
        let plan = self.snapshot.plans.get(&p.slug);
        let (written_doing, written_next) = match plan {
            Some(plan) => ctx_core::planning::plan_doing_and_next(plan),
            None => (p.written_doing(), p.written_next()),
        };
        // An answer saved before ctx asked about Doing has none, and says nothing about it. With
        // a plan, Claude's Doing is taken once it is the step in progress or the Left off note.
        let doing_differs = !a.doing.is_empty()
            && match plan {
                Some(plan) => !ctx_core::planning::holds_doing(p, plan, &a.doing),
                None => !same(&a.doing, &written_doing),
            };
        let written_wait = p
            .wait
            .as_ref()
            .filter(|w| w.is_waiting())
            .map(|w| w.condition.describe())
            .unwrap_or_default();
        // What the user wrote beside what Claude finds, for the rows that differ.
        let mut rows = Vec::new();
        if doing_differs {
            rows.push(("Doing", written_doing.clone(), a.doing.clone()));
        }
        rows.push(("Next", written_next.clone(), a.next.clone()));
        rows.push(("Waiting on", written_wait.clone(), a.waiting_on.clone()));
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|(_, wrote, says)| !same(wrote, says))
            .collect();
        // Once the user takes Claude's Doing, Next and wait, the handoff matches, whatever the
        // check found. An answer without Doing cannot tell, since its note may be about Doing.
        let settled = !a.doing.is_empty() && rows.is_empty();
        let names_step =
            plan.is_some_and(|plan| ctx_core::planning::names_open_step(plan, &a.next));
        let next_differs = !a.next.is_empty() && !names_step && !same(&a.next, &written_next);
        let waiting = p.wait.as_ref().is_some_and(|w| w.is_waiting());
        let current_wait = p
            .wait
            .as_ref()
            .filter(|w| w.is_waiting())
            .map(|w| w.condition.describe());
        // The suggested wait is offered until the project waits on it.
        let suggested_wait = a.wait.clone().filter(|text| {
            let already = dialogs::parse_wait(p, text)
                .ok()
                .flatten()
                .is_some_and(|c| Some(c.describe()) == current_wait);
            !already && (!waiting || !a.handoff_current)
        });
        // Claude finds nothing to wait on, so the written wait is out of date.
        let stale_wait = waiting && !a.handoff_current && a.waiting_on.is_empty();
        let nothing_to_take =
            !doing_differs && !next_differs && suggested_wait.is_none() && !stale_wait;
        // Once the user takes what the answer offers, the handoff matches it, even where Claude's
        // words for the wait differ from how ctx describes it.
        let matches = nothing_to_take && (a.handoff_current || settled || a.acted);
        // An answer that matches the handoff, or that the user kept their own over, folds to one
        // line until its items change or the user opens it.
        let folds = !behind && (matches || a.kept);
        let open = self.next_open.contains(&p.slug);
        if folds && !open {
            let verdict = if matches {
                "matches your handoff"
            } else {
                "you kept your handoff"
            };
            let (s, t) = (p.slug.clone(), p.slug.clone());
            return Some(
                section("What's next").child(
                    div()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(rgb(RAISED))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(SIZE_SM))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(rgb(MUTED))
                                .child(format!(
                                    "Claude checked {} · {verdict}",
                                    text::ago(a.time, now)
                                )),
                        )
                        .child(button("next-show", "Show").on_click(cx.listener(
                            move |root, _, _, cx| {
                                root.next_open.insert(s.clone());
                                cx.notify();
                            },
                        )))
                        .child(
                            button("next-again", "Check again")
                                .on_click(cx.listener(move |root, _, _, cx| root.assess(&t, cx))),
                        ),
                ),
            );
        }
        if a.handoff_current || settled || matches {
            if !a.waiting_on.is_empty() {
                fields = fields.child(field("Waiting on", &a.waiting_on));
            }
            if doing_differs {
                fields = fields.child(field("Doing", &a.doing));
            }
            if same(&a.next, &written_next) {
                fields = fields.child(muted_field("Next", "Same as your handoff, below."));
            } else if !a.next.is_empty() {
                fields = fields.child(field("Next", &a.next));
            }
        } else {
            fields = fields.child(
                div()
                    .text_color(rgb(WAIT))
                    .child("Your handoff no longer matches."),
            );
            // When every row matches, only Claude's note says what differs.
            if !rows.is_empty() {
                fields = fields.child(compare(rows));
            }
            if same(&a.next, &written_next) && !a.next.is_empty() {
                fields = fields.child(muted_field("Next", "Same as your handoff, below."));
            }
            if !a.handoff_note.is_empty() {
                fields = fields.child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(rgb(SECONDARY))
                        .child(a.handoff_note.clone()),
                );
            }
        }
        card = card.child(fields);
        let mut buttons = div().flex().flex_wrap().gap(px(6.0)).text_size(px(SIZE_SM));
        if let Some(plan) = plan {
            // The plan keeps its steps: Claude's next step is added to it, and Claude's Doing
            // becomes where the user left off.
            if next_differs {
                let (s, plan, title) = (p.slug.clone(), plan.slug.clone(), a.next.clone());
                buttons = buttons.child(button("next-add", "Add as the next step").on_click(
                    cx.listener(move |root, _, _, cx| {
                        root.act_on_answer(&s, cx);
                        let (s, plan, title) = (s.clone(), plan.clone(), title.clone());
                        root.run_op("add the step", cx, move |_| {
                            let stamp = ctx_core::plan::Stamp {
                                time: Utc::now(),
                                author: ctx_core::plan::Author::User,
                            };
                            ctx_core::planning::change(&s, &plan, &stamp, |p| {
                                p.add_next(&title, "")
                            })
                            .map(|_| ())
                        });
                    }),
                ));
            }
            if doing_differs {
                let (s, doing) = (p.slug.clone(), a.doing.clone());
                buttons = buttons.child(button("next-left-off", "Use as Left off").on_click(
                    cx.listener(move |root, _, _, cx| {
                        root.act_on_answer(&s, cx);
                        let (s, doing) = (s.clone(), doing.clone());
                        root.run_op("update where you left off", cx, move |_| {
                            ops::set_left_off(&s, &doing)
                        });
                    }),
                ));
            }
        } else if doing_differs || next_differs {
            // Takes Claude's Doing and Next together, keeping what the user wrote where Claude
            // says nothing.
            let s = p.slug.clone();
            let doing = if a.doing.is_empty() {
                written_doing.clone()
            } else {
                a.doing.clone()
            };
            let next = if a.next.is_empty() {
                written_next.clone()
            } else {
                a.next.clone()
            };
            buttons = buttons.child(button("next-use", "Update the handoff").on_click(
                cx.listener(move |root, _, _, cx| {
                    root.act_on_answer(&s, cx);
                    let (s, doing, next) = (s.clone(), doing.clone(), next.clone());
                    root.run_op("update the handoff", cx, move |_| {
                        ops::set_handoff(&s, &doing, &next)
                    });
                }),
            ));
        }
        if let Some(text) = suggested_wait {
            let s = p.slug.clone();
            buttons = buttons.child(button("next-wait", format!("Wait on {text}")).on_click(
                cx.listener(move |root, _, window, cx| {
                    root.act_on_answer(&s, cx);
                    root.set_wait_text(&s, text.clone(), window, cx)
                }),
            ));
        } else if stale_wait {
            let s = p.slug.clone();
            buttons = buttons.child(button("next-clear", "Clear the wait").on_click(cx.listener(
                move |root, _, _, cx| {
                    root.act_on_answer(&s, cx);
                    let s = s.clone();
                    root.run_op("clear the wait", cx, move |bridge| {
                        ops::set_wait(bridge, &s, None)
                    });
                },
            )));
        }
        if folds {
            let s = p.slug.clone();
            buttons = buttons.child(button("next-hide", "Hide").on_click(cx.listener(
                move |root, _, _, cx| {
                    root.next_open.remove(&s);
                    cx.notify();
                },
            )));
        } else if !behind {
            let s = p.slug.clone();
            buttons = buttons.child(button("next-keep", "Keep mine").on_click(cx.listener(
                move |root, _, _, cx| {
                    match brief::keep_handoff(&s) {
                        Ok(a) => {
                            root.snapshot.assessments.insert(s.clone(), a);
                            root.next_open.remove(&s);
                        }
                        Err(e) => root.toast(format!("Could not keep your handoff: {e:#}"), cx),
                    }
                    cx.notify();
                },
            )));
        }
        let s = p.slug.clone();
        let again = if behind {
            primary("next-again", "Check again")
        } else {
            button("next-again", "Check again")
        };
        buttons =
            buttons.child(again.on_click(cx.listener(move |root, _, _, cx| root.assess(&s, cx))));
        Some(section("What's next").child(card.child(buttons)))
    }

    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_open = !self.panel_open;
        cx.notify();
    }

    fn panel(
        &self,
        p: &Project,
        width: f32,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let group = Group::of(p);
        let colors = match group {
            Group::Live => chip(Tone::Good),
            Group::Ready => chip(Tone::Busy),
            Group::Waiting => chip(Tone::Warn),
            Group::Done => chip(Tone::Muted),
        };
        let header = div()
            .px(px(18.0))
            .pt(px(16.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(rgb(BORDER))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(SIZE_TITLE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(p.name.clone()),
            )
            .child(pill(group.label(), colors));
        let body = if self.journal_open {
            self.journal(p, cx).into_any_element()
        } else {
            self.panel_body(p, now, cx).into_any_element()
        };
        // A strip over the right border that resizes the panel when dragged.
        let edge = div()
            .id("panel-edge")
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(-3.0))
            .w(px(6.0))
            .cursor_col_resize()
            .on_drag(PanelResize, |r, _, _, cx| cx.new(|_| r.clone()));
        div()
            .w(px(width))
            .flex_none()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(SURFACE))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(edge)
            .child(header)
            .child(self.actions(p, cx))
            .child(body)
    }

    /// An item in the panel: its label and title, its state, and when it was added. A PR or MR
    /// opens its review tab when clicked. A PR, MR or work item has a Wait button, shown on hover,
    /// and always while the project waits on the item.
    fn item_row(
        &self,
        p: &Project,
        entry: &ctx_core::store::Entry,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let item = &entry.item;
        let state = self.snapshot.state(item);
        let title = text::item_title(item, state.map(|s| s.title.as_str()), panel_name(item));
        let (status, tone) = self.item_status(item);
        let mut meta = vec![format!("added {}", text::ago(entry.added, now))];
        // A file's name is its title, so the folder tells two files apart.
        if let ItemRef::File { path } = item
            && let Some(dir) = path.parent()
        {
            meta.insert(0, ctx_core::paths::tilde(dir));
        }
        if let Some(s) = state {
            if s.replies_due > 0 {
                meta.insert(0, format!("{} to reply to", s.replies_due));
            }
            if s.conflicts {
                meta.insert(0, "conflicts".into());
            }
        }
        let watchable = item.is_remote();
        let waited_on = p
            .wait
            .as_ref()
            .filter(|w| w.is_waiting())
            .is_some_and(|w| w.condition.item() == Some(item.key().as_str()));
        let wait = watchable.then(|| {
            let (slug, watched) = (p.slug.clone(), item.clone());
            small_button(
                SharedString::from(format!("item-wait-{}", item.key())),
                if waited_on { "Waiting…" } else { "Wait…" },
            )
            .py(px(0.0))
            .when(!waited_on, |b| {
                b.invisible().group_hover("item-row", |s| s.visible())
            })
            .on_click(cx.listener(move |root, _, window, cx| {
                cx.stop_propagation();
                root.wait_on_item(&slug, &watched, window, cx);
            }))
        });
        self.item_base(item, cx)
            .group("item-row")
            .flex_col()
            .gap(px(2.0))
            .py(px(8.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .child(icon(icons::item(item), 14.0, chip(tone).1).mt(px(2.0)))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(title),
                            ),
                    )
                    .child(pill(status, chip(tone))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .pl(px(22.0))
                    .text_size(px(SIZE_SM))
                    .text_color(rgb(SECONDARY))
                    .child(div().min_w(px(0.0)).child(meta.join(" · ")))
                    .children(wait),
            )
    }

    /// An item's state and its tone, for its chip wherever the item is listed.
    fn item_status(&self, item: &ItemRef) -> (String, Tone) {
        match (
            self.snapshot.state(item),
            self.snapshot.cache.errors.get(&item.key()),
        ) {
            (Some(s), _) => (s.status.clone(), s.tone),
            (None, Some(_)) => ("fetch failed".to_string(), Tone::Bad),
            (None, None) if item.is_remote() => ("not fetched".to_string(), Tone::Muted),
            (None, None) => (item.kind_label().to_string(), Tone::Neutral),
        }
    }

    /// A merged or closed item on one line, dimmed: its label, title and state.
    fn closed_item_row(
        &self,
        entry: &ctx_core::store::Entry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let item = &entry.item;
        let state = self.snapshot.state(item);
        let title = text::item_title(item, state.map(|s| s.title.as_str()), panel_name(item));
        self.item_base(item, cx)
            .items_center()
            .gap(px(8.0))
            .py(px(4.0))
            .text_size(px(SIZE_SM))
            .text_color(rgb(SECONDARY))
            .child(icon(icons::item(item), 12.0, MUTED))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(title))
            .child(
                div()
                    .flex_none()
                    .child(state.map(|s| s.status.clone()).unwrap_or_default()),
            )
    }

    /// What an item row starts from. A PR or MR opens its review tab, a file opens in a tab, and
    /// another item with a web page, such as a work item, opens that page.
    fn item_base(&self, item: &ItemRef, cx: &mut Context<Self>) -> Stateful<Div> {
        let review = reviewable(item).then(|| item.clone());
        let file = match item {
            ItemRef::File { path } => Some(path.clone()),
            _ => None,
        };
        let url = self
            .snapshot
            .state(item)
            .and_then(|s| s.url.clone())
            .filter(|u| !u.is_empty() && review.is_none() && file.is_none());
        let clickable = review.is_some() || file.is_some() || url.is_some();
        div()
            .id(SharedString::from(format!("item-{}", item.key())))
            .flex()
            .px(px(10.0))
            .rounded(px(6.0))
            .when(clickable, |d| {
                d.cursor_pointer().hover(|s| s.bg(rgb(RAISED)))
            })
            .when_some(review, |d, item| {
                d.on_click(cx.listener(move |root, _, window, cx| {
                    root.open_review(item.clone(), window, cx)
                }))
            })
            .when_some(file, |d, path| {
                d.on_click(
                    cx.listener(move |root, _, window, cx| {
                        root.open_file(path.clone(), window, cx)
                    }),
                )
            })
            .when_some(url, |d, url| {
                d.on_click(cx.listener(move |root, _, _, cx| root.open_on_web(&url, cx)))
            })
    }

    /// The handoff of a project with an active plan: the plan's step in progress and next step,
    /// where the user left off, and the steps that wait on something.
    fn plan_handoff(
        &self,
        p: &Project,
        plan: &Plan,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (finished, total) = plan.progress();
        let line = |s: &Step| format!("{} {}", s.id, s.title);
        let current = plan.current();
        let doing = current.filter(|s| s.status == StepStatus::Doing);
        let next = match current {
            Some(s) if s.status != StepStatus::Doing && plan.is_ready(s) => Some(s),
            _ => plan.upcoming().find(|s| plan.is_ready(s)),
        };
        let mut fields = div().flex().flex_col().gap(px(6.0)).child(field(
            "Plan",
            &format!("{} · {finished} of {total} steps finished", plan.title),
        ));
        if let Some(s) = doing {
            fields = fields.child(field("Doing", &line(s)));
        }
        fields = match next {
            Some(s) => fields.child(field("Next", &line(s))),
            None => fields.child(muted_field("Next", "No step is ready.")),
        };
        let mut links = div().flex().gap(px(14.0)).child(
            link("handoff-detour", "Do something else first…").on_click(cx.listener({
                let (s, plan) = (p.slug.clone(), plan.slug.clone());
                move |root, _, window, cx| root.add_next_step(&s, &plan, window, cx)
            })),
        );
        // Claude can only start in a live project's workspace.
        if p.state == State::Live {
            let s = p.slug.clone();
            links = links.child(link("plan-continue", "Continue in Claude").on_click(
                cx.listener(move |root, _, window, cx| root.continue_plan(&s, window, cx)),
            ));
        }
        fields = fields.child(
            div()
                .flex()
                .gap(px(10.0))
                .child(div().w(px(LABEL_WIDTH)).flex_none())
                .child(links),
        );
        if let Some(left) = &p.left_off {
            fields = match ctx_core::planning::left_off_stale(left, plan) {
                None => fields.child(field("Left off", &left.text)),
                Some(stale) => {
                    fields.child(muted_field("Left off", &format!("{} ({stale})", left.text)))
                }
            };
        }
        for (step, on, since) in plan.blocked() {
            let when = since
                .map(|t| format!(", since {}", text::ago(t, now)))
                .unwrap_or_default();
            fields = fields.child(colored_field(
                "Waiting on",
                &format!("{} for {}{when}", on.describe(), step.id),
                WAIT,
            ));
        }
        if let Some(cleared) = p.wait.as_ref().and_then(|w| w.cleared.as_ref())
            && plan.blocked().next().is_none()
        {
            fields = fields.child(muted_field(
                "Waiting on",
                &format!(
                    "Nothing now. Cleared {}: {}",
                    text::ago(cleared.at, now),
                    cleared.reason
                ),
            ));
        }
        let open = plan.open_questions().count();
        if open > 0 {
            let text = match open {
                1 => "1 question for you".to_string(),
                n => format!("{n} questions for you"),
            };
            fields = fields.child(colored_field("Questions", &text, WAIT));
        }
        let s = p.slug.clone();
        let controls = div()
            .flex()
            .gap(px(14.0))
            .child(link("handoff-edit", "Edit").on_click(
                cx.listener(move |root, _, window, cx| root.edit_handoff(&s, window, cx)),
            ))
            .child(
                link("plan-open", "Open the plan")
                    .on_click(cx.listener(|root, _, window, cx| root.open_plan(window, cx))),
            );
        section_with("Handoff", controls).child(fields)
    }

    fn panel_body(
        &self,
        p: &Project,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut body = div()
            .id("panel")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(20.0));

        if let Some(card) = self.whats_next(p, now, cx) {
            body = body.child(card);
        }

        // Handoff. With an active plan the plan says where the work is, and the handoff adds
        // where the user left off.
        if let Some(plan) = self.snapshot.plans.get(&p.slug) {
            body = body.child(self.plan_handoff(p, plan, now, cx));
        } else {
            let next = p.written_next();
            let doing = p.written_doing();
            let mut fields = div().flex().flex_col().gap(px(6.0));
            if !doing.trim().is_empty() {
                fields = fields.child(field("Doing", &doing));
            }
            if !next.trim().is_empty() {
                fields = fields.child(field("Next", &next));
                // Claude can only start in a live project's workspace.
                if p.state == State::Live {
                    let s = p.slug.clone();
                    fields = fields.child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .child(div().w(px(LABEL_WIDTH)).flex_none())
                            .child(
                                link("handoff-ask-claude", "Ask Claude to do this…").on_click(
                                    cx.listener(move |root, _, window, cx| {
                                        root.ask_claude(&s, window, cx)
                                    }),
                                ),
                            ),
                    );
                }
            }
            match &p.wait {
                Some(w) if w.is_waiting() => {
                    fields = fields.child(field("Waiting on", &w.condition.describe()))
                }
                Some(w) => {
                    let text = match &w.cleared {
                        Some(c) => format!(
                            "Nothing now. Cleared {}: {}",
                            text::ago(c.at, now),
                            c.reason
                        ),
                        None => "Nothing now.".to_string(),
                    };
                    fields = fields.child(muted_field("Waiting on", &text))
                }
                None => {}
            }
            if doing.trim().is_empty() && next.trim().is_empty() && p.wait.is_none() {
                fields = fields.child(div().text_color(rgb(SECONDARY)).child("No handoff yet."));
            }
            let s = p.slug.clone();
            let edit = link("handoff-edit", "Edit").on_click(
                cx.listener(move |root, _, window, cx| root.edit_handoff(&s, window, cx)),
            );
            body = body.child(section_with("Handoff", edit).child(fields));
        }

        // Since you left.
        if let Some(since) = self
            .snapshot
            .since
            .get(&p.slug)
            .filter(|s| !s.changes.is_empty())
        {
            let mut card = div()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(rgb(RAISED))
                .flex()
                .flex_col()
                .gap(px(6.0));
            for c in &since.changes {
                card = card.child(div().child(text::change(c)));
            }
            body = body.child(section("Since you left").child(card));
        }

        // Items.
        if !p.items.is_empty() {
            let mut items = section("Items").gap(px(2.0));
            let closed =
                |e: &&ctx_core::store::Entry| self.snapshot.state(&e.item).is_some_and(|s| !s.open);
            let (finished, open): (Vec<_>, Vec<_>) = p.items.iter().partition(closed);
            // With nothing open, the finished items are all there is, so they show unfolded.
            let fold = !open.is_empty() && !finished.is_empty();
            for entry in open {
                items = items.child(self.item_row(p, entry, now, cx));
            }
            if fold {
                let shown = self.closed_items_open;
                items = items.child(
                    div()
                        .id("closed-items")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .text_size(px(SIZE_SM))
                        .text_color(rgb(SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
                        .on_click(cx.listener(|root, _, _, cx| {
                            root.closed_items_open = !root.closed_items_open;
                            cx.notify();
                        }))
                        .child(disclosure(shown))
                        .child(match finished.len() {
                            1 => "1 merged or closed item".to_string(),
                            n => format!("{n} merged or closed items"),
                        })
                        // Naming them says where a merged PR went.
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_color(rgb(MUTED))
                                .child(
                                    finished
                                        .iter()
                                        .map(|e| e.item.label())
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                ),
                        ),
                );
            }
            if !fold || self.closed_items_open {
                for entry in finished {
                    items = items.child(self.closed_item_row(entry, cx));
                }
            }
            body = body.child(items);
        }

        // Claude sessions: those running now, then those set aside to resume.
        let running = self
            .snapshot
            .claude
            .get(&p.slug)
            .cloned()
            .unwrap_or_default();
        let frozen: Vec<_> = p
            .claude_sessions
            .iter()
            .filter(|s| s.frozen.is_some() && !running.iter().any(|(r, _)| r.id == s.id))
            .collect();
        // Sessions that ended without being frozen, such as when the app quit, newest first and
        // only from the last week, so they can still be resumed.
        let mut ended: Vec<_> = p
            .claude_sessions
            .iter()
            .filter(|s| s.frozen.is_none() && !running.iter().any(|(r, _)| r.id == s.id))
            .filter(|s| now.signed_duration_since(s.started).num_days() < 7)
            .filter(|s| has_transcript(s, self.claude.config_dir.as_deref()))
            .collect();
        ended.sort_by(|a, b| b.started.cmp(&a.started));
        ended.truncate(3);
        if !running.is_empty() || !frozen.is_empty() || !ended.is_empty() {
            let mut sessions = section("Claude sessions").gap(px(2.0));
            let workspace = self.workspaces.get(&p.slug).cloned();
            for (session, live) in &running {
                let (state, color) = match live.status {
                    Status::Idle => ("waiting for you", SECONDARY),
                    _ => ("working", LIVE),
                };
                let started = text::ago(session.started, now);
                // A session in one of the app's tabs shows that tab when clicked.
                let tab = session
                    .terminal
                    .clone()
                    .or_else(|| live.terminal.clone())
                    .filter(|t| {
                        workspace
                            .as_ref()
                            .is_some_and(|ws| ws.read(cx).has_terminal(t))
                    });
                let row = session_row(
                    format!("session-{}", session.id),
                    live.name
                        .clone()
                        .unwrap_or_else(|| self.session_name(session)),
                    format!("{state} · started {started}"),
                    color,
                    (
                        icons::CLAUDE_SESSION,
                        if color == SECONDARY { CLAUDE } else { color },
                    ),
                    tab.is_some().then_some("Show tab"),
                );
                sessions =
                    sessions.child(row.when_some(tab, |d, tab| {
                        d.on_click(cx.listener(move |root, _, window, cx| {
                            root.show_terminal(&tab, window, cx)
                        }))
                    }));
            }
            for session in frozen {
                let at = session
                    .frozen
                    .as_ref()
                    .map(|f| f.at)
                    .unwrap_or(session.started);
                let row = session_row(
                    format!("session-{}", session.id),
                    self.session_name(session),
                    format!("frozen {}", text::ago(at, now)),
                    SECONDARY,
                    (IconName::Snowflake, ICE),
                    Some("Resume"),
                );
                let session = session.clone();
                sessions = sessions.child(row.on_click(cx.listener(move |root, _, window, cx| {
                    root.resume_session(&session, window, cx)
                })));
            }
            for session in ended {
                let row = session_row(
                    format!("session-{}", session.id),
                    self.session_name(session),
                    format!("ended · started {}", text::ago(session.started, now)),
                    MUTED,
                    (icons::CLAUDE_SESSION, MUTED),
                    Some("Resume"),
                );
                let session = session.clone();
                sessions = sessions.child(row.on_click(cx.listener(move |root, _, window, cx| {
                    root.resume_session(&session, window, cx)
                })));
            }
            body = body.child(sessions);
        }

        // Notes, which open in a tab.
        if let Some(notes) = self.snapshot.notes.get(&p.slug).filter(|n| !n.is_empty()) {
            let mut list = section("Notes").gap(px(2.0));
            for (i, note) in notes.iter().enumerate() {
                let path = note.path.clone();
                list = list.child(
                    div()
                        .id(("note", i))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(RAISED)))
                        .on_click(cx.listener(move |root, _, window, cx| {
                            root.open_note(path.clone(), window, cx)
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(icon(icons::NOTE, 14.0, WAIT))
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .truncate()
                                        .child(note.title.clone()),
                                ),
                        )
                        // The time tells apart notes with the same title, such as two fix plans.
                        .child(
                            div()
                                .text_size(px(SIZE_SM))
                                .text_color(rgb(SECONDARY))
                                .child(format!(
                                    "{} · {}",
                                    text::note_source(&note.source),
                                    text::day_time(note.captured)
                                )),
                        ),
                );
            }
            body = body.child(list);
        }

        // The latest journal entries.
        let journal = self.snapshot.journals.get(&p.slug);
        if let Some(entries) = journal.filter(|e| !e.is_empty()) {
            let today = Local::now().date_naive();
            let mut latest = div().flex().flex_col().gap(px(10.0));
            for entry in entries.iter().rev().take(3) {
                let (meta, text) = entry_text(entry);
                let when = entry
                    .time
                    .map(|t| format!("{} {}", text::day(t.date(), today), meta))
                    .unwrap_or(meta);
                latest = latest.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(entry_meta(entry, when))
                        .child(
                            div()
                                .line_clamp(3)
                                .text_ellipsis()
                                .child(text::one_paragraph(&text)),
                        ),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(heading("Journal"))
                            .child(link("show-journal", "Show all").on_click(cx.listener(
                                |root, _, _, cx| {
                                    root.journal_open = true;
                                    cx.notify();
                                },
                            ))),
                    )
                    .child(latest),
            );
        }
        body
    }

    /// What a Claude session is called in the panel: the name Claude showed for it, the title
    /// from its transcript, or the start of its ID.
    fn session_name(&self, session: &ctx_core::store::ClaudeSession) -> String {
        session
            .name
            .clone()
            .or_else(|| {
                self.snapshot
                    .session_titles
                    .get(&session.id)
                    .cloned()
                    .flatten()
            })
            .unwrap_or_else(|| session.label())
    }

    fn journal(&self, p: &Project, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div()
            .id("journal")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(button("journal-back", "← Back").on_click(cx.listener(
                        |root, _, _, cx| {
                            root.journal_open = false;
                            cx.notify();
                        },
                    )))
                    .child(
                        div()
                            .text_size(px(SIZE_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Journal"),
                    ),
            );
        let today = Local::now().date_naive();
        let entries = self
            .snapshot
            .journals
            .get(&p.slug)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut day: Option<(String, Div)> = None;
        for entry in entries.iter().rev() {
            let label = entry
                .time
                .map(|t| text::day(t.date(), today))
                .unwrap_or_else(|| "Undated".into());
            if day.as_ref().is_none_or(|(l, _)| *l != label) {
                if let Some((_, section)) = day.take() {
                    page = page.child(section);
                }
                day = Some((
                    label.clone(),
                    div().flex().flex_col().gap(px(8.0)).child(heading(label)),
                ));
            }
            let (meta, text) = entry_text(entry);
            if let Some((_, section)) = day.as_mut() {
                let row = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .pl(px(10.0))
                    .border_l_2()
                    .border_color(rgb(CONTROL_BORDER))
                    .child(entry_meta(entry, meta))
                    .child(div().child(text));
                *section = std::mem::replace(section, div()).child(row);
            }
        }
        if let Some((_, section)) = day {
            page = page.child(section);
        }
        page
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let tab = self
            .workspace_entity()
            .and_then(|ws| ws.read(cx).active_name(cx));
        let title = match (self.selected_project(), tab) {
            (None, _) => "Home".to_string(),
            (Some(p), None) => p.name.clone(),
            (Some(_), Some(tab)) if self.panel_open => tab,
            (Some(p), Some(tab)) => format!("{tab} — {}", p.name),
        };
        if self.shown_title != title {
            window.set_window_title(&title);
            self.shown_title = title.clone();
        }
        let main = match (self.selected_project(), self.workspace_entity()) {
            (Some(_), Some(ws)) => div()
                .flex_1()
                .min_w(px(0.0))
                .child(ws.clone())
                .into_any_element(),
            (Some(_), None) => div().flex_1().into_any_element(),
            (None, _) => self.home(now, cx).into_any_element(),
        };
        let panel = self
            .selected_project()
            .filter(|_| self.panel_open)
            .map(|p| {
                let width = self
                    .panel_width
                    .min(most_panel_width(window, self.sidebar_open));
                self.panel(p, width, now, cx).into_any_element()
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_size(px(SIZE_BODY))
            .line_height(relative(1.45))
            .text_color(rgb(TEXT))
            .bg(rgb(BACKGROUND))
            .track_focus(&self.focus)
            .relative()
            .on_action(cx.listener(|root, _: &TogglePanel, _, cx| root.toggle_panel(cx)))
            .on_action(cx.listener(|root, _: &WaitOnTab, window, cx| {
                if let Some(slug) = root.selected.clone() {
                    root.wait_on_tab(&slug, window, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &ToggleSidebar, _, cx| root.toggle_sidebar(cx)))
            .on_action(cx.listener(|root, _: &NewProject, window, cx| root.new_project(window, cx)))
            .on_action(cx.listener(|root, _: &OpenPalette, window, cx| {
                if root.dialog.is_none() {
                    root.open_palette(window, cx);
                }
            }))
            .on_modifiers_changed(
                cx.listener(|root, event: &ModifiersChangedEvent, window, cx| {
                    let m = event.modifiers;
                    let others = m.control || m.alt || m.platform || m.function;
                    let shift_alone = m.shift && !others;
                    let nothing = !m.shift && !others;
                    if root
                        .double_shift
                        .modifiers(shift_alone, nothing, Instant::now())
                        && root.dialog.is_none()
                    {
                        root.open_palette(window, cx);
                    }
                }),
            )
            .capture_key_down(cx.listener(|root, event: &KeyDownEvent, window, cx| {
                root.double_shift.key();
                // Escape closes any dialog, wherever focus is.
                let k = &event.keystroke;
                if root.dialog.is_some()
                    && k.key == "escape"
                    && !k.modifiers.platform
                    && !k.modifiers.control
                    && !k.modifiers.alt
                {
                    cx.stop_propagation();
                    root.close_dialog(window, cx);
                }
            }))
            .on_drag_move(
                cx.listener(|root, event: &DragMoveEvent<PanelResize>, window, cx| {
                    root.resize_panel(event.event.position.x, window, cx)
                }),
            )
            .on_drop(cx.listener(|root, _: &PanelResize, _, _| root.save_panel_width()))
            .on_drop(cx.listener(|root, _: &Dragged, _, cx| {
                // A drop outside the project rows leaves the order as it was.
                root.drop_at = None;
                cx.notify();
            }))
            .child(self.header(&title, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .when(self.sidebar_open, |d| d.child(self.sidebar(now, cx)))
                    .children(panel)
                    .child(main),
            )
            .child(self.toasts())
            .children(self.dialog.as_ref().map(|(view, _)| {
                div()
                    .id("dialog-layer")
                    .track_focus(&self.dialog_focus)
                    .key_context("Dialog")
                    .absolute()
                    .inset_0()
                    .flex()
                    .when(self.dialog_top, |d| d.items_start())
                    .when(!self.dialog_top, |d| d.items_center())
                    .justify_center()
                    .bg(hsla(0.0, 0.0, 0.0, 0.5))
                    .occlude()
                    .child(view.clone())
            }))
    }
}

/// Whether the item has review threads the review tab can show: a PR or an MR.
fn reviewable(item: &ctx_core::item::ItemRef) -> bool {
    item.is_review()
}

/// A button in the title bar that shows or hides part of the window, highlighted while it shows.
/// Its mouse down must stop there, so it does not start moving the window.
fn header_toggle(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    small_button(id, label).when(on, |d| d.bg(rgb(SELECTED)).text_color(rgb(TEXT)))
}

fn group_heading(group: Group, count: usize) -> Div {
    let (name, color) = icons::group(group);
    let label = group.label();
    div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(8.0))
        .pb(px(4.0))
        .child(icon_heading(name, color, label.to_string()))
        .child(count_badge(count))
}

fn section(title: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(heading(title.to_string()))
}

/// A section with a control, such as an Edit link, at the right of its heading.
fn section_with(title: &str, control: impl IntoElement) -> Div {
    div().flex().flex_col().gap(px(8.0)).child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(heading(title.to_string()))
            .child(control),
    )
}

fn field(label: &str, value: &str) -> impl IntoElement + use<> {
    div()
        .flex()
        .gap(px(10.0))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_none()
                .text_color(rgb(SECONDARY))
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w(px(0.0)).child(text::plain(value)))
}

/// Whether two texts say the same, ignoring case, spacing and a final full stop.
fn same(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches('.')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// A field whose value is a remark rather than content, in a quieter color.
fn muted_field(label: &str, value: &str) -> impl IntoElement + use<> {
    colored_field(label, value, SECONDARY)
}

/// Rows of what the user wrote beside what Claude says, under two headings.
fn compare(rows: Vec<(&str, String, String)>) -> impl IntoElement + use<> {
    let or_nothing = |s: String| {
        if s.trim().is_empty() {
            "Nothing".to_string()
        } else {
            text::plain(&s)
        }
    };
    let row = |label: Div, wrote: Div, says: Div| {
        div()
            .flex()
            .gap(px(10.0))
            .child(
                label
                    .w(px(LABEL_WIDTH))
                    .flex_none()
                    .text_color(rgb(SECONDARY)),
            )
            .child(wrote.flex_1().min_w(px(0.0)))
            .child(says.flex_1().min_w(px(0.0)))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(row(div(), heading("You wrote"), heading("Claude says")))
        .children(rows.into_iter().map(|(label, wrote, says)| {
            row(
                div().child(label.to_string()),
                div().text_color(rgb(SECONDARY)).child(or_nothing(wrote)),
                div().child(or_nothing(says)),
            )
        }))
}

fn colored_field(label: &str, value: &str, color: u32) -> impl IntoElement + use<> {
    div()
        .flex()
        .gap(px(10.0))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_none()
                .text_color(rgb(SECONDARY))
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_color(rgb(color))
                .child(value.to_string()),
        )
}

/// A Claude session in the panel: its name, its state, and what clicking it does, if anything.
fn session_row(
    id: String,
    name: String,
    detail: String,
    color: u32,
    (glyph, tint): (IconName, u32),
    action: Option<&'static str>,
) -> Stateful<Div> {
    let action_id = SharedString::from(format!("{id}-action"));
    div()
        .id(SharedString::from(id))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .when(action.is_some(), |d| {
            d.cursor_pointer().hover(|s| s.bg(rgb(RAISED)))
        })
        .child(icon(glyph, 14.0, tint))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().font_weight(FontWeight::MEDIUM).truncate().child(name))
                .child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(rgb(color))
                        .child(detail),
                ),
        )
        // The whole row runs the action; the link names it.
        .children(action.map(|a| link(action_id.clone(), a)))
}

/// A journal entry's meta line and text. An entry with a body shows its heading in the meta
/// line, such as `16:05 · frozen`, and an entry without one shows its heading as the text.
/// Whether Claude saved the session's conversation, so `claude --resume` can open it. A session
/// that ended before its first message has none. Claude keeps it under its config directory, in
/// a folder named for the working directory with every character but letters and digits
/// replaced by `-`.
fn has_transcript(
    session: &ctx_core::store::ClaudeSession,
    default_config: Option<&std::path::Path>,
) -> bool {
    let Some(cwd) = session.cwd.as_ref() else {
        return false;
    };
    let Some(config) = session
        .config_dir
        .clone()
        .or_else(|| default_config.map(|p| p.to_path_buf()))
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".claude")))
    else {
        return false;
    };
    let folder: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    config
        .join("projects")
        .join(folder)
        .join(format!("{}.jsonl", session.id))
        .is_file()
}

/// An item's name in the panel. A file's chip already says it is a file.
fn panel_name(item: &ItemRef) -> String {
    match item {
        ItemRef::File { .. } => item.label(),
        _ => item.describe(),
    }
}

/// A journal entry's meta line, with the icon for its kind before it.
fn entry_meta(entry: &JournalEntry, meta: String) -> Div {
    let (name, color) = icons::entry(&entry.heading);
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(SIZE_SM))
        .text_color(rgb(SECONDARY))
        .child(icon(name, 12.0, color))
        .child(div().min_w(px(0.0)).truncate().child(meta))
}

fn entry_text(entry: &JournalEntry) -> (String, String) {
    let time = entry.time.map(|t| t.format("%H:%M").to_string());
    let body = text::plain(&entry.body);
    if body.is_empty() {
        (time.unwrap_or_default(), entry.heading.clone())
    } else {
        let meta = match time {
            Some(t) => format!("{t} · {}", entry.heading),
            None => entry.heading.clone(),
        };
        (meta, body)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        // The watcher stops when the window does.
        self.bridge.stop();
    }
}
