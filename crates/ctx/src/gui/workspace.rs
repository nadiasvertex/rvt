//! A project's workspace: its tabs, each a terminal, a note, a file or a review, and the tab strip above them.
//! Each project keeps its own workspace while the app runs, so switching projects leaves the
//! other projects' programs running.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ctx_core::config::Config;
use ctx_core::item::ItemRef;
use ctx_core::store::{Project, Window as SavedWindow};
use ctx_core::wait::Condition;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use alacritty_terminal::event_loop::EventLoopSender;

use super::bridge::OpenWorkspace;
use super::file::{FileEvent, FileView};
use super::icons::{self, icon};
use super::note::{NoteEvent, NoteView};
use super::plan::{PlanEvent, PlanView};
use super::pty::{GridSize, Launch, Pty};
use super::review::{ReviewEvent, ReviewView};
use super::tabs::{self, Restored, Saved};
use super::theme::*;
use super::view::{TerminalEvent, TerminalView};

actions!(
    ctx,
    [
        NewTerminal,
        NewClaude,
        NewBriefedClaude,
        CloseTab,
        NextTab,
        PreviousTab
    ]
);

/// What a tab offers to wait on.
#[derive(Clone, Debug, PartialEq)]
pub enum TabWait {
    /// The Claude session in a Claude tab, by the tab's terminal ID and the name it shows.
    Claude { terminal: String, name: String },
    /// The PR or MR a review tab shows.
    Item(ItemRef),
}

impl TabWait {
    /// The wait the tab stands for: its Claude session stopping or asking for input, or any
    /// activity on its PR or MR.
    pub fn condition(&self) -> Condition {
        match self {
            TabWait::Claude { terminal, .. } => Condition::Claude {
                terminal: Some(terminal.clone()),
            },
            TabWait::Item(item) => Condition::Review {
                item: item.key(),
                label: item.label(),
                after: None,
                status: None,
            },
        }
    }

    /// What the project waits on, for the note the app shows once the wait is set.
    pub fn describe(&self) -> String {
        match self {
            TabWait::Claude { name, .. } => format!("Claude in {name}"),
            TabWait::Item(_) => self.condition().describe(),
        }
    }
}

/// How a Claude tab starts Claude, from the config.
#[derive(Clone)]
pub struct ClaudeLaunch {
    pub command: String,
    pub config_dir: Option<PathBuf>,
}

impl ClaudeLaunch {
    pub fn from_config(config: Option<&Config>) -> Self {
        ClaudeLaunch {
            command: config
                .map(|c| c.claude.command.trim().to_string())
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| "claude".into()),
            config_dir: config.and_then(|c| c.claude.config_path()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Shell,
    Claude,
}

enum Content {
    Terminal(Kind, Entity<TerminalView>),
    Note(Entity<NoteView>),
    File(Entity<FileView>),
    Review(Entity<ReviewView>),
    Plan(Entity<PlanView>),
}

struct Tab {
    /// `gui:<n>` for a terminal, `note:<path>` for a note.
    id: String,
    content: Content,
    /// The name the user set, if any.
    name: Option<String>,
    _events: Subscription,
}

pub struct Workspace {
    slug: String,
    dir: PathBuf,
    claude: ClaudeLaunch,
    tabs: Vec<Tab>,
    active: usize,
    /// The tab being renamed and the text typed so far.
    renaming: Option<(String, String)>,
    rename_focus: FocusHandle,
    focus: FocusHandle,
    error: Option<String>,
    /// Whether the user opened, closed or renamed a tab since the workspace was restored.
    changed: bool,
    /// The saved layout, kept closed while the project is frozen, so looking at a frozen project
    /// starts nothing. `None` once the layout is open.
    held: Option<Vec<SavedWindow>>,
    /// The terminals where Claude is working now, from the app's last read of Claude's sessions.
    working: HashSet<String>,
}

impl Workspace {
    /// Opens the project's workspace from its saved layout, or with one shell.
    pub fn new(
        project: &Project,
        claude: ClaudeLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut workspace = Self::held(project, claude, cx);
        workspace.restore(window, cx);
        workspace.changed = false;
        workspace
    }

    /// The project's workspace with no tabs open and its saved layout held until `restore`.
    pub fn held(project: &Project, claude: ClaudeLaunch, cx: &mut Context<Self>) -> Self {
        Workspace {
            slug: project.slug.clone(),
            dir: tabs::start_dir(project),
            claude,
            tabs: Vec::new(),
            active: 0,
            renaming: None,
            rename_focus: cx.focus_handle(),
            focus: cx.focus_handle(),
            error: None,
            changed: false,
            held: Some(project.layout.clone()),
            working: HashSet::new(),
        }
    }

    /// Sets the terminals where Claude is working, whose tabs say so.
    pub fn set_working(&mut self, working: HashSet<String>, cx: &mut Context<Self>) {
        if working != self.working {
            self.working = working;
            cx.notify();
        }
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Opens the held layout's tabs after any already open, and shows the first of them.
    pub fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.held.take() else {
            return;
        };
        let first = self.tabs.len();
        let changed = self.changed;
        for Restored { dir, name } in tabs::restore(&layout, &self.dir) {
            self.open_terminal(Kind::Shell, Launch::default(), dir, name, window, cx);
        }
        self.changed = changed;
        if first < self.tabs.len() {
            self.activate(first, window, cx);
        }
        cx.notify();
    }

    /// What takes the keyboard in the workspace: the active terminal, or the workspace itself.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn focus_target(&self, cx: &App) -> FocusHandle {
        match self.tabs.get(self.active).map(|t| &t.content) {
            Some(Content::Terminal(_, view)) => view.read(cx).focus_handle(),
            _ => self.focus.clone(),
        }
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_target(cx).focus(window, cx);
    }

    fn new_id(&mut self) -> Option<String> {
        match tabs::next_id(&tabs::counter_path()) {
            Ok(id) => Some(id),
            Err(e) => {
                self.error = Some(format!("Could not number the terminal: {e:#}"));
                None
            }
        }
    }

    fn open_terminal(
        &mut self,
        kind: Kind,
        mut launch: Launch,
        dir: PathBuf,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.new_id() else {
            return;
        };
        launch.dir = Some(dir);
        launch.env.insert("CTX_PROJECT".into(), self.slug.clone());
        launch.env.insert("CTX_TERMINAL".into(), id.clone());
        // The first layout resizes the grid to the tab.
        let size = GridSize {
            columns: 100,
            lines: 30,
        };
        let (pty, events) = match Pty::spawn(&launch, size, (8, 17)) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(format!("Could not start the terminal: {e:#}"));
                cx.notify();
                return;
            }
        };
        self.error = None;
        let view = cx.new(|cx| TerminalView::new(pty, events, window, cx));
        let tab_id = id.clone();
        let events = cx.subscribe_in(&view, window, move |ws, _, event, window, cx| match event {
            TerminalEvent::Exited => ws.close(&tab_id, window, cx),
            TerminalEvent::Foreground => cx.notify(),
        });
        self.changed = true;
        self.tabs.push(Tab {
            id,
            content: Content::Terminal(kind, view),
            name,
            _events: events,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    pub fn new_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.active_dir(cx).unwrap_or_else(|| self.dir.clone());
        self.open_terminal(Kind::Shell, Launch::default(), dir, None, window, cx);
    }

    /// Opens a tab that runs Claude in the project directory. The tab closes when Claude exits.
    pub fn new_claude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        self.claude_with(dir, None, window, cx);
    }

    /// Opens a Claude tab in the project directory that holds where the project stands, so the
    /// user can find their place. Claude checks what is true now, says where the project stands
    /// and offers what to do next.
    pub fn new_briefed_claude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slug = self.slug.clone();
        let briefing = cx.background_spawn(async move {
            ctx_core::store::load(&slug).map(|p| ctx_core::prompt::briefing(&p))
        });
        cx.spawn_in(window, async move |this, cx| {
            let briefing = briefing.await;
            let _ = this.update_in(cx, |ws, window, cx| match briefing {
                Ok(text) => {
                    let script = format!(
                        "exec {} --append-system-prompt \"$1\" \"$2\"",
                        ws.claude.command
                    );
                    let args = [text, ctx_core::prompt::CATCH_UP.to_string()];
                    let dir = ws.dir.clone();
                    let config_dir = ws.claude.config_dir.clone();
                    ws.claude_run(dir, &script, &args, config_dir.as_deref(), window, cx);
                }
                Err(e) => {
                    ws.error = Some(format!("Could not read the project: {e:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens a Claude tab in the project directory that starts with `prompt`.
    pub fn ask_claude(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        self.claude_with(dir, Some(prompt), window, cx);
    }

    /// Opens a Claude tab in `dir`, starting with `prompt` when there is one.
    fn claude_with(
        &mut self,
        dir: PathBuf,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (script, args) = match prompt {
            Some(p) => (format!("exec {} \"$1\"", self.claude.command), vec![p]),
            None => (format!("exec {}", self.claude.command), Vec::new()),
        };
        let config_dir = self.claude.config_dir.clone();
        self.claude_run(dir, &script, &args, config_dir.as_deref(), window, cx);
    }

    /// Opens a Claude tab that resumes a session, in the directory and under the Claude account
    /// it ran with.
    pub fn resume_claude(
        &mut self,
        session: &ctx_core::store::ClaudeSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let script = format!("exec {} --resume \"$1\"", self.claude.command);
        let dir = session.cwd.clone().unwrap_or_else(|| self.dir.clone());
        let config_dir = session
            .config_dir
            .clone()
            .or_else(|| self.claude.config_dir.clone());
        self.claude_run(
            dir,
            &script,
            &[session.id.clone()],
            config_dir.as_deref(),
            window,
            cx,
        );
    }

    /// Shows the tab of the terminal with this ID, such as `gui:4`. Returns whether it has one.
    pub fn show_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.tabs.iter().position(|t| t.id == id) {
            Some(i) => {
                self.activate(i, window, cx);
                true
            }
            None => false,
        }
    }

    /// Whether the workspace has a tab for the terminal with this ID.
    pub fn has_terminal(&self, id: &str) -> bool {
        self.tabs.iter().any(|t| t.id == id)
    }

    fn claude_run(
        &mut self,
        dir: PathBuf,
        script: &str,
        args: &[String],
        config_dir: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut launch = Launch {
            command: shell_command(script, args),
            ..Launch::default()
        };
        if let Some(dir) = config_dir {
            launch.env.insert(
                "CLAUDE_CONFIG_DIR".into(),
                dir.to_string_lossy().into_owned(),
            );
            launch.env.insert(
                "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD".into(),
                "1".into(),
            );
        }
        let dir = if dir.is_dir() { dir } else { self.dir.clone() };
        self.open_terminal(Kind::Claude, launch, dir, None, window, cx);
    }

    /// Shows an item's review replies in a tab, reusing the item's tab when it is open.
    pub fn open_review(
        &mut self,
        item: ctx_core::item::ItemRef,
        url: String,
        config: std::sync::Arc<Option<Config>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = format!("review:{}", item.key());
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(i, window, cx);
            return;
        }
        let slug = self.slug.clone();
        let view = cx.new(|cx| ReviewView::new(slug, item, url, config, window, cx));
        let events = cx.subscribe_in(&view, window, |ws, _, event, window, cx| match event {
            ReviewEvent::HandToClaude { dir, prompt } => {
                ws.claude_with(dir.clone(), Some(prompt.clone()), window, cx)
            }
        });
        self.tabs.push(Tab {
            id,
            content: Content::Review(view),
            name: None,
            _events: events,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Starts renaming the active tab.
    pub fn rename_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_rename(self.active, window, cx);
    }

    /// Shows the note in a tab, reusing the note's tab when it is open.
    pub fn open_note(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let id = format!("note:{}", path.display());
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(i, window, cx);
            return;
        }
        let view = cx.new(|cx| NoteView::new(path, cx));
        let events = cx.subscribe_in(&view, window, |ws, _, event, window, cx| match event {
            NoteEvent::Edit(path) => ws.edit(path, window, cx),
        });
        self.tabs.push(Tab {
            id,
            content: Content::Note(view),
            name: None,
            _events: events,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Shows a file in a tab, reusing the file's tab when it is open.
    pub fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let id = format!("file:{}", path.display());
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(i, window, cx);
            return;
        }
        let view = cx.new(|cx| FileView::new(path, cx));
        let events = cx.subscribe_in(&view, window, |ws, _, event, window, cx| match event {
            FileEvent::Edit(path) => ws.edit(path, window, cx),
        });
        self.tabs.push(Tab {
            id,
            content: Content::File(view),
            name: None,
            _events: events,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Shows the project's active plan in a tab, reusing the plan's tab when it is open.
    pub fn open_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = "plan".to_string();
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.activate(i, window, cx);
            return;
        }
        let slug = self.slug.clone();
        let view = cx.new(|cx| PlanView::new(slug, window, cx));
        let events = cx.subscribe_in(&view, window, |ws, _, event, window, cx| match event {
            PlanEvent::OpenFile(path) => ws.open_file(path.clone(), window, cx),
            PlanEvent::Continue => ws.ask_claude(ctx_core::prompt::plan_step(), window, cx),
        });
        self.tabs.push(Tab {
            id,
            content: Content::Plan(view),
            name: None,
            _events: events,
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Opens a file in `$VISUAL` or `$EDITOR` in a new tab, or in the default text editor.
    fn edit(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let has_editor = ["VISUAL", "EDITOR"]
            .iter()
            .any(|v| std::env::var(v).is_ok_and(|e| !e.trim().is_empty()));
        if !has_editor {
            if let Err(e) = std::process::Command::new("open")
                .arg("-t")
                .arg(path)
                .spawn()
            {
                self.error = Some(format!("Could not open the note: {e}"));
                cx.notify();
            }
            return;
        }
        let launch = Launch {
            command: shell_command(
                r#"eval "exec ${VISUAL:-$EDITOR} \"\$1\"""#,
                &[path.to_string_lossy().into_owned()],
            ),
            ..Launch::default()
        };
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.dir.clone());
        self.open_terminal(Kind::Shell, launch, dir, None, window, cx);
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.active = index;
        }
        self.renaming = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(index);
        self.changed = true;
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.renaming.as_ref().is_some_and(|(r, _)| r == id) {
            self.renaming = None;
        }
        self.focus(window, cx);
        cx.notify();
    }

    fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.get(self.active).map(|t| t.id.clone()) {
            self.close(&id, window, cx);
        }
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        if n > 1 {
            let next = if forward {
                (self.active + 1) % n
            } else {
                (self.active + n - 1) % n
            };
            self.activate(next, window, cx);
        }
    }

    /// The working directory of the active terminal, for a new terminal to start in.
    fn active_dir(&self, cx: &App) -> Option<PathBuf> {
        match self.tabs.get(self.active).map(|t| &t.content) {
            Some(Content::Terminal(_, view)) => view
                .read(cx)
                .foreground()
                .and_then(|f| f.dir.clone())
                .filter(|d| d.is_dir()),
            _ => None,
        }
    }

    /// The tab's automatic name: its program and directory, or the note's title.
    fn auto_name(&self, tab: &Tab, cx: &App) -> String {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        match &tab.content {
            Content::Terminal(kind, view) => {
                let fg = view.read(cx).foreground();
                // Claude names its process after its version, so a Claude tab says `claude`
                // while Claude runs.
                let program = match (kind, fg) {
                    (Kind::Claude, _) => "claude".to_string(),
                    (_, Some(f)) => f.program.clone(),
                    (_, None) => "terminal".to_string(),
                };
                let dir = fg.and_then(|f| f.dir.as_deref());
                tabs::auto_name(&program, dir, home.as_deref())
            }
            Content::Note(view) => view.read(cx).title(),
            Content::File(view) => view.read(cx).title(),
            Content::Review(view) => view.read(cx).title(),
            Content::Plan(view) => view.read(cx).title(),
        }
    }

    fn shown_name(&self, tab: &Tab, cx: &App) -> String {
        tab.name.clone().unwrap_or_else(|| self.auto_name(tab, cx))
    }

    /// The workspace as ctx's operations see it, and each terminal's input.
    pub fn describe(
        &self,
        name: &str,
        cx: &App,
    ) -> (OpenWorkspace, Vec<(String, EventLoopSender)>) {
        let writers: Vec<(String, EventLoopSender)> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.content {
                Content::Terminal(_, view) => Some((t.id.clone(), view.read(cx).writer())),
                Content::Note(_) | Content::File(_) | Content::Review(_) | Content::Plan(_) => None,
            })
            .collect();
        let open = OpenWorkspace {
            name: name.to_string(),
            // A held layout is still the saved one, so it is not replaced.
            layout: (self.changed && self.held.is_none()).then(|| self.layout(cx)),
            terminals: writers.iter().map(|(id, _)| id.clone()).collect(),
        };
        (open, writers)
    }

    /// The name the active tab shows, if a tab is open.
    pub fn active_name(&self, cx: &App) -> Option<String> {
        self.tabs.get(self.active).map(|t| self.shown_name(t, cx))
    }

    /// What the active tab can be waited on: its Claude session or its PR. `None` for a shell,
    /// a note or no tab.
    pub fn active_wait(&self, cx: &App) -> Option<TabWait> {
        let tab = self.tabs.get(self.active)?;
        match &tab.content {
            Content::Terminal(Kind::Claude, _) => Some(TabWait::Claude {
                terminal: tab.id.clone(),
                name: self.shown_name(tab, cx),
            }),
            Content::Review(view) => Some(TabWait::Item(view.read(cx).item().clone())),
            Content::Terminal(Kind::Shell, _)
            | Content::Note(_)
            | Content::File(_)
            | Content::Plan(_) => None,
        }
    }

    /// The ID of the active tab's terminal, if the active tab is a terminal.
    pub fn active_terminal(&self) -> Option<String> {
        self.tabs
            .get(self.active)
            .filter(|t| matches!(t.content, Content::Terminal(..)))
            .map(|t| t.id.clone())
    }

    /// The layout to save for the workspace: its shell tabs, with the names the user set.
    pub fn layout(&self, cx: &App) -> Vec<SavedWindow> {
        let saved: Vec<Saved> = self
            .tabs
            .iter()
            .filter_map(|t| match &t.content {
                Content::Terminal(Kind::Shell, view) => Some(Saved {
                    shown: self.shown_name(t, cx),
                    set: t.name.clone(),
                    dir: view
                        .read(cx)
                        .foreground()
                        .and_then(|f| f.dir.clone())
                        .unwrap_or_else(|| self.dir.clone()),
                }),
                _ => None,
            })
            .collect();
        tabs::save(&saved)
    }

    fn start_rename(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        self.active = index;
        self.renaming = Some((tab.id.clone(), self.shown_name(tab, cx)));
        self.rename_focus.focus(window, cx);
        cx.notify();
    }

    fn rename_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, text)) = self.renaming.as_mut() else {
            return;
        };
        let keystroke = &event.keystroke;
        if keystroke.modifiers.platform || keystroke.modifiers.control {
            return;
        }
        cx.stop_propagation();
        match keystroke.key.as_str() {
            "enter" => {
                let name = tabs::typed_name(text);
                let id = id.clone();
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.name = name;
                }
                self.changed = true;
                self.renaming = None;
                self.focus(window, cx);
            }
            "escape" => {
                self.renaming = None;
                self.focus(window, cx);
            }
            "backspace" => {
                text.pop();
            }
            _ => {
                if let Some(c) = keystroke.key_char.as_deref() {
                    text.push_str(c);
                }
            }
        }
        cx.notify();
    }

    fn tab(&self, index: usize, tab: &Tab, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let active = index == self.active;
        let renaming = self
            .renaming
            .as_ref()
            .filter(|(id, _)| *id == tab.id)
            .map(|(_, text)| text.clone());
        // Teal means Claude is working, as it does in the panel.
        let (glyph, color) = match &tab.content {
            Content::Terminal(Kind::Claude, _) if self.working.contains(&tab.id) => {
                (icons::CLAUDE_SESSION, LIVE)
            }
            Content::Terminal(Kind::Claude, _) => (icons::CLAUDE_SESSION, CLAUDE),
            Content::Terminal(Kind::Shell, _) => (icons::TERMINAL, MUTED),
            Content::Note(_) => (icons::NOTE, WAIT),
            Content::File(_) => (icons::FILE, SECONDARY),
            Content::Review(_) => (icons::REVIEW, ACCENT),
            Content::Plan(_) => (icons::PLAN, LIVE),
        };
        let id = tab.id.clone();
        let label = match renaming {
            Some(text) => div()
                .track_focus(&self.rename_focus)
                .on_key_down(cx.listener(Self::rename_key))
                .px(px(4.0))
                .rounded(px(4.0))
                .bg(themed(RAISED))
                .border_1()
                .border_color(themed(ACCENT))
                .text_color(themed(TEXT))
                .child(format!("{text}▏")),
            None => div()
                .min_w(px(0.0))
                .max_w(px(220.0))
                .truncate()
                .child(self.shown_name(tab, cx)),
        };
        div()
            .id(SharedString::from(format!("tab-{}", tab.id)))
            .group("tab")
            .flex_shrink(1.0)
            .min_w(px(96.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .pl(px(14.0))
            .pr(px(8.0))
            .border_r_1()
            .border_color(themed(BORDER))
            .text_size(px(SIZE_SM))
            .cursor_pointer()
            .when(active, |d| {
                d.bg(themed(BACKGROUND))
                    .text_color(themed(TEXT))
                    .border_b_2()
                    .border_color(themed(ACCENT))
            })
            .when(!active, |d| {
                d.text_color(themed(SECONDARY))
                    .hover(|s| s.bg(themed(RAISED)))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                    // Otherwise the workspace around the tab takes the focus given here.
                    window.prevent_default();
                    if event.click_count == 2 {
                        ws.start_rename(index, window, cx);
                    } else if ws
                        .renaming
                        .as_ref()
                        .is_none_or(|(r, _)| *r != ws.tabs[index].id)
                    {
                        ws.activate(index, window, cx);
                    }
                }),
            )
            .child(icon(glyph, 13.0, color))
            .child(label)
            .child(
                div()
                    .id(SharedString::from(format!("close-{}", tab.id)))
                    .size(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .text_color(themed(MUTED))
                    .when(!active, |d| {
                        d.invisible().group_hover("tab", |s| s.visible())
                    })
                    .hover(|s| s.bg(themed(SELECTED)).text_color(themed(TEXT)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _, window, cx| {
                            cx.stop_propagation();
                            ws.close(&id, window, cx);
                        }),
                    )
                    .child("×"),
            )
    }

    fn strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = div()
            .id("tabs")
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_stretch()
            .overflow_x_scroll();
        for (i, tab) in self.tabs.iter().enumerate() {
            tabs = tabs.child(self.tab(i, tab, cx));
        }
        // The add buttons sit outside the scrolling tabs, so they stay in view.
        let add = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .border_l_1()
            .border_color(themed(BORDER))
            .child(
                small_button("new-terminal", "+ Terminal")
                    .my(px(6.0))
                    .tooltip(|window, cx| Tooltip::new("New terminal  ⌘T").build(window, cx))
                    .on_click(cx.listener(|ws, _, window, cx| ws.new_shell(window, cx))),
            )
            .child(
                small_button("new-claude", "+ Claude")
                    .my(px(6.0))
                    .tooltip(|window, cx| Tooltip::new("New Claude tab  ⌘⇧T").build(window, cx))
                    .on_click(cx.listener(|ws, _, window, cx| ws.new_claude(window, cx))),
            )
            .child(
                small_button("new-briefed-claude", "Catch me up")
                    .my(px(6.0))
                    .tooltip(|window, cx| {
                        Tooltip::new("Claude says where you are and what to do next  ⌘⇧C")
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|ws, _, window, cx| ws.new_briefed_claude(window, cx))),
            );
        div()
            .h(px(TABS_HEIGHT))
            .flex_none()
            .flex()
            .items_stretch()
            .bg(themed(SURFACE))
            .border_b_1()
            .border_color(themed(BORDER))
            .child(tabs)
            .child(add)
    }

    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let held = self
            .held
            .as_ref()
            .map(|layout| tabs::restore(layout, &self.dir).len());
        let (message, hint, open) = match held {
            Some(1) => (
                "The project is frozen, so its terminal is not running.".to_string(),
                "Thaw it to start the terminal, or open it without thawing.",
                "Open its terminal",
            ),
            Some(n) => (
                format!("The project is frozen, so its {n} terminals are not running."),
                "Thaw it to start them, or open them without thawing.",
                "Open its terminals",
            ),
            None => ("No tabs are open.".to_string(), "", ""),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .text_color(themed(SECONDARY))
            .child(message)
            .when(held.is_some(), |d| {
                d.child(div().text_size(px(SIZE_SM)).child(hint))
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .when(held.is_some(), |d| {
                        d.child(
                            button("empty-restore", open)
                                .on_click(cx.listener(|ws, _, window, cx| ws.restore(window, cx))),
                        )
                    })
                    .child(
                        button("empty-terminal", "New terminal ⌘T")
                            .on_click(cx.listener(|ws, _, window, cx| ws.new_shell(window, cx))),
                    )
                    .child(
                        button("empty-claude", "New Claude tab ⌘⇧T")
                            .on_click(cx.listener(|ws, _, window, cx| ws.new_claude(window, cx))),
                    ),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tabs.get(self.active).map(|t| &t.content) {
            Some(Content::Terminal(_, view)) => view.clone().into_any_element(),
            Some(Content::Note(view)) => view.clone().into_any_element(),
            Some(Content::File(view)) => view.clone().into_any_element(),
            Some(Content::Review(view)) => view.clone().into_any_element(),
            Some(Content::Plan(view)) => view.clone().into_any_element(),
            None => self.empty(cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_action(cx.listener(|ws, _: &NewTerminal, window, cx| ws.new_shell(window, cx)))
            .on_action(cx.listener(|ws, _: &NewClaude, window, cx| ws.new_claude(window, cx)))
            .on_action(
                cx.listener(|ws, _: &NewBriefedClaude, window, cx| {
                    ws.new_briefed_claude(window, cx)
                }),
            )
            .on_action(cx.listener(|ws, _: &CloseTab, window, cx| ws.close_active(window, cx)))
            .on_action(cx.listener(|ws, _: &NextTab, window, cx| ws.step(true, window, cx)))
            .on_action(cx.listener(|ws, _: &PreviousTab, window, cx| ws.step(false, window, cx)))
            .child(self.strip(cx))
            .children(self.error.clone().map(|e| {
                div()
                    .flex_none()
                    .px(px(14.0))
                    .py(px(6.0))
                    .bg(themed(chip(ctx_core::item::Tone::Bad).0))
                    .text_color(themed(BAD))
                    .child(e)
            }))
            .child(div().flex_1().min_h(px(0.0)).child(content))
    }
}

/// The user's shell running `script` with `args` as `$1` and on, as a login shell so it has
/// the user's `PATH` when the app starts outside a terminal.
fn shell_command(script: &str, args: &[String]) -> Vec<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".into());
    let mut command = vec![shell, "-l".into(), "-c".into(), script.into(), "ctx".into()];
    command.extend(args.iter().cloned());
    command
}

#[cfg(test)]
mod tests {
    // Not `super::*`: GPUI's glob brings its own `test` attribute.
    use super::{
        ClaudeLaunch, Content, GridSize, Kind, Launch, Pty, TABS_HEIGHT, Tab, TabWait,
        TerminalView, Workspace, shell_command,
    };
    use ctx_core::item::ItemRef;
    use ctx_core::store::{self, testing::TempHome};
    use ctx_core::wait::Condition;
    use gpui_kit::{
        AppContext, Context, Entity, MouseButton, MouseDownEvent, TestAppContext,
        VisualTestContext, Window, point, px,
    };

    #[test]
    fn a_claude_tab_waits_on_its_own_session_and_a_pr_tab_on_any_activity() {
        let claude = TabWait::Claude {
            terminal: "gui:3".into(),
            name: "fix CI".into(),
        };
        assert_eq!(
            claude.condition(),
            Condition::Claude {
                terminal: Some("gui:3".into())
            }
        );
        assert_eq!(claude.describe(), "Claude in fix CI");

        let pr = TabWait::Item(ItemRef::AdoPr { id: 4711 });
        assert_eq!(
            pr.condition(),
            Condition::Review {
                item: "pr-4711".into(),
                label: "PR 4711".into(),
                after: None,
                status: None,
            }
        );
        assert_eq!(pr.describe(), "activity on PR 4711");
    }

    /// Adds a terminal tab whose view hears nothing from its program. The terminal's reader
    /// thread would otherwise wake the view, and GPUI fails a test that another thread wakes.
    fn add_quiet_terminal(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        let launch = Launch {
            command: vec!["/bin/cat".into()],
            ..Launch::default()
        };
        let size = GridSize {
            columns: 100,
            lines: 30,
        };
        let (pty, _) = Pty::spawn(&launch, size, (8, 17)).unwrap();
        let (_, quiet) = async_channel::unbounded();
        let view = cx.new(|cx| TerminalView::new(pty, quiet, window, cx));
        ws.tabs.push(Tab {
            id: format!("gui:{}", ws.tabs.len()),
            _events: cx.subscribe(&view, |_, _, _, _| {}),
            content: Content::Terminal(Kind::Shell, view),
            name: None,
        });
        ws.activate(ws.tabs.len() - 1, window, cx);
    }

    /// Opens a workspace with two terminals, the second active, and presses on the first one's
    /// tab.
    fn press_first_tab(
        cx: &mut TestAppContext,
        click_count: usize,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        let project = store::create("Tabs", None).unwrap();
        let claude = ClaudeLaunch::from_config(None);
        let (ws, cx) = cx.add_window_view(|window, cx| {
            let mut ws = Workspace::held(&project, claude, cx);
            add_quiet_terminal(&mut ws, window, cx);
            add_quiet_terminal(&mut ws, window, cx);
            ws
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert_eq!((ws.tabs.len(), ws.active), (2, 1));
        });
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(20.0), px(TABS_HEIGHT / 2.0)),
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| assert_eq!(ws.active, 0));
        (ws, cx)
    }

    #[gpui_kit::test]
    fn clicking_a_terminal_tab_gives_its_terminal_the_keyboard(cx: &mut TestAppContext) {
        let _home = TempHome::new("tab-click");
        let (ws, cx) = press_first_tab(cx, 1);
        ws.update_in(cx, |ws, window, cx| {
            assert!(
                ws.focus_target(cx).is_focused(window),
                "the clicked tab's terminal has focus"
            );
        });
    }

    #[gpui_kit::test]
    fn double_clicking_a_tab_gives_its_name_the_keyboard(cx: &mut TestAppContext) {
        let _home = TempHome::new("tab-double-click");
        let (ws, cx) = press_first_tab(cx, 2);
        ws.update_in(cx, |ws, window, _| {
            assert!(
                ws.rename_focus.is_focused(window),
                "the name being edited has focus"
            );
        });
    }

    #[test]
    fn a_shell_command_passes_its_arguments_as_positional_parameters() {
        let command = shell_command("echo \"$1\"", &["a b".into()]);
        assert_eq!(&command[1..], ["-l", "-c", "echo \"$1\"", "ctx", "a b"]);
        let out = std::process::Command::new(&command[0])
            .args(&command[1..])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).ends_with("a b\n"));
    }
}
