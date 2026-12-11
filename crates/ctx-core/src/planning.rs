//! Plans in a project: which one is active, how a change to one is recorded in the project's
//! journal, and what the active plan tells the handoff.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};

use crate::changes;
use crate::item::{ItemRef, Tone};
use crate::plan::markdown;
use crate::plan::storage::{self, plans_dir};
use crate::plan::{Author, Change, Plan, PlanStatus, Stamp, Step, StepId, StepStatus};
use crate::store::{self, Project};
use crate::wait::{Condition, Wait};

/// Lines of the goal and of a step's body that `show` prints before cutting them short.
const GOAL_LINES: usize = 6;
const BODY_LINES: usize = 12;
const NOTES_SHOWN: usize = 3;
const UPCOMING_SHOWN: usize = 2;
/// The most lines the summary given to every new Claude session may take.
const SESSION_LINES: usize = 40;
/// The title of the one step of an approved plan that has no steps of its own.
const WHOLE_PLAN_STEP: &str = "Carry out the plan";

fn active_path(project: &str) -> PathBuf {
    plans_dir(project).join("active")
}

/// The slug of the project's active plan, if it names one that exists and is open.
pub fn active_slug(project: &str) -> Option<String> {
    let slug = fs::read_to_string(active_path(project)).ok()?;
    let slug = slug.trim();
    storage::load(project, slug)
        .ok()
        .filter(|p| !p.status.is_closed())
        .map(|p| p.slug)
}

pub fn active(project: &str) -> Option<Plan> {
    active_slug(project).and_then(|slug| storage::load(project, &slug).ok())
}

fn set_active(project: &str, plan: Option<&str>) -> Result<()> {
    let path = active_path(project);
    match plan {
        Some(slug) => store::write_atomic(&path, format!("{slug}\n").as_bytes()),
        None => match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
    }
}

/// Who is making a change from this process: the Claude session in this terminal of the ctx app
/// when Claude Code runs the command, and otherwise the user.
pub fn author(project: &Project) -> Author {
    if std::env::var_os("CLAUDECODE").is_none() {
        return Author::User;
    }
    let terminal = std::env::var("CTX_TERMINAL").ok().filter(|t| !t.is_empty());
    let session = project
        .claude_sessions
        .iter()
        .filter(|s| s.frozen.is_none() && terminal.is_some() && s.terminal == terminal)
        .max_by_key(|s| s.started)
        .map(|s| s.id.clone());
    Author::Claude { session }
}

pub fn stamp(project: &Project) -> Stamp {
    Stamp {
        time: Utc::now(),
        author: author(project),
    }
}

/// The plan a name picks: a plan's slug or a unique prefix of its slug or title, or the active
/// plan when no name is given.
pub fn resolve(project: &str, name: Option<&str>) -> Result<String> {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        return match active_slug(project) {
            Some(slug) => Ok(slug),
            None => bail!(
                "project {project} has no active plan; ctx plan list shows its plans, and \
                 --plan picks one"
            ),
        };
    };
    let (plans, _) = storage::list(project);
    let lower = name.to_lowercase();
    if let Some(plan) = plans.iter().find(|p| p.slug == lower) {
        return Ok(plan.slug.clone());
    }
    let matches: Vec<&Plan> = plans
        .iter()
        .filter(|p| p.slug.starts_with(&lower) || p.title.to_lowercase().starts_with(&lower))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one.slug.clone()),
        [] => bail!("project {project} has no plan {name}; ctx plan list shows its plans"),
        many => bail!(
            "{name} matches plans {}",
            many.iter()
                .map(|p| p.slug.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Adds a plan to the project. An active plan becomes the project's active plan.
pub fn create(project: &str, plan: Plan, stamp: &Stamp) -> Result<Plan> {
    let plan = storage::create(project, plan, stamp)?;
    if plan.status == PlanStatus::Active {
        set_active(project, Some(&plan.slug))?;
    }
    sync_wait(project)?;
    store::append_journal(
        project,
        &format!("plan {} added", plan.title),
        &format!("{} steps.", plan.steps.len()),
    )?;
    store::commit(&format!("Add plan {} to {project}", plan.slug));
    crate::ops::reindex_project(project);
    Ok(plan)
}

/// Changes a plan, then records the change in the project: finished steps and the end of the
/// plan go to the journal, and the active plan follows the plan's status.
pub fn change<T>(
    project: &str,
    plan: &str,
    stamp: &Stamp,
    apply: impl FnOnce(&mut Plan) -> Result<(T, Vec<Change>)>,
) -> Result<(Plan, T)> {
    let mut changes = Vec::new();
    let (plan, value) = storage::update(project, plan, stamp, |p| {
        let (value, made) = apply(p)?;
        changes = made.clone();
        Ok((value, made))
    })?;
    record(project, &plan, stamp, &changes)?;
    sync_wait(project)?;
    Ok((plan, value))
}

/// Makes the project's wait follow its active plan. When no step is ready, the project waits on
/// the condition of the step the plan is stalled on; once a step is ready, a wait the plan set
/// goes, while a cleared one stays to say why the project is ready. A wait set before the plan
/// kept waits on its steps moves onto the current step first, so it is still watched. A wait on
/// a Claude session or a command is not about the plan, so it stays as it is until it clears.
pub fn sync_wait(project: &str) -> Result<()> {
    let Some(slug) = active_slug(project) else {
        return drop_plan_wait(project);
    };
    let waiting = store::load(project)?.wait.filter(Wait::is_waiting);
    if waiting.as_ref().is_some_and(Wait::is_session) {
        return Ok(());
    }
    if let Some(wait) = &waiting {
        adopt_wait(project, &slug, wait)?;
    }
    let plan = storage::load(project, &slug)?;
    let wanted = plan.stalled_on().and_then(|step| match &step.status {
        StepStatus::Blocked { on, since } => {
            Some(Wait::on_step(step.id.clone(), on.clone(), *since))
        }
        _ => None,
    });
    let same = |a: &Wait, b: &Wait| a.step == b.step && a.condition == b.condition;
    let (heading, wait) = match (&waiting, wanted) {
        (Some(now), Some(wanted)) if same(now, &wanted) => return Ok(()),
        (_, Some(wanted)) => (
            format!(
                "waiting on {}, which step {} waits on",
                wanted.condition.describe(),
                wanted.step.as_ref().map(StepId::as_str).unwrap_or_default()
            ),
            Some(Wait {
                set: Utc::now(),
                ..wanted
            }),
        ),
        (Some(_), None) => ("wait removed: a step is ready".to_string(), None),
        (None, None) => return Ok(()),
    };
    store::append_journal(project, &heading, "")?;
    store::update(project, |p| p.wait = wait)?;
    store::commit(&format!("Wait in {project}"));
    Ok(())
}

/// Removes a wait the active plan set once no plan is active.
fn drop_plan_wait(project: &str) -> Result<()> {
    let ours = store::load(project)?
        .wait
        .is_some_and(|w| w.is_waiting() && w.step.is_some());
    if ours {
        store::append_journal(project, "wait removed: the plan is closed", "")?;
        store::update(project, |p| p.wait = None)?;
        store::commit(&format!("Wait in {project}"));
    }
    Ok(())
}

/// Puts a wait no blocked step carries onto the current step, and gives a blocked step with the
/// same condition but no time the wait's.
fn adopt_wait(project: &str, slug: &str, wait: &Wait) -> Result<()> {
    let plan = storage::load(project, slug)?;
    let carried = plan.blocked().find(|(_, on, _)| **on == wait.condition);
    let stamp = Stamp {
        time: Utc::now(),
        author: Author::Ctx,
    };
    let target = match carried {
        Some((_, _, Some(_))) => return Ok(()),
        Some((step, _, None)) => step.id.clone(),
        None if wait.step.is_some() => return Ok(()),
        None => match plan.current() {
            Some(step) => step.id.clone(),
            None => return Ok(()),
        },
    };
    let condition = wait.condition.clone();
    let set = wait.set;
    let (plan, changes) = storage::update(project, slug, &stamp, |p| {
        let changes = match p.step(&target).map(|s| &s.status) {
            Some(StepStatus::Blocked { .. }) => vec![Change::StepBlocked {
                step: target.clone(),
                on: condition.clone(),
            }],
            _ => p.block(&target, condition.clone())?,
        };
        if let Some(step) = p.steps.iter_mut().find(|s| s.id == target)
            && let StepStatus::Blocked { since, .. } = &mut step.status
        {
            *since = Some(set);
        }
        Ok((changes.clone(), changes))
    })?;
    record(project, &plan, &stamp, &changes)
}

fn record(project: &str, plan: &Plan, stamp: &Stamp, changes: &[Change]) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let who = match stamp.author {
        Author::User | Author::Ctx => String::new(),
        Author::Claude { .. } => "Claude: ".into(),
    };
    for change in changes {
        match change {
            Change::StepDone { step, message } => {
                let title = plan
                    .step(step)
                    .map(|s| s.title.as_str())
                    .unwrap_or_default();
                store::append_journal(
                    project,
                    &format!("{who}{}, step {step} {title} done", plan.title),
                    message,
                )?;
            }
            Change::StepSkipped { step, reason } => {
                let title = plan
                    .step(step)
                    .map(|s| s.title.as_str())
                    .unwrap_or_default();
                store::append_journal(
                    project,
                    &format!("{who}{}, step {step} {title} skipped", plan.title),
                    reason,
                )?;
            }
            Change::Activated => set_active(project, Some(&plan.slug))?,
            Change::Finished | Change::Abandoned => {
                if active_slug(project).is_none_or(|s| s == plan.slug) {
                    set_active(project, None)?;
                    clear_written_handoff(project)?;
                }
                let (finished, total) = plan.progress();
                store::append_journal(
                    project,
                    &format!("plan {} {}", plan.title, plan.status.label()),
                    &format!("{finished} of {total} steps finished."),
                )?;
            }
            _ => {}
        }
    }
    store::commit(&format!("Change plan {} in {project}", plan.slug));
    crate::ops::reindex_project(project);
    Ok(())
}

/// Clears the Doing and Next the user wrote, which are older than the plan that just closed, so
/// the project asks for a next step. The journal keeps the text.
fn clear_written_handoff(project: &str) -> Result<()> {
    let p = store::load(project)?;
    let (doing, next) = (p.written_doing(), p.written_next());
    if doing.trim().is_empty() && next.trim().is_empty() && p.left_off.is_none() {
        return Ok(());
    }
    let shown = store::Handoff {
        time: Utc::now(),
        doing,
        next,
        waiting: String::new(),
        left_off: p.left_off.map(|l| l.text).unwrap_or_default(),
    };
    store::append_journal(
        project,
        "handoff cleared: the plan is closed",
        &store::handoff_body(&shown),
    )?;
    store::update(project, |p| {
        p.doing.clear();
        p.next.clear();
        p.left_off = None;
        if let Some(h) = p.handoff.as_mut() {
            h.doing.clear();
            h.next.clear();
            h.left_off.clear();
        }
    })?;
    Ok(())
}

/// Makes a plan the project's active one, activating a draft.
pub fn activate(project: &str, plan: &str, stamp: &Stamp) -> Result<Plan> {
    let (plan, ()) = change(project, plan, stamp, |p| Ok(((), p.activate()?)))?;
    set_active(project, Some(&plan.slug))?;
    Ok(plan)
}

/// Finishes a step after work that touched items: links the items to the step and writes one
/// journal entry that names them.
pub fn finish_step(
    project: &str,
    plan: &str,
    step: &str,
    items: &[ItemRef],
    message: &str,
    stamp: &Stamp,
) -> Result<(Plan, StepId)> {
    change(project, plan, stamp, |p| {
        let id = p.find_step(step)?;
        let mut changes = Vec::new();
        for item in items {
            changes.extend(p.link(&id, item.clone())?);
        }
        let labels: Vec<String> = items.iter().map(ItemRef::label).collect();
        let message = if labels.is_empty() {
            message.trim().to_string()
        } else {
            format!("{}\n\nItems: {}.", message.trim(), labels.join(", "))
        };
        changes.extend(p.done(&id, &message)?);
        Ok((id, changes))
    })
}

/// Finishes the project's active plan, for a project marked done.
pub fn close_with_project(project: &Project) -> Result<()> {
    let Some(plan) = active_slug(&project.slug) else {
        return Ok(());
    };
    change(&project.slug, &plan, &stamp(project), |p| {
        Ok(((), p.finish()?))
    })?;
    Ok(())
}

/// What the user is doing and the next step: the active plan's step in progress and next step,
/// or what the user wrote when no plan is active.
pub fn doing_and_next(project: &Project) -> (String, String) {
    match active(&project.slug) {
        Some(plan) => plan_doing_and_next(&plan),
        None => (project.written_doing(), project.written_next()),
    }
}

/// Whether `text` starts with the ID of the plan's step in progress or of a step ready to do
/// next, as Claude is asked to write a next step that is a step of the plan, or is the title of
/// an unfinished step, as when the user added Claude's next step to the plan.
pub fn names_open_step(plan: &Plan, text: &str) -> bool {
    let Some(first) = text.split(|c: char| !c.is_ascii_alphanumeric()).next() else {
        return false;
    };
    let names_by_id = plan
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Doing || plan.is_ready(s))
        .any(|s| s.id.as_str().eq_ignore_ascii_case(first));
    names_by_id
        || plan
            .steps
            .iter()
            .filter(|s| !s.status.is_finished())
            .any(|s| same_words(&s.title, text))
}

/// Whether Claude's account of what the user is doing is already in the project: it is the
/// plan's step in progress, or the user kept it as where they left off.
pub fn holds_doing(project: &Project, plan: &Plan, doing: &str) -> bool {
    same_words(&plan_doing_and_next(plan).0, doing)
        || project
            .left_off
            .as_ref()
            .is_some_and(|left| same_words(&left.text, doing))
}

/// Whether two texts have the same words, ignoring case, spacing and a closing period.
fn same_words(a: &str, b: &str) -> bool {
    let normal = |t: &str| {
        t.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches('.')
            .to_lowercase()
    };
    normal(a) == normal(b)
}

/// Says that the Left off note is out of date when the plan's current step is no longer the one
/// it was written at: `written at s3; the plan is now at s5`.
pub fn left_off_stale(left: &store::LeftOff, plan: &Plan) -> Option<String> {
    if left.plan.as_deref() != Some(plan.slug.as_str()) {
        return Some(match &left.plan {
            Some(_) => format!("written for another plan than {}", plan.title),
            None => "written before the plan".to_string(),
        });
    }
    let written = left.step.as_ref()?;
    match plan.current() {
        Some(now) if &now.id == written => None,
        Some(now) => Some(format!(
            "written at {written}; the plan is now at {}",
            now.id
        )),
        None => Some(format!("written at {written}; the plan is finished")),
    }
}

/// The plan's step in progress and its next step, each as `Title (step s4 of plan P)`.
pub fn plan_doing_and_next(plan: &Plan) -> (String, String) {
    let line = |s: &Step| format!("{} (step {} of plan {})", s.title, s.id, plan.title);
    let current = plan.current();
    let doing = current
        .filter(|s| s.status == StepStatus::Doing)
        .map(line)
        .unwrap_or_default();
    let next = match current {
        Some(s) if s.status != StepStatus::Doing => Some(s),
        _ => plan.upcoming().next(),
    };
    (doing, next.map(line).unwrap_or_default())
}

/// How much of a plan `show` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// The goal, the current step, the next steps and open questions, short enough to put in
    /// every Claude session's context.
    Summary,
    /// Every step with its body, checks and notes, and the decisions.
    Full,
}

/// The plan as text for Claude or a terminal.
pub fn show(plan: &Plan, detail: Detail) -> String {
    let mut out = String::new();
    let (finished, total) = plan.progress();
    let _ = writeln!(
        out,
        "Plan: {} ({}, {finished} of {total} steps finished; --plan {})",
        plan.title,
        plan.status.label(),
        plan.slug
    );
    if let Some(file) = &plan.file {
        let _ = writeln!(out, "File: {}", file.display());
    }
    if !plan.goal.trim().is_empty() {
        out.push('\n');
        match detail {
            Detail::Summary => push_lines(&mut out, &plan.goal, GOAL_LINES, ""),
            Detail::Full => push_lines(&mut out, &plan.goal, usize::MAX, ""),
        }
    }
    match detail {
        Detail::Summary => {
            if let Some(current) = plan.current() {
                out.push_str("\nCurrent step:\n");
                push_step(&mut out, plan, current, BODY_LINES, NOTES_SHOWN);
            }
            let upcoming: Vec<&Step> = plan.upcoming().take(UPCOMING_SHOWN).collect();
            if !upcoming.is_empty() {
                out.push_str("\nThen:\n");
                for step in upcoming {
                    let _ = writeln!(out, "  {} {} [{}]", step.id, step.title, status(plan, step));
                }
            }
        }
        Detail::Full => {
            out.push_str("\nSteps:\n");
            for step in &plan.steps {
                push_step(&mut out, plan, step, usize::MAX, usize::MAX);
            }
            if !plan.decisions.is_empty() {
                out.push_str("\nDecisions:\n");
                for d in &plan.decisions {
                    let _ = writeln!(out, "  - {} {}", d.text, d.reason);
                }
            }
        }
    }
    let open: Vec<_> = plan.open_questions().collect();
    if !open.is_empty() {
        out.push_str("\nOpen questions for the user:\n");
        for q in open {
            let _ = writeln!(out, "  {} {}", q.id, q.text);
        }
    }
    out
}

fn status(plan: &Plan, step: &Step) -> String {
    let waiting = plan.waiting_on(step);
    match &step.status {
        StepStatus::Blocked { on, since } => match since {
            Some(since) => format!(
                "blocked on {} since {}",
                on.describe(),
                since.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
            ),
            None => format!("blocked on {}", on.describe()),
        },
        StepStatus::Todo if !waiting.is_empty() => format!("waiting on {}", join_ids(&waiting)),
        other => other.label().to_string(),
    }
}

/// Step IDs as `s1, s2`.
pub fn join_ids(ids: &[&StepId]) -> String {
    ids.iter()
        .map(|id| id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn push_step(out: &mut String, plan: &Plan, step: &Step, body_lines: usize, notes: usize) {
    let _ = writeln!(out, "  {} {} [{}]", step.id, step.title, status(plan, step));
    if !step.needs.is_empty() {
        let needs: Vec<&StepId> = step.needs.iter().collect();
        let _ = writeln!(out, "    needs: {}", join_ids(&needs));
    }
    push_lines(out, &step.body, body_lines, "    ");
    for (i, check) in step.checks.iter().enumerate() {
        let tick = if check.done { 'x' } else { ' ' };
        let _ = writeln!(out, "    check {}: [{tick}] {}", i + 1, check.text);
    }
    for item in &step.items {
        let _ = writeln!(out, "    item: {}", item.label());
    }
    let skip = step.notes.len().saturating_sub(notes);
    for note in &step.notes[skip..] {
        let _ = writeln!(
            out,
            "    note ({}, {}): {}",
            note.stamp.author,
            note.stamp.time.format("%Y-%m-%d %H:%M"),
            note.text
        );
    }
}

fn push_lines(out: &mut String, text: &str, max: usize, indent: &str) {
    let lines: Vec<&str> = text.trim().lines().collect();
    for line in lines.iter().take(max) {
        let _ = writeln!(out, "{indent}{line}");
    }
    if lines.len() > max {
        let _ = writeln!(out, "{indent}… ({} more lines)", lines.len() - max);
    }
}

/// What capturing an approved plan did.
#[derive(Debug)]
pub enum Captured {
    Added(Plan),
    /// The active plan had the same title, and took the new text.
    Revised {
        plan: Plan,
        dropped: Vec<String>,
    },
}

/// Takes a plan the user approved in Claude Code's plan mode. When the active plan has the same
/// title, it takes the new text and keeps the progress of steps whose titles match; otherwise the
/// plan is added as the active plan. A plan without steps becomes a plan of one step that holds
/// all of its text, so nothing approved is lost.
pub fn capture(project: &str, text: &str, stamp: &Stamp) -> Result<Captured> {
    let plan = match markdown::import(text, PlanStatus::Active, stamp) {
        Ok(plan) if !plan.steps.is_empty() => plan,
        _ => whole_plan(text)?,
    };
    let key = plan.title.trim().to_lowercase();
    if let Some(current) = active(project).filter(|p| p.title.trim().to_lowercase() == key) {
        let (plan, changes) = change(project, &current.slug, stamp, |p| {
            let changes = p.revise(plan)?;
            Ok((changes.clone(), changes))
        })?;
        let dropped = changes
            .into_iter()
            .find_map(|c| match c {
                Change::Revised { dropped } => Some(dropped),
                _ => None,
            })
            .unwrap_or_default();
        return Ok(Captured::Revised { plan, dropped });
    }
    Ok(Captured::Added(create(project, plan, stamp)?))
}

fn whole_plan(text: &str) -> Result<Plan> {
    if text.len() > markdown::MAX_LEN {
        bail!(
            "the plan is {} bytes; plans over {} bytes are refused",
            text.len(),
            markdown::MAX_LEN
        );
    }
    let text = text.trim();
    let Some(first) = text.lines().next() else {
        bail!("the plan is empty");
    };
    let (title, body) = match first.strip_prefix("# ") {
        Some(title) => (title.trim(), text[first.len()..].trim()),
        None => (first.trim_start_matches('#').trim(), text),
    };
    let title: String = title.chars().take(80).collect();
    let mut plan = Plan::new(&title, PlanStatus::Active);
    plan.add(WHOLE_PLAN_STEP, body, crate::plan::Position::Last)?;
    Ok(plan)
}

/// What a new Claude session in the project is told about its active plan, if it has one.
pub fn session_summary(project: &str) -> Option<String> {
    let plan = active(project)?;
    let mut out = String::from(
        "This ctx project has an active plan. Work from it, and record progress with `ctx plan` \
         as the ctx skill says.\n\n",
    );
    out.push_str(&show(&plan, Detail::Summary));
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() <= SESSION_LINES {
        return Some(out);
    }
    let mut cut = lines[..SESSION_LINES - 1].join("\n");
    cut.push_str("\n… `ctx plan show --full` prints the rest.\n");
    Some(cut)
}

/// Answers the user gave to the active plan's questions that no Claude session has seen yet,
/// as text for the next prompt. Each answer is given once.
pub fn take_answers(project: &str, stamp: &Stamp) -> Result<Option<String>> {
    let Some(slug) = active_slug(project) else {
        return Ok(None);
    };
    let (plan, delivered) = change(project, &slug, stamp, |p| Ok(p.deliver_answers()))?;
    if delivered.is_empty() {
        return Ok(None);
    }
    let mut out = format!("The user answered questions in the plan {}:\n", plan.title);
    for question in delivered {
        let answer = question.answer.map(|a| a.text).unwrap_or_default();
        let _ = writeln!(
            out,
            "  {} {}\n    Answer: {answer}",
            question.id, question.text
        );
    }
    Ok(Some(out))
}

/// What happened to the project's plans after `since` that the user did not do, for "since you
/// left": steps finished, skipped, blocked, added or rewritten, notes, questions and revisions.
pub fn changes_since(project: &str, since: Option<DateTime<Utc>>) -> Vec<changes::Change> {
    let Some(since) = since else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for plan in storage::list(project).0 {
        let title = |id: &StepId| {
            plan.step(id)
                .map(|s| format!("{id} {}", s.title))
                .unwrap_or_else(|| id.to_string())
        };
        for entry in storage::log(project, &plan.slug) {
            if entry.stamp.time <= since || entry.stamp.author == Author::User {
                continue;
            }
            let (text, tone) = match &entry.change {
                Change::StepDone { step, .. } => (format!("{} done", title(step)), Tone::Good),
                Change::StepSkipped { step, reason } => {
                    (format!("{step} skipped: {reason}"), Tone::Muted)
                }
                Change::StepBlocked { step, on } => {
                    (format!("{step} blocked on {}", on.describe()), Tone::Warn)
                }
                Change::StepUnblocked { step } => {
                    (format!("{} unblocked", title(step)), Tone::Good)
                }
                Change::StepAdded { step, .. } => (format!("{} added", title(step)), Tone::Neutral),
                Change::StepEdited { step, .. } => {
                    (format!("{} rewritten", title(step)), Tone::Neutral)
                }
                Change::StepNote { step, text } => {
                    (format!("note on {step}: {text}"), Tone::Neutral)
                }
                Change::Asked { question, text } => {
                    (format!("question {question}: {text}"), Tone::Warn)
                }
                Change::Decided { text } => (format!("decided: {text}"), Tone::Neutral),
                Change::Revised { .. } => ("plan revised".to_string(), Tone::Neutral),
                Change::Finished => ("plan finished".to_string(), Tone::Good),
                _ => continue,
            };
            found.push(changes::Change {
                label: format!("plan {}", plan.title),
                title: None,
                text: crate::item::snippet(&text).chars().take(200).collect(),
                tone,
            });
        }
    }
    found
}

/// The project's plans as text to search: each plan's goal, steps, notes, decisions and questions.
pub fn search_text(plan: &Plan) -> String {
    let mut out = plan.goal.clone();
    for step in &plan.steps {
        let _ = write!(out, "\n{} {}\n{}", step.id, step.title, step.body);
        for note in &step.notes {
            let _ = write!(out, "\n{}", note.text);
        }
    }
    for d in &plan.decisions {
        let _ = write!(out, "\n{} {}", d.text, d.reason);
    }
    for q in &plan.questions {
        let _ = write!(out, "\n{}", q.text);
        if let Some(a) = &q.answer {
            let _ = write!(out, " {}", a.text);
        }
    }
    out
}

/// The plan on one line when the project waits on one of its blocked steps:
/// `Plan 6/7 · s6 blocked on the review`. `None` when the wait is not a step's.
pub fn waiting_line(plan: &Plan, condition: &Condition) -> Option<String> {
    let said = condition.describe();
    let step = plan
        .steps
        .iter()
        .find(|s| matches!(&s.status, StepStatus::Blocked { on, .. } if on.describe() == said))?;
    let (finished, total) = plan.progress();
    Some(format!(
        "Plan {finished}/{total} · {} blocked on {said}",
        step.id
    ))
}

/// The plan on one line, as the sidebar shows it: `Plan 3/7 · s4 Wire the GUI`.
/// A step blocked while another is ready is named after it: `· s4 waits on PR 4720`.
pub fn status_line(plan: &Plan) -> String {
    let (finished, total) = plan.progress();
    let current = plan.current();
    let blocked = plan
        .blocked()
        .find(|(s, _, _)| Some(&s.id) != current.map(|c| &c.id))
        .map(|(s, on, _)| format!(" · {} waits on {}", s.id, on.describe()))
        .unwrap_or_default();
    match current {
        Some(step) => format!(
            "Plan {finished}/{total} · {} {}{blocked}",
            step.id, step.title
        ),
        None => format!("Plan {finished}/{total}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Position;
    use crate::store::testing::TempHome;

    fn user() -> Stamp {
        Stamp {
            time: Utc::now(),
            author: Author::User,
        }
    }

    fn claude() -> Stamp {
        Stamp {
            time: Utc::now(),
            author: Author::Claude { session: None },
        }
    }

    fn two_steps() -> Plan {
        let mut plan = Plan::new("Ship plans", PlanStatus::Active);
        plan.add("Model", "", Position::Last).unwrap();
        plan.add("Commands", "", Position::Last).unwrap();
        plan
    }

    #[test]
    fn a_wait_on_a_blocked_step_names_the_step() {
        let mut plan = two_steps();
        let review = Condition::Manual {
            text: "the review".into(),
        };
        plan.block(&plan.find_step("s2").unwrap(), review.clone())
            .unwrap();
        assert_eq!(
            waiting_line(&plan, &review).as_deref(),
            Some("Plan 0/2 · s2 blocked on the review")
        );
        let other = Condition::Manual {
            text: "lunch".into(),
        };
        assert_eq!(waiting_line(&plan, &other), None);
    }

    #[test]
    fn the_status_line_names_the_current_step() {
        let mut plan = two_steps();
        assert_eq!(status_line(&plan), "Plan 0/2 · s1 Model");
        let review = Condition::Manual {
            text: "the review".into(),
        };
        plan.block(&plan.find_step("s1").unwrap(), review).unwrap();
        assert_eq!(
            status_line(&plan),
            "Plan 0/2 · s2 Commands · s1 waits on the review"
        );
        plan.unblock(&plan.find_step("s1").unwrap()).unwrap();
        plan.done(&plan.find_step("s1").unwrap(), "").unwrap();
        assert_eq!(status_line(&plan), "Plan 1/2 · s2 Commands");
        plan.done(&plan.find_step("s2").unwrap(), "").unwrap();
        assert_eq!(status_line(&plan), "Plan 2/2");
    }

    #[test]
    fn since_you_left_lists_what_others_did_to_the_plan_after_the_mark() {
        let _home = TempHome::new("planning-since");
        store::create("Work", None).unwrap();
        let plan = create("work", two_steps(), &user()).unwrap();
        change("work", &plan.slug, &claude(), |p| {
            Ok(((), p.done(&p.find_step("s1")?, "built")?))
        })
        .unwrap();
        let mark = Utc::now();
        change("work", &plan.slug, &user(), |p| {
            Ok(((), p.note(&p.find_step("s2")?, "mine", &user())?))
        })
        .unwrap();
        let later = Stamp {
            time: Utc::now() + chrono::Duration::seconds(1),
            author: Author::Claude { session: None },
        };
        change("work", &plan.slug, &later, |p| {
            let mut changes = p.note(&p.find_step("s2")?, "CI is slow", &later)?;
            changes.extend(p.ask("Tag it?", &later)?.1);
            Ok(((), changes))
        })
        .unwrap();
        let found: Vec<String> = changes_since("work", Some(mark))
            .into_iter()
            .map(|c| format!("{}: {}", c.label, c.text))
            .collect();
        assert_eq!(
            found,
            [
                "plan Ship plans: note on s2: CI is slow",
                "plan Ship plans: question q1: Tag it?"
            ]
        );
        assert!(changes_since("work", None).is_empty());
    }

    #[test]
    fn a_new_active_plan_becomes_the_active_one_and_a_draft_does_not() {
        let _home = TempHome::new("planning-active");
        store::create("Work", None).unwrap();
        let draft = create("work", Plan::new("Later", PlanStatus::Draft), &user()).unwrap();
        assert_eq!(active_slug("work"), None);
        assert!(resolve("work", None).is_err());
        let plan = create("work", two_steps(), &user()).unwrap();
        assert_eq!(active_slug("work").as_deref(), Some("ship-plans"));
        assert_eq!(resolve("work", Some("lat")).unwrap(), draft.slug);
        activate("work", &draft.slug, &user()).unwrap();
        assert_eq!(active_slug("work").as_deref(), Some("later"));
        assert_eq!(resolve("work", Some("SHIP")).unwrap(), plan.slug);
    }

    #[test]
    fn finishing_steps_writes_the_journal_and_the_last_one_ends_the_plan() {
        let _home = TempHome::new("planning-journal");
        store::create("Work", None).unwrap();
        let plan = create("work", two_steps(), &user()).unwrap();
        let item = ItemRef::AdoPr { id: 4711 };
        finish_step(
            "work",
            &plan.slug,
            "model",
            &[item],
            "Model in place.",
            &claude(),
        )
        .unwrap();
        let journal = store::journal("work");
        assert!(
            journal.contains("Claude: Ship plans, step s1 Model done"),
            "{journal}"
        );
        assert!(
            journal.contains("Model in place.\n\nItems: PR 4711."),
            "{journal}"
        );
        assert_eq!(active_slug("work").as_deref(), Some("ship-plans"));
        change("work", &plan.slug, &user(), |p| {
            let id = p.find_step("s2")?;
            Ok(((), p.done(&id, "")?))
        })
        .unwrap();
        assert_eq!(active_slug("work"), None);
        assert!(store::journal("work").contains("plan Ship plans done"));
    }

    #[test]
    fn a_project_marked_done_finishes_its_active_plan() {
        let _home = TempHome::new("planning-project-done");
        let project = store::create("Work", None).unwrap();
        let plan = create("work", two_steps(), &user()).unwrap();
        close_with_project(&project).unwrap();
        assert_eq!(
            storage::load("work", &plan.slug).unwrap().status,
            PlanStatus::Done
        );
        assert_eq!(active_slug("work"), None);
        close_with_project(&project).unwrap();
    }

    #[test]
    fn the_plan_gives_doing_and_next_over_what_the_user_wrote() {
        let _home = TempHome::new("planning-handoff");
        let project = store::create("Work", None).unwrap();
        assert_eq!(doing_and_next(&project), (String::new(), String::new()));
        let plan = create("work", two_steps(), &user()).unwrap();
        let (doing, next) = doing_and_next(&project);
        assert_eq!(doing, "");
        assert_eq!(next, "Model (step s1 of plan Ship plans)");
        change("work", &plan.slug, &user(), |p| {
            let id = p.find_step("s1")?;
            Ok(((), p.start(&id)?))
        })
        .unwrap();
        let (doing, next) = doing_and_next(&project);
        assert_eq!(doing, "Model (step s1 of plan Ship plans)");
        assert_eq!(next, "Commands (step s2 of plan Ship plans)");
        let written = store::update("work", |p| p.next = "Ask Ana".into()).unwrap();
        assert_eq!(
            doing_and_next(&written).1,
            "Commands (step s2 of plan Ship plans)"
        );
        change("work", &plan.slug, &user(), |p| {
            let mut changes = p.done(&p.find_step("s1")?, "")?;
            changes.extend(p.done(&p.find_step("s2")?, "")?);
            Ok(((), changes))
        })
        .unwrap();
        let closed = store::load("work").unwrap();
        assert_eq!(
            doing_and_next(&closed),
            (String::new(), String::new()),
            "closing the plan clears the older written next step"
        );
    }

    #[test]
    fn a_next_step_that_starts_with_a_ready_step_id_names_it() {
        let mut plan = two_steps();
        assert!(names_open_step(&plan, "s2: wire the commands"));
        assert!(names_open_step(&plan, "S1 Model the plan"));
        assert!(!names_open_step(&plan, "s12 is not a step"));
        assert!(!names_open_step(&plan, "Ask Ana about s1"));
        plan.done(&plan.find_step("s1").unwrap(), "").unwrap();
        assert!(!names_open_step(&plan, "s1 again"));
    }

    #[test]
    fn a_next_step_with_the_title_of_an_unfinished_step_names_it() {
        let mut plan = two_steps();
        assert!(!names_open_step(&plan, "Ask Ana about the schema"));
        plan.add_next("Ask Ana about the schema", "").unwrap();
        assert!(names_open_step(&plan, "ask Ana about  the schema."));
        let s1 = plan.find_step("s1").unwrap();
        let title = plan
            .steps
            .iter()
            .find(|s| s.id == s1)
            .unwrap()
            .title
            .clone();
        plan.done(&s1, "").unwrap();
        assert!(!names_open_step(&plan, &title));
    }

    #[test]
    fn doing_kept_as_left_off_is_held_by_the_project() {
        let _home = TempHome::new("holds-doing");
        let plan = two_steps();
        let mut project = store::create("work", None).unwrap();
        let doing = "Reading the parser review";
        assert!(!holds_doing(&project, &plan, doing));
        project.left_off = Some(store::LeftOff {
            time: Utc::now(),
            text: "reading the parser review.".into(),
            plan: None,
            step: None,
        });
        assert!(holds_doing(&project, &plan, doing));
    }

    #[test]
    fn a_left_off_note_is_stale_once_the_current_step_moves_on() {
        let mut plan = two_steps();
        plan.slug = "ship-plans".into();
        let left = store::LeftOff {
            time: Utc::now(),
            text: "half way".into(),
            plan: Some("ship-plans".into()),
            step: Some(plan.find_step("s1").unwrap()),
        };
        assert_eq!(left_off_stale(&left, &plan), None);
        plan.done(&plan.find_step("s1").unwrap(), "").unwrap();
        assert_eq!(
            left_off_stale(&left, &plan).as_deref(),
            Some("written at s1; the plan is now at s2")
        );
    }

    #[test]
    fn the_summary_stays_short() {
        let mut plan = two_steps();
        plan.slug = "ship-plans".into();
        plan.goal = "line\n".repeat(50);
        let body = "detail\n".repeat(50);
        let id = plan.find_step("s1").unwrap();
        plan.edit(&id, &body).unwrap();
        for n in 0..10 {
            plan.note(&id, &format!("note {n}"), &user()).unwrap();
        }
        plan.ask("Keep tmux?", &user()).unwrap();
        let summary = show(&plan, Detail::Summary);
        assert!(summary.lines().count() <= 40, "{summary}");
        assert!(summary.contains("note 9") && !summary.contains("note 6"));
        assert!(summary.contains("q1 Keep tmux?"));
        assert!(show(&plan, Detail::Full).lines().count() > 100);
    }

    #[test]
    fn the_summary_names_what_a_step_waits_on() {
        let mut plan = two_steps();
        let (first, second) = (plan.steps[0].id.clone(), plan.steps[1].id.clone());
        plan.set_needs(&first, vec![second.clone()]).unwrap();
        let summary = show(&plan, Detail::Summary);
        assert!(
            summary.contains(&format!("Current step:\n  {second} ")),
            "{summary}"
        );
        assert!(
            summary.contains(&format!("[waiting on {second}]")),
            "{summary}"
        );
        assert!(show(&plan, Detail::Full).contains(&format!("needs: {second}")));
    }
}
