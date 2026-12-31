//! Actions shared by the TUI and the command line. Each loads what it needs from disk, so any
//! number of ctx processes can run side by side.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};

use crate::cache;
use crate::changes::{self, Change};
use crate::config::Config;
use crate::item::{ItemRef, ItemState};
use crate::live::{self, LiveSession};
use crate::order;
use crate::plan::{Plan, Stamp, StepId};
use crate::search;
use crate::store::{
    self, ClaudeSession, Entry, FrozenSession, Handoff, MarkKind, Note, Project, State,
};
use crate::terminals::Terminals;
use crate::wait::{self, Cleared, Condition, Wait};

/// The project whose workspace this process runs in.
pub fn current_project(terminals: &dyn Terminals, projects: &[Project]) -> Option<String> {
    if let Some(workspace) = terminals.current_workspace() {
        return projects
            .iter()
            .find(|p| p.workspace == workspace)
            .map(|p| p.slug.clone());
    }
    std::env::var("CTX_PROJECT")
        .ok()
        .filter(|slug| projects.iter().any(|p| &p.slug == slug))
}

/// The named project, or the current one when no name is given.
pub fn resolve(
    terminals: &dyn Terminals,
    projects: &[Project],
    name: Option<&str>,
) -> Result<String> {
    match name {
        Some(name) => store::find(projects, name),
        None => match current_project(terminals, projects) {
            Some(slug) => Ok(slug),
            None => bail!("not in a project's terminal, so name the project"),
        },
    }
}

/// "Since you left": changes after the later of the last visit and the last freeze.
pub struct Since {
    pub time: Option<DateTime<Utc>>,
    pub changes: Vec<Change>,
}

pub fn since(project: &Project, items: &BTreeMap<String, ItemState>, notes: &[Note]) -> Since {
    let visit = store::load_mark(&project.slug, MarkKind::Visit);
    let snapshot = store::load_mark(&project.slug, MarkKind::Snapshot);
    let base = if snapshot.time > visit.time {
        snapshot
    } else {
        visit
    };
    let refs: Vec<&ItemRef> = project.refs().collect();
    let mut found = changes::diff(&refs, &base.items, items);
    found.extend(changes::new_notes(notes, base.time));
    found.extend(crate::planning::changes_since(&project.slug, base.time));
    Since {
        time: base.time,
        changes: found,
    }
}

fn save_layout(terminals: &dyn Terminals, project: &Project) {
    if let Some(layout) = terminals.layout(project) {
        let _ = store::update(&project.slug, |p| p.layout = layout);
    }
}

/// Records the visit mark and the workspace layout of a project you are leaving.
pub fn leave(terminals: &dyn Terminals, slug: &str) {
    let Ok(project) = store::load(slug) else {
        return;
    };
    mark_visit(&project);
    save_layout(terminals, &project);
}

/// Records that you have seen the project as it is now.
fn mark_visit(project: &Project) {
    let cache = cache::load();
    let mark = store::mark_now(project, &cache.items);
    let _ = store::save_mark(&project.slug, MarkKind::Visit, &mark);
}

/// Records the visit mark of the project you are looking at when the app quits.
pub fn quit_from(slug: &str) {
    if let Ok(project) = store::load(slug) {
        mark_visit(&project);
    }
}

/// Leaves `from`, makes sure the target workspace is open, and moves the user there.
pub fn switch(
    cfg: &Config,
    terminals: &dyn Terminals,
    slug: &str,
    from: Option<&str>,
) -> Result<()> {
    if let Some(from) = from.filter(|f| *f != slug) {
        leave(terminals, from);
    }
    let project = store::load(slug)?;
    terminals.open(&project)?;
    let note = cfg
        .workspace
        .switch_message
        .then(|| switch_message(&project));
    terminals.show(&project, note.as_deref())
}

fn switch_message(project: &Project) -> String {
    let cache = cache::load();
    let notes = store::notes(&project.slug);
    let found = since(project, &cache.items, &notes);
    let mut parts = vec![project.name.clone()];
    if project.state == State::Frozen {
        parts.push("frozen".into());
    }
    if let Some(reason) = project.cleared() {
        parts.push(reason.to_string());
    }
    match found.changes.len() {
        0 => {}
        1 => parts.push("1 change".into()),
        n => parts.push(format!("{n} changes")),
    }
    if !project.next.is_empty() {
        parts.push(format!("next: {}", project.next));
    }
    parts.join(" · ")
}

/// Starts `ctx <args>` in its own process group, so it outlives a closing popup.
pub fn spawn_detached(args: &[&str]) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

pub fn reindex_project(slug: &str) {
    if let Ok(project) = store::load(slug) {
        let _ = search::index_project(&project, &cache::load().items);
    }
}

pub fn freeze(
    cfg: &Config,
    terminals: &dyn Terminals,
    slug: &str,
    handoff: Handoff,
    condition: Option<Condition>,
    close: bool,
) -> Result<()> {
    let project = store::load(slug)?;
    save_layout(terminals, &project);
    let cache = cache::load();
    let mark = store::mark_now(&project, &cache.items);
    store::save_mark(slug, MarkKind::Snapshot, &mark)?;
    store::save_mark(slug, MarkKind::Visit, &mark)?;
    let plan = crate::planning::active(slug);
    let body = freeze_body(&handoff, condition.as_ref());
    store::append_journal(slug, "frozen", &body)?;
    let left_off = left_off(&handoff.left_off, plan.as_ref());
    if let (Some(plan), Some(left)) = (&plan, &left_off)
        && let Some(step) = &left.step
    {
        let stamp = Stamp {
            time: Utc::now(),
            author: crate::plan::Author::User,
        };
        let text = format!("Left off: {}", left.text);
        crate::planning::change(slug, &plan.slug, &stamp, |p| {
            Ok(((), p.note(step, &text, &stamp)?))
        })?;
    }
    let wait = match &plan {
        Some(_) => project.wait.clone(),
        None => {
            let keep = project
                .wait
                .clone()
                .filter(|w| condition.as_ref() == Some(&w.condition) && w.is_waiting());
            keep.or_else(|| condition.clone().map(Wait::new))
        }
    };
    store::update(slug, |p| {
        p.state = State::Frozen;
        if plan.is_none() {
            p.doing = handoff.doing.clone();
            p.next = handoff.next.clone();
        }
        p.left_off = left_off.clone();
        p.handoff = Some(handoff);
        p.wait = wait;
    })?;
    if let Some(plan) = &plan {
        let carried = plan
            .blocked()
            .any(|(_, on, _)| Some(on) == condition.as_ref());
        if !carried && (condition.is_some() || project.waiting()) {
            wait_on(terminals, slug, condition)?;
        }
    }
    let project = store::load(slug)?;
    store::commit(&format!("Freeze {slug}"));
    let _ = search::index_project(&project, &cache.items);
    if cfg.claude.summarize_on_freeze {
        spawn_detached(&["summarize", slug]);
    }
    if close && terminals.is_open(&project) {
        freeze_claudes_in_session(cfg, terminals, &project)?;
        if terminals.current_workspace().as_deref() == Some(project.workspace.as_str()) {
            terminals.show_home()?;
        }
        terminals.close(&project)?;
    }
    Ok(())
}

/// The journal entry for a freeze. A wait ctx watches is written as Waiting on, in place of the
/// text the user typed for it, so the entry names one wait.
fn freeze_body(handoff: &Handoff, wait: Option<&Condition>) -> String {
    match wait {
        Some(condition) => {
            let shown = Handoff {
                waiting: String::new(),
                ..handoff.clone()
            };
            format!(
                "{}**Waiting on:** {}\n",
                store::handoff_body(&shown),
                condition.describe()
            )
        }
        None => store::handoff_body(handoff),
    }
}

/// The Claude config directories whose session registries ctx reads.
pub fn claude_config_dirs(configured: Option<PathBuf>, projects: &[Project]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = configured.into_iter().collect();
    dirs.extend(std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from));
    dirs.extend(dirs::home_dir().map(|h| h.join(".claude")));
    dirs.extend(
        projects
            .iter()
            .flat_map(|p| &p.claude_sessions)
            .filter_map(|s| s.config_dir.clone()),
    );
    dirs.sort();
    dirs.dedup();
    dirs
}

/// The project's Claude sessions that run now, by session ID.
pub fn live_claudes(cfg: &Config, project: &Project) -> Vec<(ClaudeSession, LiveSession)> {
    let running = live::sessions(&claude_config_dirs(
        cfg.claude.config_path(),
        std::slice::from_ref(project),
    ));
    project
        .claude_sessions
        .iter()
        .filter_map(|s| running.get(&s.id).map(|l| (s.clone(), l.clone())))
        .collect()
}

/// Marks a Claude session frozen and journals it. Ending its process is `end_claude`.
pub fn mark_claude_frozen(
    slug: &str,
    id: &str,
    note: &str,
    name: Option<String>,
) -> Result<ClaudeSession> {
    let mut found = None;
    store::update(slug, |p| {
        if let Some(s) = p.claude_sessions.iter_mut().find(|s| s.id == id) {
            s.name = name.or(s.name.take());
            s.frozen = Some(FrozenSession {
                at: Utc::now(),
                note: note.trim().to_string(),
            });
            found = Some(s.clone());
        }
    })?;
    let Some(session) = found else {
        bail!("{slug} has no Claude session {id}");
    };
    store::append_journal(
        slug,
        &format!("froze Claude session {}", session.label()),
        &format!(
            "{}
",
            note.trim()
        ),
    )?;
    store::commit(&format!(
        "Freeze Claude session {} in {slug}",
        session.label()
    ));
    Ok(session)
}

/// Clears a Claude session's frozen mark, once ctx has started resuming it.
pub fn mark_claude_thawed(slug: &str, id: &str) -> Result<()> {
    let mut label = None;
    store::update(slug, |p| {
        if let Some(s) = p.claude_sessions.iter_mut().find(|s| s.id == id) {
            if s.frozen.take().is_some() {
                label = Some(s.label());
            }
        }
    })?;
    if let Some(label) = label {
        store::append_journal(slug, &format!("thawed Claude session {label}"), "")?;
        store::commit(&format!("Thaw Claude session {label} in {slug}"));
    }
    Ok(())
}

/// Deletes Claude sessions that no longer run: hands the files Claude keeps of each to `trash`,
/// then drops the session from every project. `default_config` is the Claude config directory
/// of a session recorded without one.
pub fn delete_claudes(
    sessions: &[ClaudeSession],
    default_config: Option<PathBuf>,
    trash: &dyn Fn(&[PathBuf]) -> Result<()>,
) -> Result<()> {
    let projects = store::list();
    let dirs = claude_config_dirs(default_config.clone(), &projects);
    if let Some(s) = sessions.iter().find(|s| live::is_running(&dirs, &s.id)) {
        bail!("Claude session {} is still running", s.label());
    }
    let mut files = Vec::new();
    for session in sessions {
        let mut session = session.clone();
        session.config_dir = session.config_dir.or_else(|| default_config.clone());
        if let Some(transcript) = session.transcript() {
            // Claude keeps what subagents and large outputs wrote in a directory beside it.
            let beside = transcript.with_extension("");
            files.push(transcript);
            files.extend(Some(beside).filter(|d| d.is_dir()));
        }
    }
    if !files.is_empty() {
        trash(&files)?;
    }
    let deleted = |s: &ClaudeSession| sessions.iter().any(|d| d.id == s.id);
    for p in projects
        .iter()
        .filter(|p| p.claude_sessions.iter().any(deleted))
    {
        store::update(&p.slug, |p| p.claude_sessions.retain(|s| !deleted(s)))?;
    }
    store::commit(match sessions.len() {
        1 => "Delete a Claude session",
        _ => "Delete Claude sessions",
    });
    Ok(())
}

/// Moves files to the macOS Trash.
pub fn trash(files: &[PathBuf]) -> Result<()> {
    let mut command = std::process::Command::new("/usr/bin/trash");
    forge::exec::run_with(command.args(files), None)?;
    Ok(())
}

/// How long `end_claude` waits for each way of ending Claude to work.
const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Ends a running Claude session and waits for it to exit. An idle session in a known terminal
/// gets `/exit`, so it shuts down cleanly and runs its SessionEnd hooks; otherwise, or if that
/// does not end it, the process gets SIGTERM.
pub fn end_claude(terminals: &dyn Terminals, session: &LiveSession) -> Result<()> {
    if session.status == live::Status::Idle {
        if let Some(terminal) = &session.terminal {
            if terminals.type_line(terminal, "/exit").is_ok() && exited(session, EXIT_WAIT) {
                return Ok(());
            }
        }
    }
    Command::new("kill")
        .args(["-TERM", &session.pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if exited(session, EXIT_WAIT) {
        return Ok(());
    }
    bail!(
        "Claude session {} (pid {}) did not exit; end it by hand",
        session.name.as_deref().unwrap_or(&session.id),
        session.pid
    )
}

fn exited(session: &LiveSession, within: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + within;
    while std::time::Instant::now() < until {
        if live::ended(session) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    live::ended(session)
}

/// Marks the Claude sessions running in the project's workspace frozen, before the workspace
/// closes and ends them, so they can be resumed.
fn freeze_claudes_in_session(
    cfg: &Config,
    terminals: &dyn Terminals,
    project: &Project,
) -> Result<()> {
    for (session, running) in live_claudes(cfg, project) {
        let inside = running
            .terminal
            .as_deref()
            .and_then(|terminal| terminals.workspace_of(terminal))
            .is_some_and(|s| s == project.workspace);
        if inside {
            mark_claude_frozen(
                &project.slug,
                &session.id,
                "The project was frozen.",
                running.name,
            )?;
        }
    }
    Ok(())
}

fn set_state(slug: &str, state: State, heading: &str) -> Result<Project> {
    store::append_journal(slug, heading, "")?;
    let project = store::update(slug, |p| {
        p.state = state;
        if state == State::Done {
            p.wait = None;
        }
    })?;
    store::commit(&format!("{} {slug}", capitalize(heading)));
    Ok(project)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Makes a frozen project live. With enough changes waiting, a Claude brief starts in the
/// background.
pub fn thaw(slug: &str) -> Result<()> {
    let project = store::load(slug)?;
    if project.state != State::Frozen {
        return Ok(());
    }
    let cache = cache::load();
    let found = since(&project, &cache.items, &store::notes(slug));
    set_state(slug, State::Live, "thawed")?;
    if found.changes.len() >= crate::brief::MIN_CHANGES {
        spawn_detached(&["brief", slug]);
    }
    Ok(())
}

/// Marks a project done, finishing its active plan.
pub fn done(slug: &str) -> Result<()> {
    crate::planning::close_with_project(&store::load(slug)?)?;
    set_state(slug, State::Done, "done").map(|_| ())
}

pub fn reopen(slug: &str) -> Result<()> {
    set_state(slug, State::Live, "reopened").map(|_| ())
}

/// Sets or removes the project's wait. A review or comment wait counts only what happens on the
/// item after now. With an active plan the wait belongs to a step: see `wait_on`.
pub fn set_wait(terminals: &dyn Terminals, slug: &str, condition: Option<Condition>) -> Result<()> {
    wait_on(terminals, slug, condition).map(|_| ())
}

/// Sets or removes a wait, and returns the step it blocked or unblocked. With an active plan a
/// wait blocks the current step, unless a step is already blocked on a wait of the same kind,
/// which then waits on the new one instead; removing the wait unblocks the step the plan is
/// stalled on. The project's own wait then follows the plan. Without a plan, or when the wait is
/// on a Claude session or a command, the project waits as such.
pub fn wait_on(
    terminals: &dyn Terminals,
    slug: &str,
    condition: Option<Condition>,
) -> Result<Option<StepId>> {
    let on_session = condition.as_ref().is_some_and(Condition::is_session);
    if let Some(plan) = crate::planning::active(slug).filter(|_| !on_session) {
        let project = store::load(slug)?;
        if project.wait.as_ref().is_some_and(Wait::is_session) {
            store::update(slug, |p| p.wait = None)?;
            if condition.is_none() {
                store::append_journal(slug, "wait removed", "")?;
                crate::planning::sync_wait(slug)?;
                store::commit(&format!("Wait in {slug}"));
                return Ok(None);
            }
        }
        let stamp = Stamp {
            time: Utc::now(),
            author: crate::planning::author(&project),
        };
        let step = match &condition {
            Some(condition) => plan
                .blocked()
                .find(|(_, on, _)| on.same_kind(condition))
                .map(|(step, _, _)| step)
                .or_else(|| plan.current()),
            None => plan.stalled_on(),
        }
        .map(|s| s.id.clone());
        match (condition, &step) {
            (Some(condition), Some(step)) => {
                block_step(
                    terminals,
                    slug,
                    &plan.slug,
                    step.as_str(),
                    condition,
                    &stamp,
                )?;
            }
            (None, Some(step)) => {
                unblock_step(terminals, slug, &plan.slug, step.as_str(), &stamp)?;
            }
            (None, None) if project.wait.is_some() => {
                store::append_journal(slug, "wait removed", "")?;
                store::update(slug, |p| p.wait = None)?;
                store::commit(&format!("Wait in {slug}"));
            }
            _ => {}
        }
        return Ok(step);
    }
    let heading = match &condition {
        Some(c) => format!("waiting on {}", c.describe()),
        None => "wait removed".to_string(),
    };
    store::append_journal(slug, &heading, "")?;
    let condition = condition.map(|c| c.starting_now(&cache::load().items));
    store::update(slug, |p| p.wait = condition.map(Wait::new))?;
    store::commit(&format!("Wait in {slug}"));
    evaluate(terminals, slug);
    Ok(None)
}

/// What to tell the user once a wait on `what` is set: that the project waits, or that only the
/// step does because another step is ready.
pub fn wait_note(slug: &str, what: &str, step: Option<&StepId>) -> Result<String> {
    let project = store::load(slug)?;
    let ready = crate::planning::active(slug).and_then(|p| p.current().map(|s| s.id.clone()));
    Ok(match (step, ready) {
        (Some(step), Some(ready)) if !project.waiting() => format!(
            "Step {step} waits on {what}. {} is still ready, at step {ready}.",
            project.name
        ),
        _ => format!("{} waits on {what}.", project.name),
    })
}

/// Clears what the project waits on when it is met, and tells the user. Returns the reason.
/// With an active plan every blocked step is watched: a met condition puts its step back to do,
/// and the project's wait, when the plan was stalled, is cleared with the reason.
pub fn evaluate(terminals: &dyn Terminals, slug: &str) -> Option<String> {
    let _ = tend_waits(slug);
    let project = store::load(slug).ok()?;
    if let Some(plan) = crate::planning::active(slug) {
        return evaluate_plan(terminals, &project, &plan);
    }
    clear_met_wait(terminals, &project)
}

/// What `condition` should be now, when that differs: free text that names something ctx can
/// watch becomes that, and a wait on any open PR takes in the PRs the project holds now.
fn tended(
    condition: &Condition,
    project: &Project,
    items: &dyn Fn() -> BTreeMap<String, ItemState>,
) -> Option<Condition> {
    let new = match condition {
        Condition::Manual { text } => watched(project, text)?.starting_now(&items()),
        Condition::OpenReviews { .. } => {
            let items = items();
            let mut new = condition.clone();
            let held = |key: &str| project.refs().any(|r| r.key() == key);
            new.follow(&held, &open_reviews(project, &items), &items);
            new
        }
        Condition::Any { of } => {
            let parts: Vec<Option<Condition>> =
                of.iter().map(|c| tended(c, project, items)).collect();
            if parts.iter().all(Option::is_none) {
                return None;
            }
            let parts = of
                .iter()
                .zip(parts)
                .map(|(old, new)| new.unwrap_or(old.clone()));
            wait::any_of(parts)?
        }
        _ => return None,
    };
    (new != *condition).then_some(new)
}

/// What ctx can watch in place of the free text of a wait: the text, without a lead-in such as
/// `waits on`, read as `ctx wait` reads it, when every part of it names an item of the project.
/// `None` for text that says anything else, which stays as the user wrote it.
pub fn watched(project: &Project, text: &str) -> Option<Condition> {
    let words: Vec<String> = wait::waited_for(text)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let condition = parse_wait_as_typed(project, &words).ok()?;
    condition
        .parts()
        .iter()
        .all(|c| c.item().is_some())
        .then_some(condition)
}

/// Keeps what the project and the steps of its plan wait on current before it is checked: see
/// `tended`. A wait typed as free text, in a plan imported from Markdown for one, is watched
/// from now once it names an item of the project.
fn tend_waits(slug: &str) -> Result<()> {
    let project = store::load(slug)?;
    let cached = std::cell::OnceCell::new();
    let items = || cached.get_or_init(|| cache::load().items).clone();
    let tend = |c: &Condition| tended(c, &project, &items);
    let mut noted = Vec::new();
    let mut note = |old: &Condition, new: &Condition| {
        if matches!(old, Condition::Manual { .. }) {
            noted.push(format!("watching for {}", new.describe()));
        }
    };
    let mut saved = false;
    if let Some(plan) = crate::planning::active(slug) {
        let changed: Vec<(StepId, Condition)> = plan
            .blocked()
            .filter_map(|(step, on, _)| {
                let new = tend(on)?;
                note(on, &new);
                Some((step.id.clone(), new))
            })
            .collect();
        if !changed.is_empty() {
            let stamp = Stamp {
                time: Utc::now(),
                author: crate::plan::Author::Ctx,
            };
            crate::plan::storage::update(slug, &plan.slug, &stamp, |p| {
                let mut changes = Vec::new();
                for (id, new) in &changed {
                    if let Some(step) = p.steps.iter_mut().find(|s| s.id == *id)
                        && let crate::plan::StepStatus::Blocked { on, .. } = &mut step.status
                    {
                        *on = new.clone();
                        changes.push(crate::plan::Change::StepBlocked {
                            step: id.clone(),
                            on: new.clone(),
                        });
                    }
                }
                Ok(((), changes))
            })?;
            saved = true;
        }
    }
    let standing = project.wait.as_ref().filter(|w| w.is_waiting());
    if let Some((wait, new)) = standing.and_then(|w| Some((w, tend(&w.condition)?))) {
        // A wait that shows a step's block was noted with the step.
        if wait.step.is_none() {
            note(&wait.condition, &new);
        }
        store::update(slug, |p| {
            if let Some(w) = p.wait.as_mut() {
                w.condition = new;
            }
        })?;
        saved = true;
    }
    for heading in &noted {
        store::append_journal(slug, heading, "")?;
    }
    if saved {
        store::commit(&format!("Wait in {slug}"));
    }
    Ok(())
}

/// How long a wait lasts before ctx asks the user to check on it.
pub const STALE_AFTER_DAYS: i64 = 7;

/// A wait that has lasted long enough that the user should check on it.
#[derive(Debug, Clone, PartialEq)]
pub struct StaleWait {
    /// The step of the active plan that waits, or `None` for the project's own wait.
    pub step: Option<StepId>,
    pub condition: Condition,
    /// When the wait was set, or `None` when the plan did not record it.
    pub since: Option<DateTime<Utc>>,
}

/// The waits of a project that have lasted `STALE_AFTER_DAYS` since they were set, or since the
/// user last said they still stand. A wait with a date ends by itself, and one on a Claude
/// session or a command is about now, so neither is listed. Nothing is for a done project.
pub fn stale_waits(project: &Project, plan: Option<&Plan>, now: DateTime<Utc>) -> Vec<StaleWait> {
    if project.state == State::Done {
        return Vec::new();
    }
    let old = |condition: &Condition, since: Option<DateTime<Utc>>| {
        let from = since.max(project.waits_checked);
        !condition.has_date()
            && !condition.is_session()
            && from.is_none_or(|t| (now - t).num_days() >= STALE_AFTER_DAYS)
    };
    let steps = plan
        .into_iter()
        .flat_map(Plan::blocked)
        .map(|(step, on, since)| StaleWait {
            step: Some(step.id.clone()),
            condition: on.clone(),
            since,
        });
    let own = project
        .wait
        .as_ref()
        .filter(|w| w.is_waiting() && w.step.is_none())
        .map(|w| StaleWait {
            step: None,
            condition: w.condition.clone(),
            since: Some(w.set),
        });
    own.into_iter()
        .chain(steps)
        .filter(|w| old(&w.condition, w.since))
        .collect()
}

/// Records that the user looked at the project's long waits and they still stand, so ctx asks
/// again only after another `STALE_AFTER_DAYS`.
pub fn keep_waiting(slug: &str) -> Result<()> {
    store::update(slug, |p| p.waits_checked = Some(Utc::now()))?;
    store::commit(&format!("Wait in {slug}"));
    Ok(())
}

/// Adds `condition` to what the project waits on now, so the first of them to be met ends the
/// wait. Returns the step `wait_on` blocked and the whole condition.
pub fn wait_also(
    terminals: &dyn Terminals,
    slug: &str,
    condition: Condition,
) -> Result<(Option<StepId>, Condition)> {
    let standing = store::load(slug)?
        .wait
        .filter(Wait::is_waiting)
        .map(|w| w.condition);
    let all = wait::any_of(standing.into_iter().chain([condition]))
        .ok_or_else(|| anyhow::anyhow!("say what to wait on"))?;
    let step = wait_on(terminals, slug, Some(all.clone()))?;
    Ok((step, all))
}

/// The project each of `items` most likely belongs to, by item key, for the items with exactly
/// one such project: one that holds an item linked to it, or else one whose work items, branches
/// or item titles name the same work item number as it does. Done projects are left out.
pub fn suggest_projects(
    items: &[ItemRef],
    projects: &[Project],
    cache: &BTreeMap<String, ItemState>,
) -> HashMap<String, String> {
    type Slugs<'a> = BTreeSet<&'a str>;
    let state = |i: &ItemRef| cache.get(&i.key());
    let named = |i: &ItemRef| -> Vec<u64> {
        let own = match i {
            ItemRef::WorkItem { id } => Some(*id),
            _ => None,
        };
        let branch = match i {
            ItemRef::Branch { branch, .. } => branch.as_str(),
            _ => "",
        };
        let title = state(i).map_or("", |s| s.title.as_str());
        let found = work_item_numbers(branch).chain(work_item_numbers(title));
        own.into_iter().chain(found).collect()
    };
    let mut holders: HashMap<String, Slugs> = HashMap::new();
    let mut linked: HashMap<String, Slugs> = HashMap::new();
    let mut numbers: HashMap<u64, Slugs> = HashMap::new();
    for p in projects.iter().filter(|p| p.state != State::Done) {
        let slug = p.slug.as_str();
        for r in p.refs() {
            holders.entry(r.key()).or_default().insert(slug);
            for related in state(r).into_iter().flat_map(|s| &s.related) {
                linked.entry(related.key()).or_default().insert(slug);
            }
            for n in named(r) {
                numbers.entry(n).or_default().insert(slug);
            }
        }
    }
    let suggest = |item: &ItemRef| -> Option<String> {
        let mut found: Slugs = linked.get(&item.key()).cloned().unwrap_or_default();
        for related in state(item).into_iter().flat_map(|s| &s.related) {
            found.extend(holders.get(&related.key()).into_iter().flatten());
        }
        if found.is_empty() {
            let by_number = named(item).into_iter().filter_map(|n| numbers.get(&n));
            found = by_number.flatten().copied().collect();
        }
        let mut found = found.into_iter();
        match (found.next(), found.next()) {
            (Some(only), None) => Some(only.to_string()),
            _ => None,
        }
    };
    items
        .iter()
        .filter_map(|item| Some((item.key(), suggest(item)?)))
        .collect()
}

/// The project `suggest_projects` finds for one item.
pub fn suggest_project(
    item: &ItemRef,
    projects: &[Project],
    cache: &BTreeMap<String, ItemState>,
) -> Option<String> {
    suggest_projects(std::slice::from_ref(item), projects, cache).remove(&item.key())
}

/// Adds each of `filed`, an item and the slug of a project, to its project, and returns how
/// many were added.
pub fn add_items(filed: Vec<(String, ItemRef)>) -> Result<usize> {
    let mut added = 0;
    for (slug, item) in filed {
        if add_item(&slug, item)? {
            added += 1;
        }
    }
    Ok(added)
}

/// The numbers in `text` long enough to be work item numbers: five digits or more.
fn work_item_numbers(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|run| run.len() >= 5)
        .filter_map(|run| run.parse().ok())
}

/// Clears the project's own wait when it is met, and tells the user. Returns the reason.
fn clear_met_wait(terminals: &dyn Terminals, project: &Project) -> Option<String> {
    let slug = project.slug.as_str();
    let wait = project.wait.as_ref().filter(|w| w.is_waiting())?;
    let reason = wait::check(wait, &cache::load().items, &store::events(slug), Utc::now())?;
    let cleared = Cleared {
        at: Utc::now(),
        reason: reason.clone(),
    };
    store::update(slug, |p| {
        if let Some(w) = p.wait.as_mut() {
            w.cleared = Some(cleared);
        }
    })
    .ok()?;
    let _ = store::append_journal(slug, &format!("ready: {reason}"), "");
    store::commit(&format!("Ready {slug}"));
    terminals.message(&format!("ctx · {}: {reason}", project.name));
    Some(reason)
}

fn evaluate_plan(terminals: &dyn Terminals, project: &Project, plan: &Plan) -> Option<String> {
    let slug = project.slug.as_str();
    let mut session_reason = None;
    if project.wait.as_ref().is_some_and(Wait::is_session) {
        session_reason = clear_met_wait(terminals, project);
        if session_reason.is_some() {
            // A plan stalled meanwhile shows what it waits on again.
            let _ = crate::planning::sync_wait(slug);
        }
    }
    let project = &store::load(slug).ok()?;
    let items = cache::load().items;
    let events = store::events(slug);
    let now = Utc::now();
    let met: Vec<(StepId, String, String)> = plan
        .blocked()
        .filter_map(|(step, on, since)| {
            let wait = Wait::on_step(step.id.clone(), on.clone(), since);
            let reason = wait::check(&wait, &items, &events, now)?;
            Some((step.id.clone(), step.title.clone(), reason))
        })
        .collect();
    let Some((_, _, first)) = met.first().cloned() else {
        return session_reason;
    };
    let stalled = plan.stalled_on().map(|s| s.id.clone());
    let frees_stall = met.iter().any(|(id, _, _)| Some(id) == stalled.as_ref());
    let plan_waits = project.wait.as_ref().is_some_and(|w| !w.is_session());
    if frees_stall && project.waiting() && plan_waits {
        let cleared = Cleared {
            at: now,
            reason: first.clone(),
        };
        store::update(slug, |p| {
            if let Some(w) = p.wait.as_mut() {
                w.cleared = Some(cleared);
            }
        })
        .ok()?;
    }
    let stamp = Stamp {
        time: now,
        author: crate::plan::Author::Ctx,
    };
    let ids: Vec<StepId> = met.iter().map(|(id, _, _)| id.clone()).collect();
    crate::planning::change(slug, &plan.slug, &stamp, |p| {
        let mut changes = Vec::new();
        for id in &ids {
            changes.extend(p.unblock(id)?);
        }
        Ok(((), changes))
    })
    .ok()?;
    for (id, title, reason) in &met {
        let _ = store::append_journal(
            slug,
            &format!("ready: {reason}; step {id} {title} unblocked"),
            "",
        );
        terminals.message(&format!(
            "ctx · {}: {reason}; step {id} {title} unblocked",
            project.name
        ));
    }
    store::commit(&format!("Ready {slug}"));
    Some(first)
}

/// Blocks a step of a plan on a condition, which counts only what happens on an item from now.
/// ctx watches the step and unblocks it when the condition is met, and the project waits on it
/// while no step is ready. Returns the plan, the step and whether the project now waits on it.
pub fn block_step(
    _terminals: &dyn Terminals,
    slug: &str,
    plan: &str,
    step: &str,
    condition: Condition,
    stamp: &Stamp,
) -> Result<(Plan, StepId, bool)> {
    let condition = condition.starting_now(&cache::load().items);
    let (plan, id) = crate::planning::change(slug, plan, stamp, |p| {
        let id = p.find_step(step)?;
        let changes = p.block(&id, condition.clone())?;
        Ok((id, changes))
    })?;
    let waits = store::load(slug)?
        .wait
        .is_some_and(|w| w.is_waiting() && w.step.as_ref() == Some(&id));
    Ok((plan, id, waits))
}

/// Unblocks a step of a plan. Returns the plan, the step and whether the project's wait, which
/// was the step's, went with it.
pub fn unblock_step(
    _terminals: &dyn Terminals,
    slug: &str,
    plan: &str,
    step: &str,
    stamp: &Stamp,
) -> Result<(Plan, StepId, bool)> {
    let id = crate::planning::active(slug)
        .filter(|p| p.slug == plan)
        .map(|p| p.find_step(step))
        .transpose()?;
    let was_ours = |p: &Project| {
        p.wait
            .as_ref()
            .is_some_and(|w| w.is_waiting() && w.step.is_some() && w.step == id)
    };
    let before = was_ours(&store::load(slug)?);
    let (plan, id) = crate::planning::change(slug, plan, stamp, |p| {
        let id = p.find_step(step)?;
        let changes = p.unblock(&id)?;
        Ok((id, changes))
    })?;
    let removed = before && !was_ours(&store::load(slug)?);
    Ok((plan, id, removed))
}

pub fn add_item(slug: &str, item: ItemRef) -> Result<bool> {
    let project = store::load(slug)?;
    if project.has(&item) {
        return Ok(false);
    }
    store::append_journal(slug, &format!("added {}", item.describe()), "")?;
    store::update(slug, |p| {
        p.dismissed.retain(|k| *k != item.key());
        p.items.push(Entry {
            added: Utc::now(),
            item,
        });
    })?;
    reindex_project(slug);
    Ok(true)
}

/// Takes the item with `key` off the project and returns it. ctx no longer suggests it or adds it
/// by itself; `add_item` puts it back. An item the project waits on stays, because ctx fetches
/// only the items projects hold, so the wait would never be met.
pub fn remove_item(slug: &str, key: &str) -> Result<ItemRef> {
    let project = store::load(slug)?;
    let Some(item) = project.refs().find(|r| r.key() == key).cloned() else {
        bail!("{slug} does not hold {key}");
    };
    let on_item = |c: &Condition| c.requires(key);
    if let Some(plan) = crate::planning::active(slug)
        && let Some((step, _, _)) = plan.blocked().find(|(_, on, _)| on_item(on))
    {
        bail!(
            "step {} of {slug}'s plan waits on {}; unblock the step first",
            step.id,
            item.describe()
        );
    }
    if project
        .wait
        .as_ref()
        .is_some_and(|w| w.is_waiting() && on_item(&w.condition))
    {
        bail!("{slug} waits on {}; remove the wait first", item.describe());
    }
    store::append_journal(slug, &format!("removed {}", item.describe()), "")?;
    let turned_down = std::iter::once(key.to_string())
        .chain(tracked_branch(&item).map(|b| b.key()))
        .collect::<std::collections::BTreeSet<_>>();
    store::update(slug, |p| {
        p.items.retain(|e| e.item.key() != key);
        p.dismissed.retain(|k| !turned_down.contains(k));
        p.dismissed.extend(turned_down);
    })?;
    store::commit(&format!("Remove {} from {slug}", item.label()));
    reindex_project(slug);
    Ok(item)
}

/// The project's item that `input` names: the one `parsed` stands for, or the only one with that
/// label or key. Unlike `find_item` it never matches part of a number, so a removal cannot take
/// the wrong item.
pub fn held_item(project: &Project, parsed: Option<&ItemRef>, input: &str) -> Result<ItemRef> {
    if let Some(parsed) = parsed
        && let Some(held) = project.refs().find(|r| same_item(r, parsed))
    {
        return Ok(held.clone());
    }
    let input = input.trim();
    let named: Vec<&ItemRef> = project
        .refs()
        .filter(|r| r.key() == input || r.label().eq_ignore_ascii_case(input))
        .collect();
    match named[..] {
        [item] => Ok(item.clone()),
        [] => bail!("{} does not hold {input}", project.slug),
        _ => {
            let keys: Vec<String> = named.iter().map(|r| r.key()).collect();
            bail!(
                "{} holds several items named {input}; give one of {}",
                project.slug,
                keys.join(", ")
            )
        }
    }
}

pub fn dismiss(slug: &str, key: &str) -> Result<()> {
    store::update(slug, |p| {
        if !p.dismissed.iter().any(|k| k == key) {
            p.dismissed.push(key.to_string());
        }
    })?;
    Ok(())
}

/// The Left off note for `text`, naming the active plan's current step. Empty text is none.
fn left_off(text: &str, plan: Option<&Plan>) -> Option<store::LeftOff> {
    let text = text.trim();
    (!text.is_empty()).then(|| store::LeftOff {
        time: Utc::now(),
        text: text.to_string(),
        plan: plan.map(|p| p.slug.clone()),
        step: plan.and_then(Plan::current).map(|s| s.id.clone()),
    })
}

/// Rewrites where the user left off. Empty text removes the note.
pub fn set_left_off(slug: &str, text: &str) -> Result<()> {
    let plan = crate::planning::active(slug);
    let note = left_off(text, plan.as_ref());
    store::update(slug, |p| {
        if let Some(h) = p.handoff.as_mut() {
            h.left_off = text.trim().to_string();
        }
        p.left_off = note;
    })?;
    store::commit(&format!("Edit where {slug} left off"));
    reindex_project(slug);
    Ok(())
}

/// Sets what to do next: adds a step to the active plan after the step in progress, or rewrites
/// the next step of a project with no plan.
pub fn set_next(slug: &str, text: &str, stamp: &Stamp) -> Result<()> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        bail!("say what to do next");
    }
    match crate::planning::active(slug) {
        Some(plan) => {
            crate::planning::change(slug, &plan.slug, stamp, |p| p.add_next(&text, ""))?;
            Ok(())
        }
        None => set_handoff(slug, &store::load(slug)?.written_doing(), &text),
    }
}

/// Rewrites what the user is doing and the next step. The last handoff takes the same text, so
/// a field cleared here stays clear rather than showing the handoff's text again.
pub fn set_handoff(slug: &str, doing: &str, next: &str) -> Result<()> {
    let (doing, next) = (doing.trim().to_string(), next.trim().to_string());
    store::update(slug, |p| {
        if let Some(h) = p.handoff.as_mut() {
            h.doing = doing.clone();
            h.next = next.clone();
        }
        p.doing = doing;
        p.next = next;
    })?;
    store::commit(&format!("Edit the handoff of {slug}"));
    reindex_project(slug);
    Ok(())
}

pub fn capture(slug: &str, title: &str, source: &str, link: &str, body: &str) -> Result<PathBuf> {
    let title = if title.trim().is_empty() {
        crate::item::snippet(body).chars().take(60).collect()
    } else {
        title.trim().to_string()
    };
    let path = store::write_note(slug, &title, source, link.trim(), body)?;
    reindex_project(slug);
    Ok(path)
}

/// Creates a project. Inside a git repository the project starts there, and the current branch
/// becomes its first item unless it is the default branch.
pub fn create(name: &str, cwd: &Path) -> Result<Project> {
    let repo = forge::git::repo_root(cwd).ok();
    let project = store::create(
        name,
        Some(repo.clone().unwrap_or_else(|| cwd.to_path_buf())),
    )?;
    if let Some(repo) = repo {
        if let Ok(branch) = forge::git::current_branch(&repo) {
            if !matches!(branch.as_str(), "master" | "main" | "develop") {
                add_item(&project.slug, ItemRef::Branch { repo, branch })?;
            }
        }
    }
    // A new project goes to the top of the order.
    let _ = order::add_to_top(&project.slug);
    store::commit(&format!("Create {}", project.slug));
    reindex_project(&project.slug);
    store::load(&project.slug)
}

/// Whether two items name the same thing. A branch matches the same branch checked out in any
/// worktree of its repository.
pub fn same_item(a: &ItemRef, b: &ItemRef) -> bool {
    if a.key() == b.key() {
        return true;
    }
    match (a, b) {
        (
            ItemRef::Branch {
                repo: repo_a,
                branch: a,
            },
            ItemRef::Branch {
                repo: repo_b,
                branch: b,
            },
        ) => {
            a == b
                && matches!(
                    (forge::git::common_dir(repo_a), forge::git::common_dir(repo_b)),
                    (Ok(x), Ok(y)) if x == y
                )
        }
        _ => false,
    }
}

/// How `ctx update` found the projects it writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The projects list one of the items.
    Listed,
    /// One of the projects' items is linked to one of the items.
    Linked,
    /// No project holds the items, so they go to the session's project, or the one named.
    Current,
}

/// The projects that are not done and that an update about `items` belongs to: those that list
/// one of the items, else those holding an item linked to one, else `current`.
pub fn projects_for(
    projects: &[Project],
    items: &[ItemRef],
    cache: &BTreeMap<String, ItemState>,
    current: Option<&str>,
) -> Option<(Found, Vec<String>)> {
    let open: Vec<&Project> = projects.iter().filter(|p| p.state != State::Done).collect();
    let pick = |test: &dyn Fn(&ItemRef) -> bool| -> Vec<String> {
        open.iter()
            .filter(|p| p.refs().any(test))
            .map(|p| p.slug.clone())
            .collect()
    };
    let listed = pick(&|r| items.iter().any(|i| same_item(r, i)));
    if !listed.is_empty() {
        return Some((Found::Listed, listed));
    }
    let related = |item: &ItemRef| {
        cache
            .get(&item.key())
            .map(|s| s.related.clone())
            .unwrap_or_default()
    };
    let linked = pick(&|r| {
        items.iter().any(|i| {
            related(r).iter().any(|x| same_item(x, i)) || related(i).iter().any(|x| same_item(x, r))
        })
    });
    if !linked.is_empty() {
        return Some((Found::Linked, linked));
    }
    let current = current.filter(|slug| open.iter().any(|p| p.slug == *slug))?;
    Some((Found::Current, vec![current.to_string()]))
}

/// Writes Claude's summary of its work to the project's journal, adds `add` to the project, and
/// commits. Returns the items that were new to the project.
pub fn record_update(
    slug: &str,
    items: &[ItemRef],
    message: &str,
    add: &[ItemRef],
) -> Result<Vec<ItemRef>> {
    if !message.trim().is_empty() {
        let labels: Vec<String> = items.iter().map(ItemRef::label).collect();
        store::append_journal(slug, &format!("Claude: {}", labels.join(", ")), message)?;
    }
    let mut added = Vec::new();
    for item in add {
        if add_item(slug, item.clone())? {
            added.push(item.clone());
        }
    }
    reindex_project(slug);
    store::commit(&format!("Update {slug} from Claude"));
    Ok(added)
}

/// The main checkout of the repository that has `trees`, or `tree` itself when the repository is
/// bare.
fn main_checkout(trees: &[forge::git::Worktree], tree: &Path) -> PathBuf {
    trees
        .first()
        .map(|main| main.path.clone())
        .filter(|main| main.join(".git").exists())
        .unwrap_or_else(|| tree.to_path_buf())
}

/// The form in which `track_worktree` would add this branch.
fn tracked_branch(item: &ItemRef) -> Option<ItemRef> {
    let ItemRef::Branch { repo, branch } = item else {
        return None;
    };
    let trees = forge::git::worktrees(repo).ok()?;
    Some(ItemRef::Branch {
        repo: main_checkout(&trees, repo),
        branch: branch.clone(),
    })
}

/// The branch checked out in `dir` when `dir` is in a linked worktree, stored against the
/// repository's main checkout so that it outlives the worktree. None for a main checkout, a
/// detached HEAD, or a directory outside git.
pub fn worktree_branch(dir: &Path) -> Option<ItemRef> {
    let here = forge::git::repo_root(dir).ok()?;
    let here = here.canonicalize().unwrap_or(here);
    let trees = forge::git::worktrees(&here).ok()?;
    let (_, linked) = trees.split_first()?;
    let tree = linked
        .iter()
        .find(|w| w.path.canonicalize().unwrap_or_else(|_| w.path.clone()) == here)?;
    Some(ItemRef::Branch {
        repo: main_checkout(&trees, &tree.path),
        branch: tree.branch.clone()?,
    })
}

/// Adds the branch of the worktree Claude works in at `dir` to the project, unless the
/// project is done, already holds that branch, or had it removed by the user. Returns the branch
/// when it was added.
pub fn track_worktree(slug: &str, dir: &Path) -> Result<Option<ItemRef>> {
    let project = store::load(slug)?;
    if project.state == State::Done {
        return Ok(None);
    }
    let Some(branch) = worktree_branch(dir) else {
        return Ok(None);
    };
    if project.dismissed.contains(&branch.key())
        || project.refs().any(|item| same_item(item, &branch))
    {
        return Ok(None);
    }
    add_item(slug, branch.clone())?;
    store::commit(&format!("Add Claude's worktree branch to {slug}"));
    Ok(Some(branch))
}

/// Items related to the project's items that are neither in the project nor turned down.
pub fn suggestions(
    project: &Project,
    items: &BTreeMap<String, ItemState>,
) -> Vec<(ItemRef, String)> {
    let mut found: Vec<(ItemRef, String)> = Vec::new();
    for item in project.refs() {
        let Some(state) = items.get(&item.key()) else {
            continue;
        };
        for related in &state.related {
            let key = related.key();
            if project.has(related)
                || project.dismissed.contains(&key)
                || found.iter().any(|(r, _)| r.key() == key)
            {
                continue;
            }
            found.push((related.clone(), item.label()));
        }
    }
    found
}

/// The project's open PRs and MRs, each as its key and label. One that ctx has not fetched yet
/// counts as open.
pub fn open_reviews(
    project: &Project,
    items: &std::collections::BTreeMap<String, crate::item::ItemState>,
) -> Vec<(String, String)> {
    project
        .refs()
        .filter(|r| r.is_review() && items.get(&r.key()).is_none_or(|s| s.open))
        .map(|r| (r.key(), r.label()))
        .collect()
}

/// Reads the shell form of a wait for `project`: one or more conditions with `or` between them,
/// the first of which to be met clears the wait. Each is what `wait::parse_shell` takes, with
/// items named as `find_item` takes them, or `prs` for activity on any open PR or MR of the
/// project. Free text keeps its `or`, unless after a lead-in such as `waits on` it reads as
/// something ctx can watch: see `watched`.
pub fn parse_wait(project: &Project, args: &[String]) -> Result<Condition, String> {
    let parsed = parse_wait_as_typed(project, args)?;
    Ok(match &parsed {
        Condition::Manual { text } => watched(project, text).unwrap_or(parsed),
        _ => parsed,
    })
}

fn parse_wait_as_typed(project: &Project, args: &[String]) -> Result<Condition, String> {
    let alternatives: Vec<&[String]> = args.split(|word| word.eq_ignore_ascii_case("or")).collect();
    if alternatives.len() < 2 || alternatives.iter().any(|words| words.is_empty()) {
        return parse_one_wait(project, args);
    }
    let conditions = alternatives
        .into_iter()
        .map(|words| parse_one_wait(project, words))
        .collect::<Result<Vec<_>, _>>()?;
    if conditions
        .iter()
        .all(|c| matches!(c, Condition::Manual { .. }))
    {
        return Ok(Condition::Manual {
            text: args.join(" "),
        });
    }
    wait::any_of(conditions).ok_or_else(|| "say what to wait on".to_string())
}

fn parse_one_wait(project: &Project, args: &[String]) -> Result<Condition, String> {
    if wait::asks_any_review(args) {
        let reviews = open_reviews(project, &cache::load().items);
        if reviews.is_empty() {
            return Err(format!("{} has no open PR or MR to watch", project.name));
        }
        return Ok(wait::open_reviews(reviews));
    }
    wait::parse_shell(args, |arg| find_item(project, arg))
}

/// Finds a project item by any form `ctx link` takes without a repository, such as `pr:123` or
/// its URL, or by its label, key, or the number in it, and returns its key and
/// label.
pub fn find_item(project: &Project, arg: &str) -> Option<(String, String)> {
    let named = crate::item::parse_ref(arg).map(|r| r.key());
    if let Some(r) = project.refs().find(|r| Some(r.key()) == named) {
        return Some((r.key(), r.label()));
    }
    let arg = arg.trim().to_lowercase();
    let digits: String = arg.chars().filter(|c| c.is_ascii_digit()).collect();
    project
        .refs()
        .find(|r| {
            let label = r.label().to_lowercase();
            label == arg
                || r.key().to_lowercase() == arg
                || (!digits.is_empty()
                    && label.ends_with(&digits)
                    && label.contains(arg.trim_start_matches(['#', '!'])))
        })
        .map(|r| (r.key(), r.label()))
}

/// The project's Claude session that `query` names, by the start of its ID or by its name, and
/// its process when it runs.
pub fn find_claude(
    cfg: &Config,
    project: &Project,
    query: &str,
) -> Result<(ClaudeSession, Option<LiveSession>)> {
    let live = live::sessions(&claude_config_dirs(
        cfg.claude.config_path(),
        std::slice::from_ref(project),
    ));
    let matches: Vec<&ClaudeSession> = project
        .claude_sessions
        .iter()
        .filter(|s| {
            s.id.starts_with(query)
                || s.name.as_deref() == Some(query)
                || live.get(&s.id).and_then(|l| l.name.as_deref()) == Some(query)
        })
        .collect();
    let session = match matches.as_slice() {
        [one] => (*one).clone(),
        [] => bail!("{} has no Claude session matching {query}", project.name),
        _ => bail!(
            "{query} matches more than one Claude session in {}",
            project.name
        ),
    };
    let running = live.get(&session.id).cloned();
    Ok((session, running))
}

/// Writes an empty note to fill in, and returns its path.
pub fn new_note(slug: &str, title: &str) -> Result<PathBuf> {
    let path = store::new_note_path(
        slug,
        if title.trim().is_empty() {
            "note"
        } else {
            title
        },
    );
    let note = Note {
        path: path.clone(),
        title: title.trim().to_string(),
        source: "local".into(),
        link: String::new(),
        captured: Utc::now(),
        body: String::new(),
    };
    store::write_atomic(&path, store::note_text(&note).as_bytes())?;
    Ok(path)
}

/// Removes a note left empty, and indexes the rest.
pub fn finish_note(slug: &str, path: &Path) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if store::parse_note(path, &text).body.trim().is_empty() {
        let _ = std::fs::remove_file(path);
    }
    reindex_project(slug);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Tone;
    use crate::plan::StepStatus;
    use crate::store::testing::TempHome;

    /// A front end with no terminals that keeps the messages it is asked to show.
    #[derive(Default)]
    struct Quiet {
        messages: std::cell::RefCell<Vec<String>>,
    }

    impl Terminals for Quiet {
        fn current_workspace(&self) -> Option<String> {
            None
        }
        fn current_terminal(&self) -> Option<String> {
            None
        }
        fn is_open(&self, _: &Project) -> bool {
            false
        }
        fn open(&self, _: &Project) -> Result<()> {
            Ok(())
        }
        fn show(&self, _: &Project, _: Option<&str>) -> Result<()> {
            Ok(())
        }
        fn show_home(&self) -> Result<()> {
            Ok(())
        }
        fn close(&self, _: &Project) -> Result<()> {
            Ok(())
        }
        fn layout(&self, _: &Project) -> Option<Vec<crate::store::Window>> {
            None
        }
        fn message(&self, text: &str) {
            self.messages.borrow_mut().push(text.to_string());
        }
        fn type_line(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn workspace_of(&self, _: &str) -> Option<String> {
            None
        }
        fn running(&self) -> bool {
            true
        }
    }

    fn plan_of_two() -> Plan {
        let mut plan = Plan::new("Ship", crate::plan::PlanStatus::Active);
        plan.add("Build", "", crate::plan::Position::Last).unwrap();
        plan.add("Release", "", crate::plan::Position::Last)
            .unwrap();
        plan
    }

    fn user() -> Stamp {
        Stamp {
            time: Utc::now(),
            author: crate::plan::Author::User,
        }
    }

    fn make_test() -> Condition {
        Condition::Command {
            label: "make test".into(),
        }
    }

    fn step_status(slug: &str, step: usize) -> StepStatus {
        crate::planning::active(slug).unwrap().steps[step]
            .status
            .clone()
    }

    fn manual(text: &str) -> Condition {
        Condition::Manual { text: text.into() }
    }

    fn command_ran(slug: &str) {
        store::record_event(
            slug,
            &crate::wait::Event {
                time: Utc::now() + chrono::Duration::seconds(1),
                kind: crate::wait::EventKind::CommandExit,
                terminal: None,
                session: None,
                detail: "0".into(),
            },
        )
        .unwrap();
    }

    fn wait_step(slug: &str) -> Option<String> {
        store::load(slug)
            .unwrap()
            .wait
            .filter(Wait::is_waiting)
            .and_then(|w| w.step)
            .map(|s| s.to_string())
    }

    #[test]
    fn a_blocked_step_does_not_make_the_project_wait_while_another_step_is_ready() {
        let _home = TempHome::new("ops-step-wait");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        let (_, id, waits) =
            block_step(&terminals, "work", &plan.slug, "s1", make_test(), &user()).unwrap();
        assert_eq!(id.as_str(), "s1");
        assert!(!waits);
        assert!(!store::load("work").unwrap().waiting());
        assert_eq!(evaluate(&terminals, "work"), None);
        command_ran("work");
        assert!(evaluate(&terminals, "work").is_some());
        assert_eq!(step_status("work", 0), StepStatus::Todo);
        let messages = terminals.messages.borrow();
        assert!(
            messages
                .last()
                .unwrap()
                .ends_with("step s1 Build unblocked"),
            "{messages:?}"
        );
    }

    #[test]
    fn steps_blocked_on_different_conditions_are_each_watched() {
        let _home = TempHome::new("ops-step-two-waits");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        block_step(
            &terminals,
            "work",
            &plan.slug,
            "s1",
            manual("jdoe's review"),
            &user(),
        )
        .unwrap();
        block_step(&terminals, "work", &plan.slug, "s2", make_test(), &user()).unwrap();
        assert_eq!(wait_step("work").as_deref(), Some("s1"));
        command_ran("work");
        assert!(evaluate(&terminals, "work").is_some());
        assert!(matches!(step_status("work", 0), StepStatus::Blocked { .. }));
        assert_eq!(step_status("work", 1), StepStatus::Todo);
    }

    #[test]
    fn meeting_the_stalled_step_clears_the_project_wait_with_the_reason() {
        let _home = TempHome::new("ops-step-stall-cleared");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        block_step(&terminals, "work", &plan.slug, "s1", make_test(), &user()).unwrap();
        let (_, _, waits) = block_step(
            &terminals,
            "work",
            &plan.slug,
            "s2",
            manual("jdoe"),
            &user(),
        )
        .unwrap();
        assert!(!waits, "the project waits on s1, the first blocked step");
        assert_eq!(wait_step("work").as_deref(), Some("s1"));
        command_ran("work");
        let reason = evaluate(&terminals, "work").unwrap();
        let project = store::load("work").unwrap();
        assert_eq!(project.cleared(), Some(reason.as_str()));
        assert!(!project.waiting());
    }

    #[test]
    fn with_a_plan_a_wait_blocks_the_current_step() {
        let _home = TempHome::new("ops-wait-on-step");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        crate::planning::change("work", &plan.slug, &user(), |p| {
            Ok(((), p.start(&p.find_step("s2")?)?))
        })
        .unwrap();
        let step = wait_on(&terminals, "work", Some(manual("jdoe's review"))).unwrap();
        assert_eq!(step.unwrap().as_str(), "s2");
        assert!(matches!(step_status("work", 1), StepStatus::Blocked { .. }));
        assert!(!store::load("work").unwrap().waiting(), "s1 is still ready");
    }

    #[test]
    fn waiting_on_claude_or_a_command_leaves_the_plan_alone() {
        let _home = TempHome::new("ops-wait-session");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        crate::planning::change("work", &plan.slug, &user(), |p| {
            Ok(((), p.start(&p.find_step("s1")?)?))
        })
        .unwrap();
        assert_eq!(
            wait_on(&terminals, "work", Some(make_test())).unwrap(),
            None
        );
        assert_eq!(step_status("work", 0), StepStatus::Doing);
        assert!(store::load("work").unwrap().waiting());

        // Claude changes the plan while it works, which keeps the wait.
        crate::planning::change("work", &plan.slug, &user(), |p| {
            Ok(((), p.note(&p.find_step("s1")?, "a dead end", &user())?))
        })
        .unwrap();
        assert!(store::load("work").unwrap().waiting());

        command_ran("work");
        assert!(evaluate(&terminals, "work").is_some());
        assert!(!store::load("work").unwrap().waiting());
        assert_eq!(step_status("work", 0), StepStatus::Doing);
    }

    #[test]
    fn a_wait_on_claude_does_not_block_the_first_step_of_the_plan_it_writes() {
        let _home = TempHome::new("ops-wait-session-plan");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let claude = Condition::Claude { terminal: None };
        set_wait(&terminals, "work", Some(claude)).unwrap();
        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        assert_eq!(step_status("work", 0), StepStatus::Todo);
    }

    #[test]
    fn a_wait_on_several_with_claude_among_them_leaves_the_plan_alone() {
        let _home = TempHome::new("ops-wait-several-session");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        let several = wait::any_of([claude_stops(), manual("jdoe")]).unwrap();
        assert_eq!(wait_on(&terminals, "work", Some(several)).unwrap(), None);
        assert_eq!(step_status("work", 0), StepStatus::Todo);
        assert!(store::load("work").unwrap().waiting());

        let without = wait::any_of([manual("kim"), manual("jdoe")]).unwrap();
        let blocked = wait_on(&terminals, "work", Some(without)).unwrap();
        assert_eq!(blocked.map(|s| s.to_string()).as_deref(), Some("s1"));
    }

    #[test]
    fn a_stalled_plan_waits_on_its_step_again_once_the_command_exits() {
        let _home = TempHome::new("ops-wait-session-stalled");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        for (step, on) in [("s1", "jdoe"), ("s2", "kim")] {
            block_step(&terminals, "work", &plan.slug, step, manual(on), &user()).unwrap();
        }
        wait_on(&terminals, "work", Some(make_test())).unwrap();
        assert_eq!(wait_step("work"), None);
        command_ran("work");
        assert!(evaluate(&terminals, "work").is_some());
        assert_eq!(wait_step("work").as_deref(), Some("s1"));

        // Removing the wait on a command leaves the steps blocked.
        wait_on(&terminals, "work", Some(claude_stops())).unwrap();
        assert_eq!(wait_on(&terminals, "work", None).unwrap(), None);
        assert_eq!(wait_step("work").as_deref(), Some("s1"));
    }

    #[test]
    fn the_note_for_a_wait_says_when_another_step_is_ready() {
        let _home = TempHome::new("ops-wait-note");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        let note = || {
            let step = wait_on(&terminals, "work", Some(manual("jdoe"))).unwrap();
            wait_note("work", "jdoe", step.as_ref()).unwrap()
        };
        assert_eq!(
            note(),
            "Step s1 waits on jdoe. Work is still ready, at step s2."
        );
        crate::planning::change("work", "ship", &user(), |p| {
            Ok(((), p.block(&p.find_step("s2")?, manual("kim"))?))
        })
        .unwrap();
        assert_eq!(
            wait_note("work", "kim", None).unwrap(),
            "Work waits on kim."
        );
    }

    fn claude_stops() -> Condition {
        Condition::Claude { terminal: None }
    }

    #[test]
    fn a_second_time_wait_replaces_the_first_instead_of_blocking_another_step() {
        let _home = TempHome::new("ops-wait-same-kind");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        let soon = Condition::Until {
            at: Utc::now() + chrono::Duration::hours(1),
        };
        let later = Condition::Until {
            at: Utc::now() + chrono::Duration::days(1),
        };
        let first = wait_on(&terminals, "work", Some(soon)).unwrap();
        assert_eq!(first.unwrap().as_str(), "s1");
        let second = wait_on(&terminals, "work", Some(later.clone())).unwrap();
        assert_eq!(second.unwrap().as_str(), "s1");
        assert!(matches!(step_status("work", 0), StepStatus::Blocked { on, .. } if on == later));
        assert_eq!(step_status("work", 1), StepStatus::Todo);
        let plan = crate::planning::active("work").unwrap();
        assert_eq!(plan.blocked().count(), 1);
    }

    #[test]
    fn unblocking_the_stalled_step_removes_the_wait_it_set() {
        let _home = TempHome::new("ops-step-unblock");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        block_step(&terminals, "work", &plan.slug, "s1", make_test(), &user()).unwrap();
        block_step(
            &terminals,
            "work",
            &plan.slug,
            "s2",
            manual("jdoe"),
            &user(),
        )
        .unwrap();
        let (_, _, cleared) = unblock_step(&terminals, "work", &plan.slug, "s1", &user()).unwrap();
        assert!(cleared);
        assert!(!store::load("work").unwrap().waiting());
        assert_eq!(step_status("work", 0), StepStatus::Todo);
    }

    #[test]
    fn finishing_the_stalled_step_moves_the_wait_to_the_next_blocked_one() {
        let _home = TempHome::new("ops-step-done-wait");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        block_step(&terminals, "work", &plan.slug, "s1", make_test(), &user()).unwrap();
        block_step(
            &terminals,
            "work",
            &plan.slug,
            "s2",
            manual("jdoe"),
            &user(),
        )
        .unwrap();
        crate::planning::change("work", &plan.slug, &user(), |p| {
            Ok(((), p.done(&p.find_step("s1")?, "checked")?))
        })
        .unwrap();
        assert_eq!(wait_step("work").as_deref(), Some("s2"));
        let project = store::load("work").unwrap();
        assert_eq!(project.wait.unwrap().condition.describe(), "jdoe");
    }

    #[test]
    fn a_wait_set_before_the_plan_moves_onto_the_current_step() {
        let _home = TempHome::new("ops-legacy-wait");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        set_wait(&terminals, "work", Some(manual("jdoe's review"))).unwrap();
        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        assert!(matches!(
            step_status("work", 0),
            StepStatus::Blocked { since: Some(_), .. }
        ));
        assert!(!store::load("work").unwrap().waiting(), "s2 is ready");
    }

    #[test]
    fn freezing_with_a_plan_notes_where_the_user_left_off_on_the_current_step() {
        let _home = TempHome::new("ops-freeze-left-off");
        let terminals = Quiet::default();
        store::create("Work", None).unwrap();
        let plan = crate::planning::create("work", plan_of_two(), &user()).unwrap();
        let handoff = Handoff {
            time: Utc::now(),
            doing: String::new(),
            next: String::new(),
            waiting: String::new(),
            left_off: "tests red, uncommitted".into(),
        };
        let cfg = crate::config::parse("[claude]\nsummarize_on_freeze = false\n").unwrap();
        freeze(
            &cfg,
            &terminals,
            "work",
            handoff,
            Some(manual("jdoe")),
            false,
        )
        .unwrap();
        let project = store::load("work").unwrap();
        let left = project.left_off.unwrap();
        assert_eq!(left.step.unwrap().as_str(), "s1");
        let plan = crate::plan::storage::load("work", &plan.slug).unwrap();
        assert_eq!(
            plan.steps[0].notes[0].text,
            "Left off: tests red, uncommitted"
        );
        assert!(matches!(plan.steps[0].status, StepStatus::Blocked { .. }));
    }

    #[test]
    fn what_is_next_goes_in_the_plan_or_in_the_project() {
        let _home = TempHome::new("ops-next");
        store::create("Work", None).unwrap();
        set_handoff("work", "the parser", "old").unwrap();
        set_next("work", " Fix\n the lexer ", &user()).unwrap();
        let project = store::load("work").unwrap();
        assert_eq!(project.written_next(), "Fix the lexer");
        assert_eq!(project.written_doing(), "the parser");
        assert!(set_next("work", " ", &user()).is_err());

        crate::planning::create("work", plan_of_two(), &user()).unwrap();
        set_next("work", "Ask jdoe", &user()).unwrap();
        let plan = crate::planning::active("work").unwrap();
        assert_eq!(plan.current().unwrap().title, "Ask jdoe");
    }

    /// A session of `project` whose transcript is under `config`.
    fn session_in(config: &Path, id: &str) -> ClaudeSession {
        let dir = config.join("projects").join("-src");
        std::fs::create_dir_all(dir.join(id)).unwrap();
        std::fs::write(dir.join(format!("{id}.jsonl")), "{}").unwrap();
        ClaudeSession {
            id: id.into(),
            started: Utc::now(),
            cwd: None,
            terminal: None,
            config_dir: None,
            name: None,
            frozen: None,
        }
    }

    #[test]
    fn deleting_a_claude_session_trashes_its_files_and_leaves_the_others() {
        let home = TempHome::new("ops-delete-claude");
        let config = home.dir.join("claude");
        let (old, kept) = (session_in(&config, "old"), session_in(&config, "kept"));
        for name in ["Work", "Play"] {
            let project = store::create(name, None).unwrap();
            store::update(&project.slug, |p| {
                p.claude_sessions = vec![old.clone(), kept.clone()]
            })
            .unwrap();
        }
        let trashed = std::cell::RefCell::new(Vec::new());
        let trash = |files: &[PathBuf]| {
            trashed.borrow_mut().extend_from_slice(files);
            Ok(())
        };
        delete_claudes(std::slice::from_ref(&old), Some(config.clone()), &trash).unwrap();
        let dir = config.join("projects").join("-src");
        assert_eq!(*trashed.borrow(), [dir.join("old.jsonl"), dir.join("old")]);
        for slug in ["work", "play"] {
            assert_eq!(store::load(slug).unwrap().claude_sessions, [kept.clone()]);
        }

        // One that cannot be trashed stays, so the user can try again.
        let fails = |_: &[PathBuf]| bail!("no");
        assert!(delete_claudes(std::slice::from_ref(&kept), Some(config), &fails).is_err());
        assert_eq!(store::load("work").unwrap().claude_sessions, [kept]);
    }

    #[test]
    fn a_running_claude_session_is_not_deleted() {
        let home = TempHome::new("ops-delete-running");
        let config = home.dir.join("claude");
        let session = session_in(&config, "busy");
        std::fs::create_dir_all(config.join("sessions")).unwrap();
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let record = format!(
            r#"{{"pid":{},"sessionId":"busy","kind":"bg","startedAt":{}}}"#,
            child.id(),
            Utc::now().timestamp_millis() + 1000
        );
        std::fs::write(config.join("sessions").join("1.json"), record).unwrap();
        let trash = |_: &[PathBuf]| -> Result<()> { panic!("trashed a running session") };
        let result = delete_claudes(&[session], Some(config), &trash);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(result.unwrap_err().to_string().contains("still running"));
    }

    #[test]
    fn a_freeze_entry_names_one_wait() {
        let handoff = Handoff {
            time: Utc::now(),
            doing: "a meeting".into(),
            next: String::new(),
            waiting: "jdoe to approve".into(),
            left_off: String::new(),
        };
        assert_eq!(
            freeze_body(&handoff, None),
            "**Doing:** a meeting\n**Waiting on:** jdoe to approve\n"
        );
        let watched = Condition::Manual {
            text: "an answer from jdoe".into(),
        };
        assert_eq!(
            freeze_body(&handoff, Some(&watched)),
            "**Doing:** a meeting\n**Waiting on:** an answer from jdoe\n"
        );
    }

    #[test]
    fn a_wait_finds_an_item_by_every_form_ctx_link_takes() {
        let mr = ItemRef::GitlabMr {
            project: "tools/parser".into(),
            iid: 78,
        };
        let p = project(
            "p",
            State::Live,
            &[pr(192627), ItemRef::WorkItem { id: 729969 }, mr],
        );
        let key = |arg: &str| find_item(&p, arg).map(|(key, _)| key);
        for arg in [
            "pr:192627",
            "PR 192627",
            "ado-pr:192627",
            "!192627",
            "192627",
            "https://dev.azure.com/whqmeps/MEPS/_git/mfn-tools-filebroker/pullrequest/192627",
        ] {
            assert_eq!(key(arg).as_deref(), Some("pr-192627"), "{arg}");
        }
        for arg in ["wi:729969", "#729969", "work-item:729969"] {
            assert_eq!(key(arg).as_deref(), Some("wi-729969"), "{arg}");
        }
        for arg in [
            "tools/parser!78",
            "parser!78",
            "https://gitlab.example.com/tools/parser/-/merge_requests/78",
        ] {
            assert_eq!(key(arg).as_deref(), Some("mr-tools/parser!78"), "{arg}");
        }
        assert_eq!(key("pr:4711"), None);
    }

    fn project(slug: &str, state: State, items: &[ItemRef]) -> Project {
        Project {
            name: slug.into(),
            slug: slug.into(),
            state,
            created: Utc::now(),
            workspace: slug.into(),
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
            items: items
                .iter()
                .map(|item| Entry {
                    added: Utc::now(),
                    item: item.clone(),
                })
                .collect(),
        }
    }

    fn pr(id: u64) -> ItemRef {
        ItemRef::AdoPr { id }
    }

    fn wi(id: u64) -> ItemRef {
        ItemRef::WorkItem { id }
    }

    fn linked(pairs: &[(ItemRef, Vec<ItemRef>)]) -> BTreeMap<String, ItemState> {
        pairs
            .iter()
            .map(|(item, related)| {
                let mut state = ItemState::new("title", "Active", Tone::Neutral);
                state.related = related.clone();
                (item.key(), state)
            })
            .collect()
    }

    #[test]
    fn projects_that_list_the_item_win_and_done_projects_are_skipped() {
        let projects = [
            project("one", State::Live, &[pr(1)]),
            project("two", State::Frozen, &[wi(5), pr(1)]),
            project("old", State::Done, &[pr(1)]),
            project("linked", State::Live, &[wi(9)]),
        ];
        let cache = linked(&[(wi(9), vec![pr(1)])]);
        assert_eq!(
            projects_for(&projects, &[pr(1)], &cache, Some("linked")),
            Some((Found::Listed, vec!["one".into(), "two".into()]))
        );
        assert_eq!(
            projects_for(&projects[2..3], &[pr(1)], &cache, Some("old")),
            None
        );
    }

    #[test]
    fn an_item_linked_to_a_project_item_finds_that_project() {
        let branch = ItemRef::Branch {
            repo: "/src/app".into(),
            branch: "feature/x".into(),
        };
        let projects = [
            project("by-branch", State::Live, &[branch.clone()]),
            project("by-pr", State::Live, &[pr(8)]),
            project("by-ticket", State::Frozen, &[wi(11)]),
        ];
        let cache = linked(&[
            (branch, vec![pr(7)]),
            (pr(8), vec![wi(9)]),
            (pr(10), vec![wi(11)]),
        ]);
        let found = |item| projects_for(&projects, &[item], &cache, None);
        assert_eq!(
            found(pr(7)),
            Some((Found::Linked, vec!["by-branch".into()]))
        );
        assert_eq!(found(wi(9)), Some((Found::Linked, vec!["by-pr".into()])));
        assert_eq!(
            found(pr(10)),
            Some((Found::Linked, vec!["by-ticket".into()]))
        );
        assert_eq!(found(pr(12)), None);
    }

    #[test]
    fn an_unknown_item_goes_to_the_current_project_unless_it_is_done() {
        let projects = [
            project("here", State::Live, &[pr(1)]),
            project("old", State::Done, &[]),
        ];
        let cache = BTreeMap::new();
        assert_eq!(
            projects_for(&projects, &[pr(2)], &cache, Some("here")),
            Some((Found::Current, vec!["here".into()]))
        );
        assert_eq!(projects_for(&projects, &[pr(2)], &cache, Some("old")), None);
        assert_eq!(projects_for(&projects, &[pr(2)], &cache, None), None);
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A repository at `<root>/main` with one commit, and a worktree at `<root>/tree` on a new
    /// branch `feature/x`. The paths are canonical, as git reports them.
    fn repo_with_worktree(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("ctx-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("main")).unwrap();
        let root = root.canonicalize().unwrap();
        let (main, tree) = (root.join("main"), root.join("tree"));
        git_in(&main, &["init", "-q", "-b", "main"]);
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        git_in(
            &main,
            &[&commit[..], &["--allow-empty", "-m", "one"]].concat(),
        );
        let path = tree.to_string_lossy();
        git_in(&main, &["worktree", "add", "-q", "-b", "feature/x", &path]);
        (root, main, tree)
    }

    fn branch(repo: &Path, name: &str) -> ItemRef {
        ItemRef::Branch {
            repo: repo.to_path_buf(),
            branch: name.into(),
        }
    }

    #[test]
    fn a_branch_in_a_worktree_matches_the_branch_in_the_main_checkout() {
        let (root, main, tree) = repo_with_worktree("worktree");
        let projects = [project("app", State::Live, &[branch(&main, "feature/x")])];

        let found = projects_for(
            &projects,
            &[branch(&tree, "feature/x")],
            &BTreeMap::new(),
            None,
        );
        assert_eq!(found, Some((Found::Listed, vec!["app".into()])));
        assert!(!same_item(
            &branch(&main, "feature/x"),
            &branch(&tree, "feature/y")
        ));
        assert!(!same_item(
            &branch(&main, "feature/x"),
            &branch(Path::new("/nonexistent"), "feature/x")
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_linked_worktree_gives_its_branch_in_the_main_checkout() {
        let (root, main, tree) = repo_with_worktree("worktree-branch");
        assert_eq!(worktree_branch(&tree), Some(branch(&main, "feature/x")));
        std::fs::create_dir_all(tree.join("src")).unwrap();
        assert_eq!(
            worktree_branch(&tree.join("src")),
            Some(branch(&main, "feature/x"))
        );
        assert_eq!(worktree_branch(&main), None);
        let detached = root.join("detached");
        let path = detached.to_string_lossy();
        git_in(&main, &["worktree", "add", "-q", "--detach", &path]);
        assert_eq!(worktree_branch(&detached), None);
        assert_eq!(worktree_branch(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_worktree_branch_is_added_once_and_not_to_a_done_project() {
        let _home = TempHome::new("track-worktree");
        let (root, main, tree) = repo_with_worktree("track-worktree");
        let slug = store::create("Tables", None).unwrap().slug;

        assert_eq!(
            track_worktree(&slug, &tree).unwrap(),
            Some(branch(&main, "feature/x"))
        );
        assert_eq!(track_worktree(&slug, &tree).unwrap(), None);
        assert_eq!(track_worktree(&slug, &main).unwrap(), None);
        let items: Vec<ItemRef> = store::load(&slug).unwrap().refs().cloned().collect();
        assert_eq!(items, [branch(&main, "feature/x")]);

        let listed = store::create("Listed", None).unwrap().slug;
        add_item(&listed, branch(&tree, "feature/x")).unwrap();
        assert_eq!(track_worktree(&listed, &tree).unwrap(), None);

        let done = store::create("Old", None).unwrap().slug;
        store::update(&done, |p| p.state = State::Done).unwrap();
        assert_eq!(track_worktree(&done, &tree).unwrap(), None);
        assert_eq!(store::load(&done).unwrap().refs().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_removed_worktree_branch_stays_removed_until_the_user_adds_it() {
        let _home = TempHome::new("remove-worktree");
        let (root, main, tree) = repo_with_worktree("remove-worktree");
        for (name, held) in [("Main", &main), ("Tree", &tree)] {
            let slug = store::create(name, None).unwrap().slug;
            let item = branch(held, "feature/x");
            add_item(&slug, item.clone()).unwrap();
            assert_eq!(remove_item(&slug, &item.key()).unwrap(), item);
            assert_eq!(track_worktree(&slug, &tree).unwrap(), None, "{name}");
            assert_eq!(store::load(&slug).unwrap().refs().count(), 0, "{name}");
            assert!(add_item(&slug, item).unwrap());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn removing_an_item_keeps_the_others_and_is_journaled() {
        let _home = TempHome::new("remove-item");
        let slug = store::create("Tables", None).unwrap().slug;
        add_item(&slug, pr(12)).unwrap();
        add_item(&slug, pr(13)).unwrap();
        assert_eq!(remove_item(&slug, "pr-12").unwrap(), pr(12));
        let project = store::load(&slug).unwrap();
        assert_eq!(project.refs().cloned().collect::<Vec<_>>(), [pr(13)]);
        assert_eq!(project.dismissed, ["pr-12"]);
        let journal =
            std::fs::read_to_string(store::project_dir(&slug).join("journal.md")).unwrap();
        assert!(journal.contains("removed PR 12"), "{journal}");
        assert!(remove_item(&slug, "pr-12").is_err());
    }

    #[test]
    fn an_item_waited_on_cannot_be_removed() {
        let _home = TempHome::new("remove-waited");
        let on_pr = || Condition::Closed {
            item: "pr-12".into(),
            label: "PR 12".into(),
        };
        let slug = store::create("Tables", None).unwrap().slug;
        add_item(&slug, pr(12)).unwrap();
        store::update(&slug, |p| p.wait = Some(Wait::new(on_pr()))).unwrap();
        let refused = remove_item(&slug, "pr-12").unwrap_err().to_string();
        assert!(refused.contains("remove the wait first"), "{refused}");
        store::update(&slug, |p| p.wait = None).unwrap();

        let mut plan = plan_of_two();
        let step = plan.steps[0].id.clone();
        plan.block(&step, on_pr()).unwrap();
        crate::planning::create(&slug, plan, &user()).unwrap();
        let refused = remove_item(&slug, "pr-12").unwrap_err().to_string();
        assert!(refused.contains("unblock the step first"), "{refused}");
        assert!(store::load(&slug).unwrap().has(&pr(12)));
    }

    #[test]
    fn a_typed_wait_takes_several_conditions_and_every_open_pr() {
        let _home = TempHome::new("parse-wait-several");
        let slug = store::create("Tables", None).unwrap().slug;
        for id in [12, 13, 14] {
            add_item(&slug, pr(id)).unwrap();
        }
        let merged: crate::item::ItemState = serde_json::from_value(serde_json::json!({
            "title": "t", "status": "Completed", "open": false, "fetched": "2026-12-01T00:00:00Z",
        }))
        .unwrap();
        cache::merge(vec![("pr-14".into(), Ok(merged))]).unwrap();
        let project = store::load(&slug).unwrap();
        let parse = |text: &str| {
            let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
            parse_wait(&project, &words).map(|c| c.describe())
        };
        assert_eq!(parse("prs").as_deref(), Ok("activity on any open PR"));
        let words = ["prs".to_string()];
        let watched: Vec<String> = parse_wait(&project, &words)
            .unwrap()
            .parts()
            .iter()
            .filter_map(|c| c.item().map(str::to_string))
            .collect();
        assert_eq!(watched, ["pr-12", "pr-13"], "the merged PR is left out");
        assert_eq!(
            parse("ci 12 or closed 13 or answer from jdoe").as_deref(),
            Ok("CI on PR 12 or PR 13 to close or answer from jdoe")
        );
        assert_eq!(
            parse("prs or ci 12").as_deref(),
            Ok("activity on any open PR or CI on PR 12")
        );
        assert_eq!(
            parse_wait(&project, &["jdoe".into(), "or".into(), "bob".into()]),
            Ok(manual("jdoe or bob")),
            "free text keeps its or"
        );
        assert!(parse("ci 12 or closed 99").is_err());
    }

    fn watched_items(slug: &str) -> Vec<String> {
        let wait = store::load(slug).unwrap().wait.unwrap();
        let parts = wait.condition.parts();
        parts
            .iter()
            .filter_map(|c| c.item().map(str::to_string))
            .collect()
    }

    #[test]
    fn a_wait_on_any_open_pr_follows_the_prs_the_project_holds() {
        let _home = TempHome::new("wait-follows-prs");
        let terminals = Quiet::default();
        let slug = store::create("Tables", None).unwrap().slug;
        add_item(&slug, pr(12)).unwrap();
        add_item(&slug, pr(13)).unwrap();
        let project = store::load(&slug).unwrap();
        let any = parse_wait(&project, &["prs".to_string()]).unwrap();
        wait_on(&terminals, &slug, Some(any)).unwrap();
        assert_eq!(watched_items(&slug), ["pr-12", "pr-13"]);

        add_item(&slug, pr(14)).unwrap();
        remove_item(&slug, "pr-13").expect("the wait does not hold the project to one PR");
        assert_eq!(evaluate(&terminals, &slug), None);
        assert_eq!(watched_items(&slug), ["pr-12", "pr-14"]);
        let set = store::load(&slug).unwrap().wait.unwrap().set;

        let mut commented = ItemState::new("t", "Active", Tone::Neutral);
        commented.comments = 1;
        commented.fetched = Utc::now();
        cache::merge(vec![("pr-14".into(), Ok(commented))]).unwrap();
        assert_eq!(
            evaluate(&terminals, &slug).as_deref(),
            Some("new comment on PR 14"),
            "a PR added after the wait was set ends it"
        );
        assert_eq!(store::load(&slug).unwrap().wait.unwrap().set, set);
    }

    #[test]
    fn free_text_that_names_an_item_of_the_project_is_watched() {
        let _home = TempHome::new("wait-typed-watched");
        let terminals = Quiet::default();
        let slug = store::create("Tables", None).unwrap().slug;
        add_item(&slug, pr(12)).unwrap();
        let project = store::load(&slug).unwrap();
        let said = |text: &str| watched(&project, text).map(|c| c.describe());
        assert_eq!(
            said("waits on closed PR 12").as_deref(),
            Some("PR 12 to close")
        );
        assert_eq!(said("pr 12").as_deref(), Some("activity on PR 12"));
        assert_eq!(
            said("ci 12 or closed 12").as_deref(),
            Some("CI on PR 12 or PR 12 to close")
        );
        assert_eq!(said("closed PR 99"), None, "the project has no PR 99");
        assert_eq!(said("answer from jdoe about PR 12"), None);
        assert_eq!(
            said("until fri"),
            None,
            "a date read later would start later"
        );
        assert_eq!(said("ci 12 or jdoe"), None, "part of it stays free text");
        let typed: Vec<String> = "blocked on closed PR 12"
            .split(' ')
            .map(str::to_string)
            .collect();
        let parsed = parse_wait(&project, &typed).map(|c| c.describe());
        assert_eq!(
            parsed.as_deref(),
            Ok("PR 12 to close"),
            "typed with a lead-in"
        );

        let mut plan = plan_of_two();
        let step = plan.steps[0].id.clone();
        plan.block(&step, manual("closed PR 12")).unwrap();
        let since = match &plan.steps[0].status {
            StepStatus::Blocked { since, .. } => *since,
            _ => unreachable!(),
        };
        crate::planning::create(&slug, plan, &user()).unwrap();
        store::update(&slug, |p| p.wait = Some(Wait::new(manual("jdoe")))).unwrap();
        evaluate(&terminals, &slug);
        let closed = Condition::Closed {
            item: "pr-12".into(),
            label: "PR 12".into(),
        };
        assert_eq!(
            step_status(&slug, 0),
            StepStatus::Blocked { on: closed, since }
        );
        let journal = store::journal(&slug);
        assert!(journal.contains("watching for PR 12 to close"), "{journal}");
    }

    #[test]
    fn a_wait_is_stale_after_a_week_unless_it_has_a_date_or_was_checked() {
        let now = Utc::now();
        let days = |n: i64| now - chrono::Duration::days(n);
        let waiting = |condition: Condition, set: DateTime<Utc>| {
            let mut p = project("p", State::Live, &[]);
            p.wait = Some(Wait {
                set,
                ..Wait::new(condition)
            });
            p
        };
        let stale = |p: &Project, plan: Option<&Plan>| -> Vec<String> {
            stale_waits(p, plan, now)
                .iter()
                .map(|w| match &w.step {
                    Some(step) => format!("{step}: {}", w.condition.describe()),
                    None => w.condition.describe(),
                })
                .collect()
        };
        assert_eq!(stale(&waiting(manual("jdoe"), days(8)), None), ["jdoe"]);
        assert!(stale(&waiting(manual("jdoe"), days(6)), None).is_empty());
        let dated = Condition::Until {
            at: now + chrono::Duration::days(30),
        };
        assert!(stale(&waiting(dated, days(8)), None).is_empty());
        assert!(stale(&waiting(claude_stops(), days(8)), None).is_empty());

        let mut checked = waiting(manual("jdoe"), days(30));
        checked.waits_checked = Some(days(2));
        assert!(
            stale(&checked, None).is_empty(),
            "the user said it still stands"
        );
        checked.waits_checked = Some(days(9));
        assert_eq!(stale(&checked, None), ["jdoe"]);
        checked.state = State::Done;
        assert!(stale(&checked, None).is_empty());

        // A ready project still lists the old block of a step, and the project's wait that only
        // shows a step's block is listed once, with the step.
        let mut plan = plan_of_two();
        let step = plan.steps[1].id.clone();
        plan.block(&step, manual("the review")).unwrap();
        if let StepStatus::Blocked { since, .. } = &mut plan.steps[1].status {
            *since = Some(days(15));
        }
        let mut ready = project("p", State::Live, &[]);
        assert_eq!(stale(&ready, Some(&plan)), ["s2: the review"]);
        ready.wait = Some(Wait::on_step(step, manual("the review"), Some(days(15))));
        assert_eq!(stale(&ready, Some(&plan)), ["s2: the review"]);
    }

    #[test]
    fn adding_to_a_wait_keeps_what_the_project_waits_on() {
        let _home = TempHome::new("wait-also");
        let terminals = Quiet::default();
        let slug = store::create("Tables", None).unwrap().slug;
        let (_, all) = wait_also(&terminals, &slug, manual("jdoe")).unwrap();
        assert_eq!(all, manual("jdoe"), "with no wait it is the whole wait");
        let (_, all) = wait_also(&terminals, &slug, claude_stops()).unwrap();
        assert_eq!(all.describe(), "jdoe or Claude");
        assert_eq!(store::load(&slug).unwrap().wait.unwrap().condition, all);
    }

    #[test]
    fn an_unfiled_item_is_suggested_the_one_project_it_points_at() {
        let branch = |name: &str| ItemRef::Branch {
            repo: "/repo".into(),
            branch: name.into(),
        };
        let projects = [
            project("sync", State::Live, &[wi(792348), pr(1)]),
            project("scale", State::Live, &[branch("CN/801200-scale-out")]),
            project("old", State::Done, &[wi(700001)]),
        ];
        let titled = |pairs: &[(ItemRef, &str)]| -> BTreeMap<String, ItemState> {
            pairs
                .iter()
                .map(|(item, title)| (item.key(), ItemState::new(*title, "Active", Tone::Neutral)))
                .collect()
        };
        let cache = titled(&[
            (pr(50), "Bug #792348: Log every snapshot"),
            (pr(51), "Item #801200: Scale out"),
            (pr(52), "Item #700001: Old work"),
            (pr(53), "Bump version 10 to 11"),
            (pr(54), "Item #792348 and #801200"),
        ]);
        let suggest = |item: ItemRef| suggest_project(&item, &projects, &cache);
        assert_eq!(suggest(pr(50)).as_deref(), Some("sync"));
        assert_eq!(
            suggest(pr(51)).as_deref(),
            Some("scale"),
            "a branch names its work item"
        );
        assert_eq!(suggest(pr(52)), None, "done projects take nothing");
        assert_eq!(suggest(pr(53)), None, "short numbers are not work items");
        assert_eq!(
            suggest(pr(54)),
            None,
            "two projects fit, so neither is suggested"
        );
        assert_eq!(suggest(wi(801200)).as_deref(), Some("scale"));

        let cache = linked(&[(pr(1), vec![pr(60)])]);
        assert_eq!(
            suggest_project(&pr(60), &projects, &cache).as_deref(),
            Some("sync")
        );
    }

    #[test]
    fn a_project_without_an_open_pr_cannot_wait_on_its_prs() {
        let _home = TempHome::new("parse-wait-no-prs");
        let project = store::create("Tables", None).unwrap();
        let refused = parse_wait(&project, &["prs".to_string()]).unwrap_err();
        assert!(refused.contains("no open PR or MR"), "{refused}");
    }

    #[test]
    fn an_item_to_remove_is_named_exactly() {
        let link = |url: &str| ItemRef::Url {
            url: url.into(),
            title: "Design".into(),
        };
        let (a, b) = (link("https://a.example"), link("https://b.example"));
        let p = project("p", State::Live, &[pr(4711), a.clone(), b]);
        assert_eq!(held_item(&p, Some(&pr(4711)), "pr:4711").unwrap(), pr(4711));
        assert_eq!(held_item(&p, None, "pr 4711").unwrap(), pr(4711));
        assert_eq!(held_item(&p, None, &a.key()).unwrap(), a);
        assert!(held_item(&p, None, "11").is_err());
        let ambiguous = held_item(&p, None, "design").unwrap_err().to_string();
        assert!(ambiguous.contains("url-https://b.example"), "{ambiguous}");
    }

    #[test]
    fn an_edited_handoff_replaces_the_frozen_one_and_can_be_cleared() {
        let _home = TempHome::new("set-handoff");
        let slug = store::create("Tables", None).unwrap().slug;
        store::update(&slug, |p| {
            p.handoff = Some(Handoff {
                time: Utc::now(),
                doing: "table tests".into(),
                next: "write the round-trip test".into(),
                waiting: String::new(),
                left_off: String::new(),
            });
        })
        .unwrap();
        // A project frozen before ctx kept Doing on the project shows the handoff's.
        let p = store::load(&slug).unwrap();
        assert_eq!(p.written_doing(), "table tests");
        assert_eq!(p.written_next(), "write the round-trip test");

        set_handoff(&slug, " merging PR 4711 ", "").unwrap();
        let p = store::load(&slug).unwrap();
        assert_eq!(p.written_doing(), "merging PR 4711");
        assert_eq!(p.written_next(), "");
        assert_eq!(p.handoff.unwrap().doing, "merging PR 4711");
    }

    #[test]
    fn an_update_is_journaled_and_adds_each_item_once() {
        let _home = TempHome::new("update");
        let slug = store::create("Tables", None).unwrap().slug;

        let added = record_update(&slug, &[pr(1), wi(4)], "Fixed the tests.\n", &[pr(2)]).unwrap();
        assert_eq!(added, [pr(2)]);
        let added = record_update(&slug, &[pr(1)], "", &[pr(2), wi(3)]).unwrap();
        assert_eq!(added, [wi(3)]);

        let entries = store::journal_entries(&store::journal(&slug));
        let claude: Vec<_> = entries
            .iter()
            .filter(|(h, _)| h.contains("· Claude: "))
            .collect();
        assert_eq!(claude.len(), 1, "{entries:?}");
        assert!(
            claude[0].0.ends_with("· Claude: PR 1, #4"),
            "{}",
            claude[0].0
        );
        assert_eq!(claude[0].1, "Fixed the tests.");
        let items: Vec<ItemRef> = store::load(&slug).unwrap().refs().cloned().collect();
        assert_eq!(items, [pr(2), wi(3)]);
    }
}
