//! The app's window: a header, the home view or the selected project's
//! workspace, and the project panel.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use ctx_core::config::Config;
use ctx_core::item::{ItemRef, Tone};
use ctx_core::live::{LiveSession, Status};
use ctx_core::next::News;
use ctx_core::ops;
use ctx_core::order::{self, Group, Section};
use ctx_core::plan::{Author, Plan, Stamp, StepId, StepStatus};
use ctx_core::store::{ClaudeSession, Project, State};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::bridge::{self, Bridge, Command};
use super::commands::{Action, Choice, DoubleShift, Listed, Palette, PaletteEvent};
use super::dialogs::{
    self, AddItemDialog, ConfirmDialog, DialogEvent, FreezeDialog, HandoffDialog, NewProjectDialog,
    NextStepDialog, Pick, PickDialog, SettingsDialog, WaitDialog,
};
use super::icons::{self, icon};
use super::snapshot::{JournalEntry, Snapshot, fingerprint};
use super::text;
use super::theme::*;
use super::workspace::{ClaudeLaunch, Workspace};
use gpui_kit::assets::IconName;

actions!(
    ctx,
    [
        TogglePanel,
        GoHome,
        NewProject,
        OpenPalette,
        WaitOnTab,
        AddItem,
        Settings
    ]
);

/// The width of the labels beside values in the panel, such as Next and Waiting on.
const LABEL_WIDTH: f32 = 84.0;

/// The widest the home view gets, so its rows stay easy to read across.
const HOME_WIDTH: f32 = 900.0;
/// The width of a project's name in the home view's rows.
const HOME_NAME_WIDTH: f32 = 250.0;

/// The most characters of a project's name the button that files an item in it shows.
const FILE_NAME_CHARS: usize = 26;

/// How long a message stays on screen.
const TOAST_FOR: Duration = Duration::from_secs(6);

/// How often the app reads Claude's session registry when nothing in the store changed.
const CLAUDE_EVERY: Duration = Duration::from_secs(5);
/// How often the app looks for a newer release. Most looks read the last answer and ask nothing.
const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(60 * 60);

/// What a confirmation dialog runs once the user confirms.
type OnConfirm = Box<dyn FnOnce(&mut Root, &mut Window, &mut Context<Root>)>;

/// What a pick dialog runs with the index of the option the user picked.
type OnPick = Box<dyn FnOnce(&mut Root, usize, &mut Window, &mut Context<Root>)>;

/// A project being dragged on the home view.
#[derive(Clone)]
struct Dragged {
    slug: String,
    name: String,
    section: Section,
    group: Group,
    news: bool,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .bg(themed(SELECTED))
            .border_1()
            .border_color(themed(CONTROL_BORDER))
            .font_family(UI_FONT)
            .text_size(px(SIZE_BODY))
            .text_color(themed(TEXT))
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

/// The widest the panel gets in this window, leaving `MAIN_MIN_WIDTH` for the workspace.
fn most_panel_width(window: &Window) -> f32 {
    let viewport = f32::from(window.viewport_size().width);
    (viewport - MAIN_MIN_WIDTH).max(PANEL_MIN_WIDTH)
}

pub struct Root {
    snapshot: Snapshot,
    /// The selected project, or `None` for the home view.
    selected: Option<String>,
    panel_open: bool,
    /// The panel's width in pixels, set by dragging its right edge.
    panel_width: f32,
    journal_open: bool,
    /// Whether the panel shows the project's merged and closed items, which it folds away.
    closed_items_open: bool,
    /// Whether the panel lists every open item of a project with many.
    all_items_open: bool,
    /// Whether the panel folds its items away under their heading.
    items_folded: bool,
    /// Whether the panel shows the notes from the last time the user worked on the project.
    notes_open: bool,
    /// The kind of item the panel lists, by `ItemRef::kind_label`, or `None` for every kind.
    item_kind: Option<&'static str>,
    since_open: bool,
    /// Labels of the "since you left" groups opened past their first few changes.
    since_groups_open: BTreeSet<String>,
    /// Whether the home view lists the unfiled items.
    home_unfiled_open: bool,
    home_frozen_open: bool,
    /// Whether the user hid the home view's warning about Claude hooks that need updating.
    hooks_hidden: bool,
    /// Whether the user hid the warning that Claude has an older ctx skill.
    skill_hidden: bool,
    /// The newer release whose notice the user hid. A later release shows the notice again.
    newer_hidden: Option<String>,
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
        if config.as_ref().as_ref().is_some_and(|c| c.updates.check) {
            // GitHub is asked at most once a day, however often this looks; the snapshot shows
            // the answer.
            std::thread::spawn(|| {
                loop {
                    let _ = ctx_core::update::newer();
                    std::thread::sleep(UPDATE_CHECK_EVERY);
                }
            });
        }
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
                                    Ok("next") => root.change_next(&slug, window, cx),
                                    Ok("settings") => root.settings(window, cx),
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
        show_appearance(window, cx);
        cx.observe_window_appearance(window, |_, window, cx| show_appearance(window, cx))
            .detach();
        // Quitting leaves the selected project, so what you saw in it is not new next time.
        cx.on_app_quit(|root, _| {
            if let Some(slug) = &root.selected {
                ops::quit_from(slug);
            }
            async {}
        })
        .detach();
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
            panel_open: true,
            panel_width: load_panel_width(),
            journal_open,
            closed_items_open: false,
            all_items_open: false,
            items_folded: false,
            notes_open: false,
            item_kind: None,
            since_open: false,
            since_groups_open: BTreeSet::new(),
            home_unfiled_open: false,
            home_frozen_open: false,
            hooks_hidden: false,
            skill_hidden: false,
            newer_hidden: None,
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
        self.all_items_open = false;
        self.item_kind = None;
        self.since_open = false;
        self.notes_open = false;
        self.since_groups_open.clear();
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
            Command::Message(text) => {
                // A message shown only in a window nobody looks at would be missed.
                if !window.is_window_active() {
                    notify_system(&text);
                }
                self.toast(text, cx)
            }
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
            DialogEvent::SettingsChanged => root.take_up_settings(window, cx),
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
        for (_, members) in self.snapshot.sections() {
            for p in members {
                slugs.push(p.slug.clone());
                options.push(Pick {
                    title: p.name.clone(),
                    detail: text::group_status(
                        Group::of(p).label(),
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

    /// Asks for an item to add to the project, typed or picked from the unfiled ones, and adds
    /// it.
    fn add_to_project(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.snapshot.project(slug).cloned() else {
            return;
        };
        let now = Utc::now();
        let unfiled = self
            .snapshot
            .unfiled
            .iter()
            .map(|item| {
                let state = self.snapshot.state(item);
                let pick = Pick {
                    title: text::item_title(item, state.map(|s| s.title.as_str()), item.label()),
                    detail: text::item_detail(state, now),
                };
                (item.clone(), pick)
            })
            .collect();
        let config = self.config.clone();
        let dialog = cx.new(|cx| AddItemDialog::new(project, unfiled, config, window, cx));
        self.show_dialog(dialog, window, cx);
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

    /// Takes an item off the project. Adding it again undoes that, so it asks nothing first.
    fn remove_item(&mut self, slug: String, key: String, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { ops::remove_item(&slug, &key) });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let note = match task.await {
                Ok(item) => format!("Removed {}. + Add puts it back.", item.describe()),
                Err(e) => format!("Could not remove the item: {e:#}"),
            };
            let _ = this.update(cx, |root, cx| root.toast(note, cx));
        })
        .detach();
    }

    /// The × that removes the item in its row, shown on hover.
    fn remove_item_button(
        &self,
        slug: &str,
        item: &ItemRef,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (slug, key) = (slug.to_string(), item.key());
        div()
            .id(SharedString::from(format!("item-remove-{key}")))
            .flex_none()
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(themed(MUTED))
            .cursor_pointer()
            .invisible()
            .group_hover("item-row", |s| s.visible())
            .hover(|s| s.bg(themed(SELECTED)).text_color(themed(BAD)))
            .tooltip(|window, cx| Tooltip::new("Remove from the project").build(window, cx))
            .on_click(cx.listener(move |root, _, _, cx| {
                cx.stop_propagation();
                root.remove_item(slug.clone(), key.clone(), cx);
            }))
            .child("×")
    }

    /// Opens the folder that holds the project's data in Finder.
    fn show_files(&mut self, slug: &str, cx: &mut Context<Self>) {
        let dir = ctx_core::store::project_dir(slug);
        if let Err(e) = std::process::Command::new("open").arg(&dir).spawn() {
            self.toast(format!("Could not open {}: {e}", dir.display()), cx);
        }
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Utc::now();
        let mut projects = Vec::new();
        for (_, members) in self.snapshot.sections() {
            for p in members {
                projects.push(Listed {
                    slug: p.slug.clone(),
                    name: p.name.clone(),
                    detail: text::group_status(
                        Group::of(p).label(),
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
            (Action::Settings, _) => self.settings(window, cx),
            (Action::NewProject, _) => self.new_project(window, cx),
            (Action::TogglePanel, _) => self.toggle_panel(cx),
            (Action::Freeze, Some(s)) => self.freeze(&s, window, cx),
            (Action::Thaw, Some(s)) => self.thaw(&s, window, cx),
            (Action::Wait, Some(s)) => self.wait(&s, window, cx),
            (Action::WaitOnTab, Some(s)) => self.wait_on_tab(&s, window, cx),
            (Action::Done, Some(s)) => self.done(&s, window, cx),
            (Action::AddItem, Some(s)) => self.add_to_project(&s, window, cx),
            (Action::ShowFiles, Some(s)) => self.show_files(&s, cx),
            (Action::EditHandoff, Some(s)) => self.edit_handoff(&s, window, cx),
            (Action::OpenPlan, Some(_)) => self.open_plan(window, cx),
            (Action::ContinuePlan, Some(s)) => self.start_plan(&s, window, cx),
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

    /// What the project can wait on.
    fn wait_choices(&self, project: &Project) -> Vec<dialogs::Choice> {
        dialogs::wait_choices(project, &self.snapshot.cache.items, Utc::now())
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

    /// Adds what the active tab shows, its Claude session or its PR, to what the project waits
    /// on, so the first of them to be met ends the wait. A shell or note tab has nothing of its
    /// own to wait on, so the wait dialog opens instead.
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
            let on = target.condition();
            let (step, all) = ops::wait_also(&bridge, &s, on.clone())?;
            // Alone, the tab's own words say more than the condition's: which Claude tab.
            let what = match all == on {
                true => target.describe(),
                false => all.describe(),
            };
            ops::wait_note(&s, &what, step.as_ref())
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

    fn clear_wait(&mut self, slug: &str, cx: &mut Context<Self>) {
        let s = slug.to_string();
        self.run_op("clear the wait", cx, move |bridge| {
            ops::set_wait(bridge, &s, None)
        });
    }

    /// Puts a step of the plan that waits on something back to do.
    fn clear_step_wait(&mut self, slug: &str, plan: &str, step: &StepId, cx: &mut Context<Self>) {
        let (s, plan, step) = (slug.to_string(), plan.to_string(), step.clone());
        self.run_op("clear the wait", cx, move |bridge| {
            let stamp = Stamp {
                time: Utc::now(),
                author: Author::User,
            };
            ops::unblock_step(bridge, &s, &plan, step.as_str(), &stamp).map(|_| ())
        });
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
        let choices = dialogs::item_wait_choices(item, &self.snapshot.cache.items);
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

    fn change_next(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        let plan = self.snapshot.plans.get(slug).cloned();
        let dialog = cx.new(|cx| NextStepDialog::new(project, plan.as_ref(), window, cx));
        self.show_dialog(dialog, window, cx);
    }

    /// Shows the tab where Claude runs in the project, or else starts Claude on what is next.
    fn start(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.load(slug, cx) else {
            return;
        };
        if let Some(tab) = self.claude_tab(&project, cx) {
            self.show_terminal(&tab, window, cx);
        } else if self.snapshot.plans.contains_key(slug) {
            self.start_plan(slug, window, cx);
        } else {
            let prompt = ctx_core::prompt::next_step(&project, &project.written_next());
            self.send_to_claude(slug, prompt, window, cx);
        }
    }

    /// Has Claude say where the project stands and offer what to do next, in a new tab.
    fn catch_up(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_workspace_of(slug, window, cx);
        if let Some(ws) = self.workspaces.get(slug).cloned() {
            ws.update(cx, |ws, cx| ws.new_briefed_claude(window, cx));
        }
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

    fn settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|_| SettingsDialog::new());
        self.show_dialog(dialog, window, cx);
    }

    /// Uses the config file's settings as they are now. The watcher keeps the ones it started
    /// with until the app starts again.
    fn take_up_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(config) = ctx_core::config::load() {
            self.config = Arc::new(Some(config));
        }
        show_appearance(window, cx);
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
    fn start_plan(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.send_to_claude(slug, ctx_core::prompt::plan_step(), window, cx);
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
        session: &ClaudeSession,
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

    fn confirm_delete_sessions(
        &mut self,
        sessions: Vec<ClaudeSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = sessions.len();
        let lines = vec![
            "ctx moves their transcripts to the Trash, so they can no longer be resumed.".into(),
            "Sessions that are running or frozen stay.".into(),
        ];
        self.confirm(
            format!("Delete {count} ended Claude sessions?"),
            lines,
            "Delete",
            Box::new(move |root, _, cx| root.delete_sessions(sessions, cx)),
            window,
            cx,
        );
    }

    /// Deletes Claude sessions that no longer run.
    fn delete_sessions(&mut self, sessions: Vec<ClaudeSession>, cx: &mut Context<Self>) {
        let done = match sessions.as_slice() {
            [one] => format!(
                "Deleted {}. Its transcript is in the Trash.",
                self.session_name(one)
            ),
            many => format!(
                "Deleted {} Claude sessions. Their transcripts are in the Trash.",
                many.len()
            ),
        };
        let config_dir = self.claude.config_dir.clone();
        let task =
            cx.background_spawn(
                async move { ops::delete_claudes(&sessions, config_dir, &ops::trash) },
            );
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let note = match task.await {
                Ok(()) => done,
                Err(e) => format!("Could not delete: {e:#}"),
            };
            let _ = this.update(cx, |root, cx| root.toast(note, cx));
        })
        .detach();
    }

    /// Deletes the session in its row. The Trash keeps the transcript, so it asks nothing first.
    fn delete_session_button(
        &self,
        session: &ClaudeSession,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let session = session.clone();
        div()
            .id(SharedString::from(format!("session-{}-delete", session.id)))
            .flex_none()
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_color(themed(MUTED))
            .cursor_pointer()
            .hover(|s| s.bg(themed(SELECTED)).text_color(themed(BAD)))
            .tooltip(|window, cx| Tooltip::new("Delete this session").build(window, cx))
            .on_click(cx.listener(move |root, _, _, cx| {
                cx.stop_propagation();
                root.delete_sessions(vec![session.clone()], cx);
            }))
            .child("×")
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
        let (a, b, c) = (p.slug.clone(), p.slug.clone(), p.slug.clone());
        div()
            .flex()
            .gap(px(6.0))
            .px(px(18.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(themed(BORDER))
            .text_size(px(SIZE_SM))
            .child(if frozen {
                primary("act-thaw", "Thaw")
                    .on_click(cx.listener(move |root, _, window, cx| root.thaw(&a, window, cx)))
            } else {
                button("act-freeze", "Freeze…")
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
                    .bg(themed(RAISED))
                    .border_1()
                    .border_color(themed(CONTROL_BORDER))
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
            .bg(themed(SURFACE))
            .border_b_1()
            .border_color(themed(BORDER))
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
                    .text_color(themed(SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title.to_string()),
            )
            // The way back home and, beside it, the project's panel.
            .child(
                div()
                    .absolute()
                    // Clear of the window's traffic lights.
                    .left(px(84.0))
                    .flex()
                    .gap(px(6.0))
                    .when(self.selected.is_some(), |d| {
                        let new = self.snapshot.new_elsewhere(self.selected.as_deref());
                        d.child(
                            small_button("home-button", text::home_label(new))
                                .when(new > 0, |b| b.text_color(themed(LIVE)))
                                .tooltip(|window, cx| {
                                    Tooltip::new("All your projects  ⌘B").build(window, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|root, _, window, cx| {
                                        cx.stop_propagation();
                                        root.select(None, window, cx);
                                    }),
                                ),
                        )
                    })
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

    /// Lets the user drag a project on the home view to reorder it, and shows where a dragged one
    /// would land.
    fn reorderable(
        &self,
        row: Stateful<Div>,
        p: &Project,
        section: Section,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let group = Group::of(p);
        let target = p.slug.clone();
        // Only Ready puts the projects with something new first.
        let news = section == Section::Ready && self.snapshot.news.contains_key(&p.slug);
        let dragged = Dragged {
            slug: p.slug.clone(),
            name: p.name.clone(),
            section,
            group,
            news,
        };
        let marker = self
            .drop_at
            .as_ref()
            .filter(|d| cx.has_active_drag() && d.target == p.slug)
            .map(|d| d.above);
        row.relative()
            .children(marker.map(|above| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .h(px(2.0))
                    .bg(themed(ACCENT))
                    .map(|d| if above { d.top_0() } else { d.bottom_0() })
            }))
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .on_drag_move(
                cx.listener(move |root, event: &DragMoveEvent<Dragged>, _, cx| {
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    let (from, slug) = {
                        let dragged = event.drag(cx);
                        (
                            (dragged.section, dragged.news, dragged.group),
                            dragged.slug.clone(),
                        )
                    };
                    // A project moves only among the projects its section sorts alike: those with
                    // news or without, and live or frozen.
                    let at = (from == (section, news, group) && slug != target).then(|| DropAt {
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
        let text = format!(
            "{files} runs older ctx hooks. Until it has the new ones, plans you approve in plan \
             mode are not added to the project, and your answers to a plan's questions do not \
             reach Claude. Run ctx hooks and merge its output into the file."
        );
        warning(
            "ctx's Claude hooks need updating",
            text,
            link("hooks-hide", "Hide").on_click(cx.listener(|root, _, _, cx| {
                root.hooks_hidden = true;
                cx.notify();
            })),
        )
    }

    fn newer_notice(&self, version: &str, cx: &mut Context<Self>) -> Div {
        let text = format!(
            "You have {}. Pull the repository and run just install, then ctx skill --write.",
            ctx_core::update::CURRENT
        );
        let hidden = version.to_string();
        warning(
            "A newer ctx is available",
            format!("ctx {version} is out. {text}"),
            link("newer-hide", "Hide").on_click(cx.listener(move |root, _, _, cx| {
                root.newer_hidden = Some(hidden.clone());
                cx.notify();
            })),
        )
    }

    fn skill_warning(&self, path: &std::path::Path, cx: &mut Context<Self>) -> Div {
        let text = format!(
            "{} is from another version of ctx, so Claude may not follow your plans and waits \
             as this one does. Run ctx skill --write to replace it.",
            path.display()
        );
        warning(
            "Claude's ctx skill needs updating",
            text,
            link("skill-hide", "Hide").on_click(cx.listener(|root, _, _, cx| {
                root.skill_hidden = true;
                cx.notify();
            })),
        )
    }

    /// What to do now: one project to take up next, then the rest, each on one line.
    fn home(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> impl IntoElement {
        // Until the store is read there are no projects to show, which is not "nothing ready".
        if !self.snapshot.loaded {
            return div().id("home").flex_1();
        }
        let ready = self.snapshot.section(Section::Ready);
        let needs_step = self.snapshot.section(Section::NeedsStep);
        let waiting = self.snapshot.section(Section::Waiting);
        let frozen = self.snapshot.section(Section::Frozen);
        let mut page = div()
            .w_full()
            .max_w(px(HOME_WIDTH))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(28.0));
        if !self.snapshot.hooks_lacking.is_empty() && !self.hooks_hidden {
            page = page.child(self.hooks_warning(cx));
        }
        if let Some(path) = &self.snapshot.old_skill
            && !self.skill_hidden
        {
            page = page.child(self.skill_warning(path, cx));
        }
        if let Some(version) = &self.snapshot.newer
            && self.newer_hidden.as_ref() != Some(version)
        {
            page = page.child(self.newer_notice(version, cx));
        }
        let first = ready.first();
        let top = div()
            .flex()
            .items_center()
            .justify_between()
            .child(match first {
                Some(_) => heading("Up next"),
                None => nothing_ready(needs_step.len(), waiting.len()),
            })
            .child(
                button("new-project", "+ New project")
                    .text_size(px(SIZE_SM))
                    .child(keys("⌘N"))
                    .on_click(cx.listener(|root, _, window, cx| root.new_project(window, cx))),
            );
        page = page.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(top)
                .children(first.map(|p| self.up_next(p, now, cx))),
        );
        let rest = ready.get(1..).unwrap_or_default();
        if !rest.is_empty() {
            let rows = rest.iter().map(|p| self.ready_row(p, now, cx)).collect();
            page = page.child(home_section(Section::Ready, "Also ready", rows));
        }
        if !needs_step.is_empty() {
            let rows = needs_step.iter().map(|p| self.needs_step_row(p, now, cx));
            let rows = rows.collect();
            page = page.child(home_section(
                Section::NeedsStep,
                Section::NeedsStep.label(),
                rows,
            ));
        }
        if !waiting.is_empty() {
            let rows = waiting.iter().map(|p| self.waiting_row(p, now, cx));
            let rows = rows.collect();
            page = page.child(home_section(
                Section::Waiting,
                Section::Waiting.label(),
                rows,
            ));
        }
        if !self.snapshot.stale.is_empty() {
            page = page.child(self.home_stale(now, cx));
        }
        if !frozen.is_empty() {
            page = page.child(self.home_frozen(&frozen, now, cx));
        }
        if !self.snapshot.unfiled.is_empty() {
            page = page.child(self.home_unfiled(now, cx));
        }
        div()
            .id("home")
            .flex_1()
            .min_w(px(0.0))
            .overflow_y_scroll()
            .px(px(40.0))
            .py(px(32.0))
            .child(page)
    }

    /// The project to take up next: what to do in it, why, and a button that does it.
    fn up_next(&self, p: &Project, now: DateTime<Utc>, cx: &mut Context<Self>) -> Stateful<Div> {
        let news = self.snapshot.news.get(&p.slug);
        let next = self.snapshot.next_step(p);
        let plan = self.snapshot.plans.get(&p.slug);
        let why = news.map(|n| match n.at() {
            Some(at) => format!("{} {}", n.headline(), text::ago(at, now)),
            None => n.headline(),
        });
        let progress = plan.map(|plan| {
            let (finished, total) = plan.progress();
            format!("{finished} of {total} steps finished")
        });
        let why: Vec<String> = why.into_iter().chain(progress).collect();
        let message = match news {
            Some(News::Finished { message, .. }) => Some(text::one_paragraph(&text::plain(
                &text::without_links(message),
            ))),
            _ => None,
        };
        // The action already says the next step unless something new comes before it.
        let after = match news {
            Some(News::Cleared { .. }) | None => None,
            _ => next.as_deref(),
        };
        let button_id = |what: &str| SharedString::from(format!("next-{what}-{}", p.slug));
        let open = |label: &'static str, main: bool, cx: &mut Context<Self>| {
            let slug = p.slug.clone();
            let id = button_id("open");
            if main {
                primary(id, label)
            } else {
                button(id, label)
            }
            .on_click(
                cx.listener(move |root, _, window, cx| root.select(Some(slug.clone()), window, cx)),
            )
        };
        let slug = p.slug.clone();
        let mut buttons = div().flex().gap(px(8.0));
        buttons =
            match news {
                _ if p.state != State::Live => buttons
                    .child(primary(button_id("thaw"), "Thaw").on_click(
                        cx.listener(move |root, _, window, cx| root.thaw(&slug, window, cx)),
                    ))
                    .child(open("Look first", false, cx)),
                Some(News::Question { .. }) => {
                    buttons.child(primary(button_id("answer"), "Answer").on_click(cx.listener(
                        move |root, _, window, cx| {
                            root.select(Some(slug.clone()), window, cx);
                            root.open_plan(window, cx);
                        },
                    )))
                }
                Some(News::Cleared { .. }) | None if next.is_some() => {
                    let label = start_label(self.claude_tab(p, cx).is_some());
                    buttons
                        .child(primary(button_id("claude"), label).on_click(cx.listener(
                            move |root, _, window, cx| {
                                root.select(Some(slug.clone()), window, cx);
                                root.start(&slug, window, cx);
                            },
                        )))
                        .child(open("Open", false, cx))
                }
                _ => buttons.child(open("Open", true, cx)),
            };
        let card = div()
            .id(SharedString::from(format!("up-next-{}", p.slug)))
            .p(px(20.0))
            .rounded(px(10.0))
            .bg(themed(CARD))
            .border_1()
            .border_color(themed(CONTROL_BORDER))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(project_dot(p))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(themed(SECONDARY))
                                    .child(p.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(SIZE_PAGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(3)
                            .text_ellipsis()
                            .child(text::action(news, next.as_deref())),
                    )
                    .when(!why.is_empty(), |d| {
                        let color = if news.is_some() { LIVE } else { SECONDARY };
                        d.child(div().text_color(themed(color)).child(why.join(" · ")))
                    }),
            )
            .children(message.map(|m| {
                div()
                    .pl(px(12.0))
                    .border_l_2()
                    .border_color(themed(CLAUDE))
                    .text_color(themed(SECONDARY))
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(m)
            }))
            .children(after.map(|next| {
                div()
                    .flex()
                    .gap(px(10.0))
                    .child(div().text_color(themed(SECONDARY)).child("Next"))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(text::plain(&text::first_sentence(next))),
                    )
            }))
            .child(buttons);
        self.reorderable(card, p, Section::Ready, cx)
    }

    /// A project's row on the home view, which opens the project: its name, then what `middle`
    /// and `end` say of it.
    fn home_row(
        &self,
        p: &Project,
        section: Section,
        middle: impl IntoElement,
        end: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let slug = p.slug.clone();
        let row = div()
            .id(SharedString::from(format!("home-{}", p.slug)))
            .group("home-row")
            .flex()
            .items_center()
            .gap(px(14.0))
            .px(px(16.0))
            .py(px(9.0))
            .cursor_pointer()
            .hover(|s| s.bg(themed(RAISED)))
            .on_click(
                cx.listener(move |root, _, window, cx| root.select(Some(slug.clone()), window, cx)),
            )
            .child(
                div()
                    .w(px(HOME_NAME_WIDTH))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(project_dot(p))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(p.name.clone()),
                    ),
            )
            .child(div().flex_1().min_w(px(0.0)).truncate().child(middle))
            .child(
                div()
                    .flex_none()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .child(end),
            );
        self.reorderable(row, p, section, cx)
    }

    fn ready_row(&self, p: &Project, now: DateTime<Utc>, cx: &mut Context<Self>) -> Stateful<Div> {
        let news = self.snapshot.news.get(&p.slug);
        let next = self.snapshot.next_step(p);
        let action = div().truncate().child(text::action(news, next.as_deref()));
        // A row with news says when, and any other says how far its plan is.
        let end = match (news, self.snapshot.plans.get(&p.slug)) {
            (Some(n), _) => {
                let when = n.at().map(|at| format!(" {}", text::ago(at, now)));
                div()
                    .max_w(px(220.0))
                    .truncate()
                    .text_color(themed(LIVE))
                    .child(n.headline() + &when.unwrap_or_default())
            }
            (None, Some(plan)) => {
                let (finished, total) = plan.progress();
                div().child(format!("{finished} of {total} steps"))
            }
            (None, None) => div(),
        };
        self.home_row(p, Section::Ready, action, end, cx)
    }

    fn needs_step_row(
        &self,
        p: &Project,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let status = div()
            .truncate()
            .text_color(themed(SECONDARY))
            .child(text::status(&self.snapshot, p, now));
        let (catch_up, write, done) = (p.slug.clone(), p.slug.clone(), p.slug.clone());
        // Catch me up is what most rows need, so the rarer two show only on hover.
        let links = div()
            .flex()
            .gap(px(14.0))
            .child(
                link(
                    SharedString::from(format!("home-step-{}", p.slug)),
                    "Write a next step…",
                )
                .invisible()
                .group_hover("home-row", |s| s.visible())
                .on_click(cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    root.change_next(&write, window, cx);
                })),
            )
            .child(
                link(
                    SharedString::from(format!("home-done-{}", p.slug)),
                    "Mark done…",
                )
                .invisible()
                .group_hover("home-row", |s| s.visible())
                .on_click(cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    root.done(&done, window, cx);
                })),
            )
            .child(
                link(
                    SharedString::from(format!("home-catch-up-{}", p.slug)),
                    "Catch me up",
                )
                .on_click(cx.listener(move |root, _, window, cx| {
                    cx.stop_propagation();
                    root.select(Some(catch_up.clone()), window, cx);
                    root.catch_up(&catch_up, window, cx);
                })),
            );
        self.home_row(p, Section::NeedsStep, status, links, cx)
    }

    fn waiting_row(
        &self,
        p: &Project,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // A live project waits on its wait, or else on Claude working in it.
        let wait = p.wait.as_ref().filter(|w| w.is_waiting());
        let on = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_color(themed(SECONDARY))
            .child(icon(
                wait.map_or(icons::CLAUDE_SESSION, |w| icons::wait(&w.condition)),
                14.0,
                WAIT,
            ))
            .child(div().min_w(px(0.0)).truncate().child(
                wait.map_or_else(|| "Claude working".to_string(), |w| w.condition.describe()),
            ));
        let lasted = wait.map(|w| text::lasted(w.set, now)).unwrap_or_default();
        self.home_row(p, Section::Waiting, on, lasted, cx)
    }

    /// Frozen projects with nothing to do, folded to one line until you open it.
    fn home_frozen(&self, frozen: &[&Project], now: DateTime<Utc>, cx: &mut Context<Self>) -> Div {
        let open = self.home_frozen_open;
        let (name, color) = icons::section(Section::Frozen);
        let toggle = div()
            .id("home-frozen-toggle")
            .flex()
            .items_center()
            .gap(px(8.0))
            .cursor_pointer()
            .on_click(cx.listener(|root, _, _, cx| {
                root.home_frozen_open = !root.home_frozen_open;
                cx.notify();
            }))
            .child(disclosure(open))
            .child(icon_heading(name, color, Section::Frozen.label()))
            .child(count_badge(frozen.len()));
        if !open {
            return div().child(toggle);
        }
        let rows = frozen
            .iter()
            .map(|p| {
                let status = div()
                    .truncate()
                    .text_color(themed(SECONDARY))
                    .child(text::status(&self.snapshot, p, now));
                self.home_row(p, Section::Frozen, status, div(), cx)
            })
            .collect();
        home_section_list(toggle, rows)
    }

    /// Waits that have lasted long enough that nothing may ever end them, each with a way to
    /// say it still stands or to clear it.
    fn home_stale(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> Div {
        let mut rows = Vec::new();
        for (i, (slug, wait)) in self.snapshot.stale.iter().enumerate() {
            let Some(p) = self.snapshot.project(slug) else {
                continue;
            };
            let what = match &wait.step {
                Some(step) => format!("{} · holds up {step}", wait.condition.describe()),
                None => wait.condition.describe(),
            };
            let lasted = wait.since.map(|t| text::lasted(t, now)).unwrap_or_default();
            let (open, keep, clear) = (slug.clone(), slug.clone(), slug.clone());
            let plan = self.snapshot.plans.get(slug).map(|plan| plan.slug.clone());
            let step = wait.step.clone();
            let links = div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(
                    link(
                        ElementId::NamedInteger("home-stale-keep".into(), i as u64),
                        "Still waiting",
                    )
                    .invisible()
                    .group_hover("home-row", |s| s.visible())
                    .tooltip(|window, cx| {
                        Tooltip::new("Keep the project's waits and ask again in a week")
                            .build(window, cx)
                    })
                    .on_click(cx.listener(move |root, _, _, cx| {
                        cx.stop_propagation();
                        let slug = keep.clone();
                        root.run_op("keep the wait", cx, move |_| ops::keep_waiting(&slug));
                    })),
                )
                .child(
                    link(
                        ElementId::NamedInteger("home-stale-clear".into(), i as u64),
                        "Clear",
                    )
                    .invisible()
                    .group_hover("home-row", |s| s.visible())
                    .on_click(cx.listener(move |root, _, _, cx| {
                        cx.stop_propagation();
                        match (&plan, &step) {
                            (Some(plan), Some(step)) => {
                                root.clear_step_wait(&clear, plan, step, cx)
                            }
                            _ => root.clear_wait(&clear, cx),
                        }
                    })),
                )
                .child(div().child(lasted));
            rows.push(
                div()
                    .id(ElementId::NamedInteger("home-stale".into(), i as u64))
                    .group("home-row")
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .px(px(16.0))
                    .py(px(9.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(themed(RAISED)))
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.select(Some(open.clone()), window, cx)
                    }))
                    .child(
                        div()
                            .w(px(HOME_NAME_WIDTH))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(project_dot(p))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(p.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_color(themed(SECONDARY))
                            .child(icon(icons::wait(&wait.condition), 14.0, WAIT))
                            .child(div().min_w(px(0.0)).truncate().child(what)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(SIZE_SM))
                            .text_color(themed(MUTED))
                            .child(links),
                    ),
            );
        }
        let heading = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(icon_heading(icons::STALE, WAIT, "Check on these"))
            .child(count_badge(rows.len()))
            .child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .child(format!("waiting {} days or more", ops::STALE_AFTER_DAYS)),
            );
        home_section_list(heading, rows)
    }

    /// Adds an unfiled item to the project ctx suggests for it, and stays on the home view.
    fn file_suggested(&mut self, filed: Vec<(String, ItemRef)>, cx: &mut Context<Self>) {
        let names: BTreeSet<String> = filed
            .iter()
            .filter_map(|(slug, _)| self.snapshot.project(slug).map(|p| p.name.clone()))
            .collect();
        let what = match filed.as_slice() {
            [(_, item)] => item.describe(),
            many => format!("{} items", many.len()),
        };
        let to = match names.len() {
            1 => names.into_iter().next().unwrap_or_default(),
            n => format!("{n} projects"),
        };
        let task = cx.background_spawn(async move { ops::add_items(filed) });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let note = match task.await {
                Ok(_) => format!("Added {what} to {to}."),
                Err(e) => format!("Could not add {what}: {e:#}"),
            };
            let _ = this.update(cx, |root, cx| root.toast(note, cx));
        })
        .detach();
    }

    /// Your items that no project holds, folded to one line until you open it.
    fn home_unfiled(&self, now: DateTime<Utc>, cx: &mut Context<Self>) -> Div {
        let unfiled = &self.snapshot.unfiled;
        let open = self.home_unfiled_open;
        let section = div().flex().flex_col().gap(px(10.0)).child(
            div()
                .id("home-unfiled-toggle")
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .on_click(cx.listener(|root, _, _, cx| {
                    root.home_unfiled_open = !root.home_unfiled_open;
                    cx.notify();
                }))
                .child(disclosure(open))
                .child(icon_heading(icons::UNFILED, MUTED, "Unfiled"))
                .child(count_badge(unfiled.len())),
        );
        if !open {
            return section;
        }
        // The items ctx can place, each with the project it points at.
        let placed: Vec<(String, ItemRef)> = unfiled
            .iter()
            .filter_map(|item| {
                let slug = self.snapshot.suggested.get(&item.key())?;
                Some((slug.clone(), item.clone()))
            })
            .collect();
        let section = section.when(placed.len() > 1, |s| {
            let all = placed.clone();
            s.child(
                div().flex().child(
                    button(
                        "home-file-all",
                        format!("Add the {} with a suggested project", placed.len()),
                    )
                    .text_size(px(SIZE_SM))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.file_suggested(all.clone(), cx);
                    })),
                ),
            )
        });
        let mut rows = div()
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(themed(BORDER))
            .overflow_hidden();
        for (i, item) in unfiled.iter().enumerate() {
            let state = self.snapshot.state(item);
            let title = text::item_title(item, state.map(|s| s.title.as_str()), item.label());
            let (status, tone) = self.item_status(item);
            let commented = state.and_then(|s| text::last_comment(s, now));
            let url = state.and_then(|s| s.url.clone()).filter(|u| !u.is_empty());
            let filed = (*item).clone();
            let suggested = self
                .snapshot
                .suggested
                .get(&item.key())
                .and_then(|slug| self.snapshot.project(slug))
                .map(|p| (p.slug.clone(), p.name.clone()));
            let add = match suggested {
                Some((slug, name)) => {
                    let (item, other) = (filed.clone(), filed.clone());
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            link(
                                SharedString::from(format!("home-file-other-{}", item.key())),
                                "Other…",
                            )
                            .text_size(px(SIZE_SM))
                            .on_click(cx.listener(
                                move |root, _, window, cx| {
                                    cx.stop_propagation();
                                    root.file_item(other.clone(), window, cx);
                                },
                            )),
                        )
                        .child(
                            button(
                                SharedString::from(format!("home-file-{}", item.key())),
                                format!("Add to {}", text::shortened(&name, FILE_NAME_CHARS)),
                            )
                            .text_size(px(SIZE_SM))
                            .tooltip(move |window, cx| {
                                Tooltip::new(format!("Add to {name}")).build(window, cx)
                            })
                            .on_click(cx.listener(
                                move |root, _, _, cx| {
                                    cx.stop_propagation();
                                    root.file_suggested(vec![(slug.clone(), item.clone())], cx);
                                },
                            )),
                        )
                }
                None => div().child(
                    button(
                        SharedString::from(format!("home-file-{}", item.key())),
                        "Add to project…",
                    )
                    .text_size(px(SIZE_SM))
                    .on_click(cx.listener(move |root, _, window, cx| {
                        cx.stop_propagation();
                        root.file_item(filed.clone(), window, cx);
                    })),
                ),
            };
            rows = rows.child(
                div()
                    .id(SharedString::from(format!("home-unfiled-{}", item.key())))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(16.0))
                    .py(px(12.0))
                    .bg(themed(CARD))
                    .when(i > 0, |d| d.border_t_1().border_color(themed(BORDER)))
                    .when_some(url, |d, url| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(themed(RAISED)))
                            .on_click(cx.listener(move |root, _, _, cx| root.open_on_web(&url, cx)))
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
                                    .text_color(themed(SECONDARY))
                                    .child(c)
                            })),
                    )
                    .child(pill(status, chip(tone)))
                    .child(add),
            );
        }
        section.child(rows)
    }

    /// Sets the panel's width so its right edge sits at `x`.
    fn resize_panel(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let width = f32::from(x)
            .clamp(PANEL_MIN_WIDTH, most_panel_width(window))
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
        // The badge says whether the project needs you, as its section on the home view does.
        // Whether its terminals run is the Freeze or Thaw button's to say.
        let (standing, tone) = match self.snapshot.section_of(p) {
            Some(Section::Ready) => (Section::Ready.label(), Tone::Good),
            Some(Section::NeedsStep) => (Section::NeedsStep.label(), Tone::Busy),
            Some(Section::Waiting) => (Section::Waiting.label(), Tone::Warn),
            Some(Section::Frozen) if p.waiting() => ("Frozen, waiting", Tone::Muted),
            Some(Section::Frozen) => (Section::Frozen.label(), Tone::Muted),
            None => (Group::Done.label(), Tone::Muted),
        };
        let header = div()
            .px(px(18.0))
            .pt(px(16.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(themed(BORDER))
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
            .child(pill(standing, chip(tone)));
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
            .bg(themed(SURFACE))
            .border_r_1()
            .border_color(themed(BORDER))
            .child(edge)
            .child(header)
            .child(self.actions(p, cx))
            .child(body)
    }

    /// The changes to one item or plan: its label and title, then a line for each change,
    /// marked by its tone. A long group shows its first few changes until it is opened.
    fn change_group(
        &self,
        label: &str,
        changes: &[&ctx_core::changes::Change],
        cx: &mut Context<Self>,
    ) -> Div {
        let title = changes.iter().find_map(|c| c.title.clone());
        let mut group = div().flex().flex_col().gap(px(3.0)).child(
            div()
                .flex()
                .gap(px(8.0))
                .min_w(px(0.0))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(themed(TEXT))
                        .child(label.to_string()),
                )
                .when_some(title, |row, title| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_color(themed(SECONDARY))
                            .child(title),
                    )
                }),
        );
        let open = self.since_groups_open.contains(label);
        let fold = changes.len() > SINCE_CHANGES_SHOWN + 1;
        let shown = if fold && !open {
            SINCE_CHANGES_SHOWN
        } else {
            changes.len()
        };
        for c in &changes[..shown] {
            group = group.child(change_line(c));
        }
        if fold {
            let key = label.to_string();
            group = group.child(
                div()
                    .id(SharedString::from(format!("since-group-{label}")))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pl(px(2.0))
                    .text_size(px(SIZE_SM))
                    .text_color(themed(MUTED))
                    .cursor_pointer()
                    .hover(|s| s.text_color(themed(TEXT)))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        if !root.since_groups_open.remove(&key) {
                            root.since_groups_open.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .child(disclosure(open))
                    .child(match (open, changes.len() - SINCE_CHANGES_SHOWN) {
                        (true, _) => "Show less".to_string(),
                        (false, n) => format!("{n} more"),
                    }),
            );
        }
        group
    }

    /// An item in the panel: its label and title and its state. A PR or MR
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
        // The second line holds only what the user may act on. When the item was added is in
        // its tooltip.
        let mut meta = Vec::new();
        // A file's name is its title, so the folder tells two files apart.
        if let ItemRef::File { path } = item
            && let Some(dir) = path.parent()
        {
            meta.push(ctx_core::paths::tilde(dir));
        }
        let replies = state.map_or(0, |s| s.replies_due);
        if replies > 0 {
            meta.insert(0, format!("{replies} to reply to"));
        }
        let conflicts = state.is_some_and(|s| s.conflicts);
        let added = format!("Added {}", text::ago(entry.added, now));
        let watchable = item.is_remote();
        let waited_on = p
            .wait
            .as_ref()
            .filter(|w| w.is_waiting())
            .is_some_and(|w| w.condition.watches(&item.key()));
        let wait = watchable.then(|| {
            let (slug, watched) = (p.slug.clone(), item.clone());
            small_button(
                SharedString::from(format!("item-wait-{}", item.key())),
                if waited_on { "Waiting…" } else { "Wait…" },
            )
            .py(px(0.0))
            // Shown on hover over the state chip, so it takes no room from the title.
            .when(!waited_on, |b| {
                b.absolute()
                    .top(px(8.0))
                    .right(px(10.0))
                    .bg(themed(SURFACE))
                    .invisible()
                    .group_hover("item-row", |s| s.visible())
            })
            .on_click(cx.listener(move |root, _, window, cx| {
                cx.stop_propagation();
                root.wait_on_item(&slug, &watched, window, cx);
            }))
        });
        self.item_base(item, cx)
            .group("item-row")
            .relative()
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
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(self.remove_item_button(&p.slug, item, cx))
                            .when(conflicts, |d| d.child(pill("Conflicts", chip(Tone::Bad))))
                            .child(pill(status, chip(tone)))
                            .children(wait),
                    ),
            )
            .when(!meta.is_empty(), |row| {
                row.child(
                    div()
                        .pl(px(22.0))
                        .text_size(px(SIZE_SM))
                        .text_color(themed(if replies > 0 { WAIT } else { SECONDARY }))
                        .child(meta.join(" · ")),
                )
            })
            .tooltip(move |window, cx| Tooltip::new(added.clone()).build(window, cx))
    }

    /// A chip for each kind of item the project holds, which lists only items of that kind, and
    /// one for every kind. A chosen kind's chip clears the choice when clicked again.
    fn item_kind_filter(
        &self,
        kinds: &[(&'static str, usize)],
        chosen: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let total: usize = kinds.iter().map(|(_, n)| n).sum();
        let options = std::iter::once((None, format!("All {total}"))).chain(
            kinds
                .iter()
                .map(|&(k, n)| (Some(k), text::kind_count(k, n))),
        );
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .px(px(10.0))
            .pb(px(4.0));
        for (i, (kind, label)) in options.enumerate() {
            let on = kind == chosen;
            row = row.child(
                div()
                    .id(("item-kind", i))
                    .px(px(8.0))
                    .py(px(1.0))
                    .rounded(px(10.0))
                    .border_1()
                    .text_size(px(SIZE_XS))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .map(|d| {
                        if on {
                            d.border_color(themed(ACCENT))
                                .bg(themed(SELECTED))
                                .text_color(themed(TEXT))
                        } else {
                            d.border_color(themed(CONTROL_BORDER))
                                .text_color(themed(SECONDARY))
                                .hover(|s| s.bg(themed(RAISED)).text_color(themed(TEXT)))
                        }
                    })
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.item_kind = if on { None } else { kind };
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        row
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
        p: &Project,
        entry: &ctx_core::store::Entry,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let item = &entry.item;
        let state = self.snapshot.state(item);
        let title = text::item_title(item, state.map(|s| s.title.as_str()), panel_name(item));
        self.item_base(item, cx)
            .group("item-row")
            .items_center()
            .gap(px(8.0))
            .py(px(4.0))
            .text_size(px(SIZE_SM))
            .text_color(themed(SECONDARY))
            .child(icon(icons::item(item), 12.0, MUTED))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(title))
            .child(self.remove_item_button(&p.slug, item, cx))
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
                d.cursor_pointer().hover(|s| s.bg(themed(RAISED)))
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

    /// The project's Claude sessions that run now, each with the app's tab it runs in, if any.
    fn running_sessions(
        &self,
        p: &Project,
        cx: &App,
    ) -> Vec<(&ClaudeSession, &LiveSession, Option<String>)> {
        let workspace = self.workspaces.get(&p.slug);
        self.snapshot
            .claude
            .get(&p.slug)
            .into_iter()
            .flatten()
            .map(|(session, live)| {
                let tab = session
                    .terminal
                    .clone()
                    .or_else(|| live.terminal.clone())
                    .filter(|t| workspace.is_some_and(|ws| ws.read(cx).has_terminal(t)));
                (session, live, tab)
            })
            .collect()
    }

    /// The tab of the Claude session started last in the project, of those that run now.
    fn claude_tab(&self, p: &Project, cx: &App) -> Option<String> {
        self.running_sessions(p, cx)
            .into_iter()
            .filter_map(|(session, _, tab)| Some((session.started, tab?)))
            .max_by_key(|(started, _)| *started)
            .map(|(_, tab)| tab)
    }

    /// What Claude last said when it finished, while that is still new: the home view sends the
    /// user here to see it.
    fn claude_said(&self, p: &Project, now: DateTime<Utc>) -> Option<Div> {
        let Some(News::Finished { message, at }) = self.snapshot.news.get(&p.slug) else {
            return None;
        };
        let said = text::one_paragraph(&text::plain(&text::without_links(message)));
        Some(
            section(&format!("Claude finished {}", text::ago(*at, now))).child(
                div()
                    .pl(px(12.0))
                    .border_l_2()
                    .border_color(themed(CLAUDE))
                    .text_color(themed(SECONDARY))
                    .child(said),
            ),
        )
    }

    /// What to do in the project now: one step, what holds it up, and the two ways to go on.
    /// Someone who knows what to do starts it, and someone who does not asks to be caught up.
    fn next_block(&self, p: &Project, now: DateTime<Utc>, cx: &mut Context<Self>) -> Div {
        let plan = self.snapshot.plans.get(&p.slug);
        let next = self.snapshot.next_step(p);
        let doing = plan
            .and_then(Plan::current)
            .is_some_and(|s| s.status == StepStatus::Doing);
        let title = if doing { "Now" } else { "Next" };
        let mut block = match plan {
            Some(plan) => {
                let (finished, total) = plan.progress();
                let progress = link("plan-open", format!("Plan: {finished} of {total} done"))
                    .tooltip(|window, cx| Tooltip::new("Open the plan").build(window, cx))
                    .on_click(cx.listener(|root, _, window, cx| root.open_plan(window, cx)));
                section_with(title, progress)
            }
            None => section(title),
        };
        let (what, color) = match (&next, plan) {
            (Some(next), _) => (text::first_sentence(next), TEXT),
            (None, Some(_)) => ("Nothing to do until a wait ends.".to_string(), SECONDARY),
            (None, None) => ("No next step yet.".to_string(), SECONDARY),
        };
        let change = {
            let s = p.slug.clone();
            let label = if next.is_some() || plan.is_some() {
                "Change…"
            } else {
                "Write one…"
            };
            link("next-change", label)
                .pt(px(4.0))
                .on_click(cx.listener(move |root, _, window, cx| root.change_next(&s, window, cx)))
        };
        block = block.child(
            div()
                .flex()
                .items_start()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(SIZE_TITLE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(themed(color))
                        .line_clamp(2)
                        .text_ellipsis()
                        .child(what),
                )
                .child(change),
        );
        if let Some(then) = plan
            .filter(|_| doing)
            .and_then(|plan| plan.upcoming().find(|s| plan.is_ready(s)))
        {
            block = block.child(
                div()
                    .truncate()
                    .text_color(themed(SECONDARY))
                    .child(format!("Then: {}", then.title)),
            );
        }
        // Claude can only start work in a live project's workspace.
        let live = p.state == State::Live;
        let mut buttons = div().flex().gap(px(8.0)).pt(px(4.0));
        let starts = live && next.is_some();
        if starts {
            let s = p.slug.clone();
            let label = start_label(self.claude_tab(p, cx).is_some());
            // A project that waits has nothing pressing to start.
            let start = if p.waiting() {
                button("next-start", label)
            } else {
                primary("next-start", label)
            };
            buttons = buttons.child(
                start.on_click(cx.listener(move |root, _, window, cx| root.start(&s, window, cx))),
            );
        }
        let s = p.slug.clone();
        let catch_up = if starts || !live {
            button("next-catch-up", "Catch me up")
        } else {
            primary("next-catch-up", "Catch me up")
        };
        buttons = buttons.child(
            catch_up
                .tooltip(|window, cx| {
                    Tooltip::new("Claude says where you are and what to do next  ⌘⇧C")
                        .build(window, cx)
                })
                .on_click(cx.listener(move |root, _, window, cx| root.catch_up(&s, window, cx))),
        );
        if plan.is_some() {
            buttons = buttons.child(
                button("next-view-plan", "View plan")
                    .on_click(cx.listener(|root, _, window, cx| root.open_plan(window, cx))),
            );
        }
        block.child(buttons).children(self.waits(p, plan, now, cx))
    }

    /// What holds the project up: what it waits on and the questions Claude left.
    fn waits(
        &self,
        p: &Project,
        plan: Option<&Plan>,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut lines = Vec::new();
        for (step, on, since) in plan.into_iter().flat_map(Plan::blocked) {
            let plan = plan.map(|p| p.slug.clone()).unwrap_or_default();
            let when = since
                .map(|t| format!(" for {}", text::lasted(t, now)))
                .unwrap_or_default();
            let (s, id) = (p.slug.clone(), step.id.clone());
            let clear = link(SharedString::from(format!("clear-wait-{id}")), "Clear").on_click(
                cx.listener(move |root, _, _, cx| root.clear_step_wait(&s, &plan, &id, cx)),
            );
            let what = format!("{} · holds up {}{when}", on.describe(), step.id);
            lines.push(
                colored_field("Waiting on", &what, WAIT)
                    .child(clear)
                    .into_any_element(),
            );
        }
        if let Some(w) = p.wait.as_ref().filter(|w| plan.is_none() && w.is_waiting()) {
            let s = p.slug.clone();
            let clear = link("clear-wait", "Clear")
                .on_click(cx.listener(move |root, _, _, cx| root.clear_wait(&s, cx)));
            lines.push(
                colored_field("Waiting on", &w.condition.describe(), WAIT)
                    .child(clear)
                    .into_any_element(),
            );
        }
        let open = plan.map_or(0, |plan| plan.open_questions().count());
        if open > 0 {
            let text = match open {
                1 => "1 for you".to_string(),
                n => format!("{n} for you"),
            };
            let answer = link("plan-answer", "Answer")
                .on_click(cx.listener(|root, _, window, cx| root.open_plan(window, cx)));
            lines.push(
                colored_field("Questions", &text, WAIT)
                    .child(answer)
                    .into_any_element(),
            );
        }
        lines
    }

    /// What was written down the last time the user worked on the project, folded away: it is
    /// background, and often older than the next step.
    fn last_time(&self, p: &Project, cx: &mut Context<Self>) -> Option<Div> {
        let plan = self.snapshot.plans.get(&p.slug);
        let mut fields = Vec::new();
        match plan {
            Some(plan) => {
                let left = p.left_off.as_ref()?;
                fields.push(field("Left off", &left.text).into_any_element());
                if let Some(stale) = ctx_core::planning::left_off_stale(left, plan) {
                    fields.push(
                        muted_field("", &format!("Out of date: {stale}.")).into_any_element(),
                    );
                }
            }
            None => {
                let (doing, next) = (p.written_doing(), p.written_next());
                if !doing.trim().is_empty() {
                    fields.push(field("Doing", &doing).into_any_element());
                }
                // A short next step is all above already.
                if text::first_sentence(&next) != next.trim().trim_end_matches('.') {
                    fields.push(field("Next", &next).into_any_element());
                }
            }
        }
        if fields.is_empty() {
            return None;
        }
        let s = p.slug.clone();
        let edit = link("handoff-edit", "Edit")
            .on_click(cx.listener(move |root, _, window, cx| root.edit_handoff(&s, window, cx)));
        let title = div()
            .id("last-time")
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .on_click(cx.listener(|root, _, _, cx| {
                root.notes_open = !root.notes_open;
                cx.notify();
            }))
            .child(disclosure(self.notes_open))
            .child(heading("Notes from last time"));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(title)
            .child(edit);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(header)
                .when(self.notes_open, |d| d.children(fields)),
        )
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

        if let Some(said) = self.claude_said(p, now) {
            body = body.child(said);
        }
        body = body.child(self.next_block(p, now, cx));
        if let Some(notes) = self.last_time(p, cx) {
            body = body.child(notes);
        }

        // Since you left.
        if let Some(since) = self
            .snapshot
            .since
            .get(&p.slug)
            .filter(|s| !s.changes.is_empty())
        {
            let groups = ctx_core::changes::by_label(&since.changes);
            let fold = groups.len() > SINCE_GROUPS_SHOWN + 1;
            let shown = if fold && !self.since_open {
                SINCE_GROUPS_SHOWN
            } else {
                groups.len()
            };
            let mut card = div()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(themed(RAISED))
                .flex()
                .flex_col()
                .gap(px(10.0));
            for (label, changes) in &groups[..shown] {
                card = card.child(self.change_group(label, changes, cx));
            }
            if fold {
                let hidden = &groups[SINCE_GROUPS_SHOWN..];
                let count: usize = hidden.iter().map(|(_, cs)| cs.len()).sum();
                card = card.child(
                    div()
                        .id("since-more")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(SIZE_SM))
                        .text_color(themed(SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.text_color(themed(TEXT)))
                        .on_click(cx.listener(|root, _, _, cx| {
                            root.since_open = !root.since_open;
                            cx.notify();
                        }))
                        .child(disclosure(self.since_open))
                        .child(match (self.since_open, count) {
                            (true, _) => "Show less".to_string(),
                            (false, 1) => "1 more change".to_string(),
                            (false, n) => format!("{n} more changes"),
                        })
                        .when(!self.since_open, |row| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(themed(MUTED))
                                    .child(
                                        hidden
                                            .iter()
                                            .map(|(label, _)| *label)
                                            .collect::<Vec<_>>()
                                            .join(", "),
                                    ),
                            )
                        }),
                );
            }
            body = body.child(
                section_with("Since you left", count_badge(since.changes.len())).child(card),
            );
        }

        // Items. The heading shows with no items too, so there is always a way to add one.
        {
            let slug = p.slug.clone();
            let add = link("items-add", "+ Add")
                .tooltip(|window, cx| Tooltip::new("Add an item  ⌘⇧A").build(window, cx))
                .on_click(
                    cx.listener(move |root, _, window, cx| root.add_to_project(&slug, window, cx)),
                );
            let folded = self.items_folded && !p.items.is_empty();
            let title = div()
                .id("items-fold")
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(!p.items.is_empty(), |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(|root, _, _, cx| {
                            root.items_folded = !root.items_folded;
                            cx.notify();
                        }))
                        .child(disclosure(!folded))
                })
                .child(heading("Items"))
                .when(!p.items.is_empty(), |d| d.child(count_badge(p.items.len())));
            let mut items = div().flex().flex_col().gap(px(2.0)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(title)
                    .child(add),
            );
            if p.items.is_empty() {
                items = items.child(
                    div()
                        .px(px(10.0))
                        .text_size(px(SIZE_SM))
                        .text_color(themed(MUTED))
                        .child("No items yet. Add a PR, MR, work item, branch or URL."),
                );
            }
            let kinds = text::item_kinds(p.refs());
            let kind = self.item_kind.filter(|k| kinds.iter().any(|(c, _)| c == k));
            if !folded && kinds.len() > 1 {
                items = items.child(self.item_kind_filter(&kinds, kind, cx));
            }
            let closed =
                |e: &&ctx_core::store::Entry| self.snapshot.state(&e.item).is_some_and(|s| !s.open);
            let (finished, open): (Vec<_>, Vec<_>) = p
                .items
                .iter()
                .filter(|_| !folded)
                .filter(|e| kind.is_none_or(|k| e.item.kind_label() == k))
                .partition(closed);
            // With nothing open, the finished items are all there is, so they show unfolded.
            let fold = !open.is_empty() && !finished.is_empty();
            let more = open.len().saturating_sub(ITEMS_SHOWN);
            // One hidden item is not worth a row that says so.
            let shown = if more > 1 && !self.all_items_open {
                ITEMS_SHOWN
            } else {
                open.len()
            };
            for entry in &open[..shown] {
                items = items.child(self.item_row(p, entry, now, cx));
            }
            if more > 1 {
                items = items.child(
                    div()
                        .id("more-items")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .text_size(px(SIZE_SM))
                        .text_color(themed(SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.bg(themed(RAISED)).text_color(themed(TEXT)))
                        .on_click(cx.listener(|root, _, _, cx| {
                            root.all_items_open = !root.all_items_open;
                            cx.notify();
                        }))
                        .child(disclosure(self.all_items_open))
                        .child(if self.all_items_open {
                            "Show fewer".to_string()
                        } else {
                            format!("{more} more open items")
                        }),
                );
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
                        .text_color(themed(SECONDARY))
                        .cursor_pointer()
                        .hover(|s| s.bg(themed(RAISED)).text_color(themed(TEXT)))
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
                                .text_color(themed(MUTED))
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
                    items = items.child(self.closed_item_row(p, entry, cx));
                }
            }
            body = body.child(items);
        }

        // Claude sessions: those running now, then those set aside to resume. A session listed
        // is one a tab shows or one `claude --resume` can open; any other would do nothing.
        let resumable = |s: &ClaudeSession| self.snapshot.resumable.contains(&s.id);
        let running: Vec<_> = self
            .running_sessions(p, cx)
            .into_iter()
            .filter(|(session, _, tab)| tab.is_some() || resumable(session))
            .collect();
        let is_running = |s: &ClaudeSession| {
            self.snapshot
                .claude
                .get(&p.slug)
                .is_some_and(|r| r.iter().any(|(r, _)| r.id == s.id))
        };
        let frozen: Vec<_> = p
            .claude_sessions
            .iter()
            .filter(|s| s.frozen.is_some() && !is_running(s) && resumable(s))
            .collect();
        // Sessions that ended without being frozen, such as when the app quit, newest first and
        // only from the last week, so they can still be resumed.
        let mut ended: Vec<_> = p
            .claude_sessions
            .iter()
            .filter(|s| s.frozen.is_none() && !is_running(s) && resumable(s))
            .filter(|s| now.signed_duration_since(s.started).num_days() < 7)
            .collect();
        ended.sort_by(|a, b| b.started.cmp(&a.started));
        // Those the list leaves out count too, as they are no less out of use.
        let deletable: Vec<_> = p
            .claude_sessions
            .iter()
            .filter(|s| s.frozen.is_none() && !is_running(s) && resumable(s))
            .cloned()
            .collect();
        ended.truncate(3);
        if !running.is_empty() || !frozen.is_empty() || !ended.is_empty() {
            let mut sessions = match deletable.len() {
                0 | 1 => section("Claude sessions"),
                _ => section_with(
                    "Claude sessions",
                    link("sessions-delete", "Delete ended…").on_click(cx.listener(
                        move |root, _, window, cx| {
                            root.confirm_delete_sessions(deletable.clone(), window, cx)
                        },
                    )),
                ),
            }
            .gap(px(2.0));
            for (session, live, tab) in running {
                let (state, color) = match live.status {
                    Status::Idle => ("waiting for you", SECONDARY),
                    _ => ("working", LIVE),
                };
                let started = text::ago(session.started, now);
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
                )
                .child(self.delete_session_button(session, cx));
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
                )
                .child(self.delete_session_button(session, cx));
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
                        .hover(|s| s.bg(themed(RAISED)))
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
                                .text_color(themed(SECONDARY))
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

        let slug = p.slug.clone();
        let show = link("show-files", "Show in Finder")
            .on_click(cx.listener(move |root, _, _, cx| root.show_files(&slug, cx)));
        let dir = ctx_core::paths::tilde(&ctx_core::store::project_dir(&p.slug));
        body.child(
            section_with("Project data", show).child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(SECONDARY))
                    .child(dir),
            ),
        )
    }

    /// What a Claude session is called in the panel: the name Claude showed for it, the title
    /// from its transcript, or the start of its ID.
    fn session_name(&self, session: &ClaudeSession) -> String {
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
                    .border_color(themed(CONTROL_BORDER))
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
            (Some(p), Some(tab)) => format!("{} — {tab}", p.name),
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
                let width = self.panel_width.min(most_panel_width(window));
                self.panel(p, width, now, cx).into_any_element()
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_size(px(SIZE_BODY))
            .line_height(relative(1.45))
            .text_color(themed(TEXT))
            .bg(themed(BACKGROUND))
            .track_focus(&self.focus)
            .relative()
            .on_action(cx.listener(|root, _: &TogglePanel, _, cx| root.toggle_panel(cx)))
            .on_action(cx.listener(|root, _: &WaitOnTab, window, cx| {
                if let Some(slug) = root.selected.clone() {
                    root.wait_on_tab(&slug, window, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &GoHome, window, cx| {
                if root.dialog.is_none() && root.selected.is_some() {
                    root.select(None, window, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &Settings, window, cx| {
                if root.dialog.is_none() {
                    root.settings(window, cx);
                }
            }))
            .on_action(cx.listener(|root, _: &NewProject, window, cx| root.new_project(window, cx)))
            .on_action(cx.listener(|root, _: &AddItem, window, cx| {
                if let Some(slug) = root.selected.clone() {
                    root.add_to_project(&slug, window, cx);
                }
            }))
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

/// Puts the app in the light or dark colors that the settings and the system ask for.
fn show_appearance(window: &mut Window, cx: &mut App) {
    let app = ctx_core::config::read().map(|c| c.app).unwrap_or_default();
    let light = is_light(app.appearance, window.appearance());
    set_light(light, app.terminals);
    // Rendered Markdown and text inputs take their colors from the component theme.
    let mode = if light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    Theme::change(mode, Some(window), cx);
    cx.refresh_windows();
}

/// Whether the item has review threads the review tab can show: a PR or an MR.
fn reviewable(item: &ctx_core::item::ItemRef) -> bool {
    item.is_review()
}

/// A button in the title bar that shows or hides part of the window, highlighted while it shows.
/// Its mouse down must stop there, so it does not start moving the window.
/// A warning on the home view, with a link that hides it.
fn warning(title: &'static str, text: String, hide: impl IntoElement) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.0))
        .px(px(16.0))
        .py(px(12.0))
        .rounded(px(10.0))
        .bg(themed(chip(Tone::Warn).0))
        .child(icon(IconName::TriangleAlert, 16.0, WAIT))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_color(themed(SECONDARY)).child(text)),
        )
        .child(hide)
}

/// A project's dot: filled while it is live, and a ring while it is frozen. Hovering says which.
fn project_dot(project: &Project) -> Stateful<Div> {
    let group = Group::of(project);
    let shape = match group {
        Group::Live => dot(LIVE),
        Group::Ready => ring(ACCENT),
        Group::Waiting => ring(WAIT),
        Group::Done => ring(MUTED),
    };
    // A larger target than the dot itself, so the tooltip is easy to reach.
    div()
        .id(SharedString::from(format!("dot-{}", project.slug)))
        .flex_none()
        .size(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(shape)
        .tooltip(move |window, cx| Tooltip::new(text::dot_tip(group)).build(window, cx))
}

/// Shows `text` as a notification of the system, for a message that arrives while the window
/// is in the background. Does nothing where ctx has no way to post one.
fn notify_system(text: &str) {
    let body = text.strip_prefix("ctx · ").unwrap_or(text);
    if cfg!(target_os = "macos") {
        // The text is passed as an argument, so nothing in it is read as script.
        let _ = std::process::Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 1 of argv) with title \"ctx\"",
                "-e",
                "end run",
                "--",
                body,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// What the home view says when no project is ready.
fn nothing_ready(needs_step: usize, waiting: usize) -> Div {
    let hint = match (needs_step, waiting) {
        (0, 0) => "Press ⌘N to make a project.",
        (0, _) => "Every project waits on something.",
        _ => "Give a project below its next step.",
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(SIZE_PAGE))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Nothing is ready"),
        )
        .child(div().text_color(themed(SECONDARY)).child(hint))
}

/// A section of the home view: its heading, then its rows in one bordered list.
fn home_section(section: Section, label: &'static str, rows: Vec<Stateful<Div>>) -> Div {
    let (name, color) = icons::section(section);
    let heading = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(icon_heading(name, color, label))
        .child(count_badge(rows.len()));
    home_section_list(heading, rows)
}

/// A heading, then rows in one bordered list.
fn home_section_list(heading: impl IntoElement, rows: Vec<Stateful<Div>>) -> Div {
    let mut list = div()
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .border_1()
        .border_color(themed(BORDER))
        .bg(themed(CARD))
        .overflow_hidden();
    for (i, row) in rows.into_iter().enumerate() {
        list = list.child(row.when(i > 0, |d| d.border_t_1().border_color(themed(BORDER))));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(heading)
        .child(list)
}

fn header_toggle(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    small_button(id, label).when(on, |d| d.bg(themed(SELECTED)).text_color(themed(TEXT)))
}

/// How many items or plans "since you left" lists before folding the rest.
const SINCE_GROUPS_SHOWN: usize = 4;
/// How many open items the panel lists before it folds the rest.
const ITEMS_SHOWN: usize = 8;
/// How many changes a "since you left" group lists before folding the rest.
const SINCE_CHANGES_SHOWN: usize = 3;

fn change_line(c: &ctx_core::changes::Change) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(8.0))
        .pl(px(2.0))
        .child(div().pt(px(6.0)).child(dot(chip(c.tone).1)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(SIZE_SM))
                .text_color(themed(SECONDARY))
                .text_ellipsis()
                .line_clamp(2)
                .child(c.text.clone()),
        )
}

/// What the button that takes up the next step says.
fn start_label(running: bool) -> &'static str {
    if running {
        "Go to Claude"
    } else {
        "Start in Claude"
    }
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

fn field(label: &str, value: &str) -> Div {
    div()
        .flex()
        .gap(px(10.0))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_none()
                .text_color(themed(SECONDARY))
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w(px(0.0)).child(text::plain(value)))
}

/// A field whose value is a remark rather than content, in a quieter color.
fn muted_field(label: &str, value: &str) -> impl IntoElement + use<> {
    colored_field(label, value, SECONDARY)
}

fn colored_field(label: &str, value: &str, color: Color) -> Div {
    div()
        .flex()
        .gap(px(10.0))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_none()
                .text_color(themed(SECONDARY))
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_color(themed(color))
                .child(value.to_string()),
        )
}

/// A Claude session in the panel: its name, its state, and what clicking it does, if anything.
fn session_row(
    id: String,
    name: String,
    detail: String,
    color: Color,
    (glyph, tint): (IconName, Color),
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
            d.cursor_pointer().hover(|s| s.bg(themed(RAISED)))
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
                        .text_color(themed(color))
                        .child(detail),
                ),
        )
        // The whole row runs the action; the link names it.
        .children(action.map(|a| link(action_id.clone(), a)))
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
        .text_color(themed(SECONDARY))
        .child(icon(name, 12.0, color))
        .child(div().min_w(px(0.0)).truncate().child(meta))
}

/// A journal entry's meta line and text. An entry with a body shows its heading in the meta
/// line, such as `16:05 · frozen`, and an entry without one shows its heading as the text.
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
