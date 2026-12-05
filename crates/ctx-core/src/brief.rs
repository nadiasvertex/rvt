//! Claude summaries. Each runs in its own background process, writes its result to the project,
//! and never blocks a switch.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use forge::claude::{self, Request};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cache;
use crate::config::Config;
use crate::item::{Ci, ItemRef, ItemState};
use crate::ops;
use crate::store::{self, MarkKind, Project};

/// A thaw with at least this many changes gets a brief.
pub const MIN_CHANGES: usize = 4;

const TEXT_LIMIT: usize = 6000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Brief {
    pub time: DateTime<Utc>,
    pub text: String,
}

fn brief_path(slug: &str) -> std::path::PathBuf {
    store::project_dir(slug).join("brief.json")
}

pub fn load_brief(slug: &str) -> Option<Brief> {
    serde_json::from_slice(&std::fs::read(brief_path(slug)).ok()?).ok()
}

fn clip(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        Some((i, _)) => &text[..i],
        None => text,
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    forge::exec::run_with(
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args),
        None,
    )
    .unwrap_or_default()
}

/// The project as text for a prompt: handoff, items with their state, and recent branch work.
pub(crate) fn context(project: &Project, since: Option<DateTime<Utc>>) -> String {
    let cache = cache::load();
    let mut out = format!(
        "Project: {}\nState: {}\n",
        project.name,
        project.state.label()
    );
    let (doing, next) = crate::planning::doing_and_next(project);
    if !doing.trim().is_empty() {
        let _ = writeln!(out, "Doing: {}", doing.trim());
    }
    if !next.trim().is_empty() {
        let _ = writeln!(out, "Next step: {}", next.trim());
    }
    let plan = crate::planning::active(&project.slug);
    if let Some(plan) = &plan {
        let _ = write!(
            out,
            "\nActive {}",
            crate::planning::show(plan, crate::planning::Detail::Summary)
        );
    }
    if let Some(left) = &project.left_off {
        let stale = plan
            .as_ref()
            .and_then(|p| crate::planning::left_off_stale(left, p))
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        let _ = writeln!(out, "\nLeft off{stale}: {}", left.text.trim());
    }
    if let Some(h) = &project.handoff {
        let _ = writeln!(
            out,
            "\nLast handoff ({}):\n{}",
            h.time
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M"),
            store::handoff_body(h)
        );
    }
    let _ = writeln!(out, "\nItems:");
    for item in project.refs() {
        match cache.items.get(&item.key()) {
            Some(s) => {
                let _ = writeln!(
                    out,
                    "- {} {}: {} [{}], {} comments",
                    item.kind_label(),
                    item.label(),
                    s.title,
                    s.status,
                    s.comments
                );
                let mut flags = Vec::new();
                if s.conflicts {
                    flags.push("merge conflicts".to_string());
                }
                match s.ci {
                    Some(Ci::Passed) => flags.push("build passed".into()),
                    Some(Ci::Failed) => flags.push("build failed".into()),
                    Some(Ci::Running) => flags.push("build running".into()),
                    None => {}
                }
                if s.replies_due > 0 {
                    flags.push(format!("{} threads wait for my reply", s.replies_due));
                }
                if !flags.is_empty() {
                    let _ = writeln!(out, "  {}", flags.join(", "));
                }
                if let Some(c) = &s.last_comment {
                    let _ = writeln!(
                        out,
                        "  last comment by {} on {}: {}",
                        c.author,
                        c.date.format("%Y-%m-%d"),
                        c.snippet
                    );
                }
            }
            None => {
                let _ = writeln!(out, "- {} {}", item.kind_label(), item.label());
            }
        }
        if let ItemRef::Branch { repo, branch } = item {
            let since_arg = since.map(|t| format!("--since={}", t.to_rfc3339()));
            let mut args = vec!["log", "--format=%h %cI %s", "-15", branch.as_str()];
            if let Some(s) = &since_arg {
                args.push(s);
            }
            let log = git(repo, &args);
            if !log.trim().is_empty() {
                let _ = writeln!(out, "  recent commits:\n{}", indent(&log));
            }
            let stat = git(repo, &["diff", "--stat", "HEAD"]);
            if !stat.trim().is_empty() {
                let _ = writeln!(out, "  uncommitted changes:\n{}", indent(clip(&stat, 1500)));
            }
        }
    }
    clip(&out, TEXT_LIMIT * 2).to_string()
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("    {l}\n")).collect()
}

fn ask(
    cfg: &Config,
    model: &str,
    dir: &Path,
    schema: serde_json::Value,
    tools: &[&str],
    prompt: &str,
) -> Result<serde_json::Value> {
    let out = claude::ask(&Request {
        command: &cfg.claude.command,
        config_dir: cfg.claude.config_path(),
        model,
        dir,
        schema,
        tools,
        prompt,
    })?;
    claude::structured(&out)
}

/// Summarizes a project after a freeze and adds the summary to the journal as a suggestion.
pub fn summarize(cfg: &Config, slug: &str) -> Result<()> {
    let project = store::load(slug)?;
    let previous = store::journal_entries(&store::journal(slug))
        .iter()
        .rev()
        .filter(|(h, _)| h.ends_with("· frozen"))
        .nth(1)
        .and_then(|(h, _)| {
            chrono::NaiveDateTime::parse_from_str(h.get(..16)?, "%Y-%m-%d %H:%M").ok()
        })
        .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
        .map(|t| t.with_timezone(&Utc));
    let prompt = format!(
        "The user just set this project aside. Using only the facts below, write a short summary \
         of where the work stands, in two to four plain sentences, and suggest the next step in one \
         sentence. Do not invent details.\n\n{}",
        context(&project, previous)
    );
    let schema = json!({
        "type": "object",
        "properties": { "summary": { "type": "string" }, "next": { "type": "string" } },
        "required": ["summary", "next"]
    });
    let dir = store::project_dir(slug);
    let value = ask(cfg, &cfg.claude.summary_model, &dir, schema, &[], &prompt)?;
    let summary = value["summary"].as_str().unwrap_or_default().trim();
    let next = value["next"].as_str().unwrap_or_default().trim();
    if summary.is_empty() {
        return Ok(());
    }
    let mut body = format!("{summary}\n");
    if !next.is_empty() {
        body.push_str(&format!("\n**Suggested next:** {next}\n"));
    }
    store::append_journal(slug, "summary from Claude", &body)?;
    store::commit(&format!("Summarize {slug}"));
    ops::reindex_project(slug);
    Ok(())
}

/// Writes a short brief of what changed while a project was frozen.
pub fn brief(cfg: &Config, slug: &str) -> Result<()> {
    let project = store::load(slug)?;
    let cache = cache::load();
    let snapshot = store::load_mark(slug, MarkKind::Snapshot);
    let found = ops::since(&project, &cache.items, &store::notes(slug));
    let mut changes = String::new();
    for c in &found.changes {
        let _ = writeln!(changes, "- {}: {}", c.label, c.text);
    }
    let prompt = format!(
        "The user is returning to this project after a break. In three sentences or fewer, tell \
         them what changed and what most likely needs their attention first. Use only the facts \
         below.\n\nChanges since they left:\n{changes}\n{}",
        context(&project, snapshot.time)
    );
    let schema = json!({
        "type": "object",
        "properties": { "brief": { "type": "string" } },
        "required": ["brief"]
    });
    let value = ask(
        cfg,
        &cfg.claude.summary_model,
        &store::project_dir(slug),
        schema,
        &[],
        &prompt,
    )?;
    let text = value["brief"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    if !text.is_empty() {
        let brief = Brief {
            time: Utc::now(),
            text,
        };
        store::write_atomic(&brief_path(slug), &serde_json::to_vec(&brief)?)?;
    }
    Ok(())
}

pub struct Imported {
    pub title: String,
    pub source: String,
    pub link: String,
    pub path: std::path::PathBuf,
}

/// Finds a Teams thread or an email by link or search words through the Microsoft 365
/// connector, and saves a summary of it as a note.
pub fn import(cfg: &Config, slug: &str, query: &str) -> Result<Imported> {
    let tools = cfg.import_tools()?;
    let project = store::load(slug)?;
    let prompt = format!(
        "Find the Microsoft Teams conversation or Outlook email described below, using the \
         Microsoft 365 tools. If it is a link, open it. If it is a description, search for the \
         best match. Then summarize it for the project \"{}\": who said what, decisions, open \
         questions and anything asked of the user. Keep names and dates. Quote short key \
         passages exactly. If nothing matches, set found to false.\n\nWhat to find: {query}",
        project.name
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "found": { "type": "boolean" },
            "title": { "type": "string" },
            "source": { "type": "string", "enum": ["teams", "email"] },
            "link": { "type": "string" },
            "summary": { "type": "string" }
        },
        "required": ["found", "title", "source", "link", "summary"]
    });
    let dir = store::project_dir(slug);
    let value = ask(cfg, &cfg.claude.import_model, &dir, schema, &tools, &prompt)?;
    if !value["found"].as_bool().unwrap_or(false) {
        anyhow::bail!("Claude found nothing in Microsoft 365 matching {query}");
    }
    let field = |name: &str| value[name].as_str().unwrap_or_default().trim().to_string();
    let (title, source, link, summary) = (
        field("title"),
        field("source"),
        field("link"),
        field("summary"),
    );
    let path = ops::capture(
        slug,
        &title,
        if source.is_empty() { "teams" } else { &source },
        &link,
        &summary,
    )
    .context("could not save the imported note")?;
    Ok(Imported {
        title,
        source,
        link,
        path,
    })
}

/// What `draft_handoff` is doing, for a progress display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    ReadingClaude,
    ReadingProject,
    Writing,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::ReadingClaude => "Reading the Claude sessions",
            Stage::ReadingProject => "Reading the journal and items",
            Stage::Writing => "Writing the handoff",
        }
    }

    /// How far along the draft is, from 0 to 1, when this stage starts.
    pub fn progress(self) -> f32 {
        match self {
            Stage::ReadingClaude => 0.1,
            Stage::ReadingProject => 0.3,
            Stage::Writing => 0.5,
        }
    }
}

/// A handoff drafted by Claude for the user to check before freezing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    pub doing: String,
    pub next: String,
    /// Where the user left off, beside what the active plan records. Empty without a plan.
    pub left_off: String,
    /// A wait condition in the form `ctx wait` takes, checked by its parser.
    pub wait: Option<String>,
}

/// How much of each Claude transcript goes into the prompt, from its end.
const TRANSCRIPT_LIMIT: usize = 6000;
/// How much of a transcript file is read, from its end.
const TRANSCRIPT_TAIL: u64 = 512 * 1024;

/// Drafts Doing, Next and a wait condition for freezing the project, from the same project text
/// the brief uses, the recent journal and the project's running Claude sessions. `stage` hears
/// each stage as it starts.
pub fn draft_handoff(cfg: &Config, slug: &str, stage: &dyn Fn(Stage)) -> Result<Draft> {
    let project = store::load(slug)?;
    stage(Stage::ReadingClaude);
    let sessions = claude_text(cfg, &project);
    stage(Stage::ReadingProject);
    let journal = recent_journal(slug, 8);
    let planned = crate::planning::active(slug).is_some();
    let what = if planned {
        "The project follows the active plan below, which already records the step in progress \
         and the next step. Write where the user left off, in one to three plain sentences: only \
         what the plan does not record, such as work half done, uncommitted changes, a failing \
         test or a thread to pick up. Leave doing and next empty."
    } else {
        "Write what they were doing, in one or two plain sentences, and the next step, in one \
         sentence. Leave left_off empty."
    };
    let prompt = format!(
        "The user is setting this project aside and needs a handoff for when they come back. \
         Using only the facts below: {what} If the project is clearly waiting on something, \
         suggest a wait condition in one of these forms, using an item label from the list: \
         `activity <item>` (any comment, vote or change of state), `closed <item>`, `ci <item>`, `state <item> <state>`, `until <30m, 2h, \
         3d, a weekday or YYYY-MM-DD>`, or a short free-text description. Otherwise leave wait \
         empty. Do not invent details.\n\n{}\nRecent journal:\n{}\n{}",
        context(&project, None),
        journal,
        sessions
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "doing": { "type": "string" },
            "next": { "type": "string" },
            "left_off": { "type": "string" },
            "wait": { "type": "string" }
        },
        "required": ["doing", "next", "left_off", "wait"]
    });
    stage(Stage::Writing);
    let value = ask(
        cfg,
        &cfg.claude.summary_model,
        &store::project_dir(slug),
        schema,
        &[],
        &prompt,
    )?;
    let field = |name: &str| value[name].as_str().unwrap_or_default().trim().to_string();
    Ok(Draft {
        doing: field("doing"),
        next: field("next"),
        left_off: field("left_off"),
        wait: checked_wait(&project, &field("wait")),
    })
}

/// The suggested wait condition, if `ctx wait`'s parser takes it.
fn checked_wait(project: &Project, text: &str) -> Option<String> {
    let text = text.trim().trim_matches('`').trim();
    if text.is_empty() {
        return None;
    }
    let words: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    crate::wait::parse_shell(&words, |arg| ops::find_item(project, arg))
        .ok()
        .map(|_| text.to_string())
}

/// The latest messages of the project's running Claude sessions, for a prompt.
fn claude_text(cfg: &Config, project: &Project) -> String {
    let mut sessions = String::new();
    for (session, live) in ops::live_claudes(cfg, project) {
        let Some(path) = session.transcript() else {
            continue;
        };
        let text = transcript_text(&read_tail(&path, TRANSCRIPT_TAIL), TRANSCRIPT_LIMIT);
        if !text.is_empty() {
            let name = live.name.unwrap_or_else(|| session.label());
            let _ = writeln!(
                sessions,
                "\nClaude session {name}, latest messages:\n{text}"
            );
        }
    }
    sessions
}

/// The project's last `count` journal entries, oldest first, for a prompt.
fn recent_journal(slug: &str, count: usize) -> String {
    let mut journal: Vec<String> = store::journal_entries(&store::journal(slug))
        .into_iter()
        .rev()
        .take(count)
        .map(|(heading, body)| format!("## {heading}\n{}", clip(&body, 800)))
        .collect();
    journal.reverse();
    journal.join("\n")
}

/// How much of each note goes into the prompt.
const NOTE_LIMIT: usize = 1200;

/// The project's newest `count` notes, for a prompt.
fn notes_text(slug: &str, count: usize) -> String {
    let mut out = String::new();
    for note in store::notes(slug).into_iter().take(count) {
        let _ = writeln!(
            out,
            "\n### {} ({}, {})\n{}",
            note.title,
            note.source,
            note.captured.format("%Y-%m-%d"),
            clip(note.body.trim(), NOTE_LIMIT)
        );
    }
    out
}

/// What `assess` is doing, for a progress display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Refreshing,
    ReadingClaude,
    ReadingProject,
    Thinking,
}

impl Check {
    pub fn label(self) -> &'static str {
        match self {
            Check::Refreshing => "Updating the items from the forge",
            Check::ReadingClaude => "Reading the Claude sessions",
            Check::ReadingProject => "Reading the journal and notes",
            Check::Thinking => "Working out what's next",
        }
    }
}

/// Claude's view of where a project stands, made from fresh item states rather than the
/// handoff alone, kept in the project's `assessment.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Assessment {
    pub time: DateTime<Utc>,
    /// Where the work stands, in a few sentences.
    pub status: String,
    /// What or whom the project waits on, or empty when it waits on nothing.
    pub waiting_on: String,
    /// What the user is in the middle of. Empty in answers saved before ctx asked for it.
    #[serde(default)]
    pub doing: String,
    /// The one thing to do next.
    pub next: String,
    /// Whether the written next step and wait still match the facts.
    pub handoff_current: bool,
    /// What no longer matches, when `handoff_current` is false.
    pub handoff_note: String,
    /// A wait condition in the form `ctx wait` takes, checked by its parser.
    pub wait: Option<String>,
    /// Each remote item's status when Claude checked, by item key, so the panel can tell when
    /// the answer has fallen behind. Empty in answers saved before ctx kept it.
    #[serde(default)]
    pub seen: BTreeMap<String, String>,
    /// Whether the user chose to keep their handoff over this answer, so the panel folds it.
    #[serde(default)]
    pub kept: bool,
    /// Whether the user took something from this answer, such as its handoff or its wait, so
    /// the panel folds it once nothing is left to take.
    #[serde(default)]
    pub acted: bool,
}

impl Assessment {
    /// What changed in the project's items since Claude checked, such as `PR 4711: Active →
    /// Merged`, or `PR 4712 was added` for an item added to the project after the check. Empty
    /// when nothing changed, or when the answer predates `seen`.
    pub fn changes(&self, project: &Project, items: &BTreeMap<String, ItemState>) -> Vec<String> {
        if self.seen.is_empty() {
            return Vec::new();
        }
        project
            .items
            .iter()
            .filter(|e| e.item.is_remote())
            .filter_map(|e| {
                let (i, now) = (&e.item, items.get(&e.item.key())?);
                match self.seen.get(&i.key()) {
                    Some(was) if *was != now.status => {
                        Some(format!("{}: {was} → {}", i.label(), now.status))
                    }
                    None if e.added > self.time => Some(format!("{} was added", i.label())),
                    _ => None,
                }
            })
            .collect()
    }
}

fn assessment_path(slug: &str) -> std::path::PathBuf {
    store::project_dir(slug).join("assessment.json")
}

pub fn load_assessment(slug: &str) -> Option<Assessment> {
    serde_json::from_slice(&std::fs::read(assessment_path(slug)).ok()?).ok()
}

fn save_assessment(slug: &str, assessment: &Assessment) -> Result<()> {
    store::write_atomic(
        &assessment_path(slug),
        &serde_json::to_vec_pretty(assessment)?,
    )
}

/// Marks the project's last answer as one the user read and kept their own handoff over, and
/// returns it.
pub fn keep_handoff(slug: &str) -> Result<Assessment> {
    mark_assessment(slug, |a| a.kept = true)
}

/// Marks the project's last answer as one the user took something from, and returns it.
pub fn act_on_answer(slug: &str) -> Result<Assessment> {
    mark_assessment(slug, |a| a.acted = true)
}

fn mark_assessment(slug: &str, mark: impl FnOnce(&mut Assessment)) -> Result<Assessment> {
    let mut assessment = load_assessment(slug).context("Claude has not checked this project")?;
    mark(&mut assessment);
    save_assessment(slug, &assessment)?;
    Ok(assessment)
}

/// How recently an item must have been fetched for `assess` to use the cached state as is.
const FRESH_SECS: i64 = 120;

/// Works out where the project stands and what to do next. ctx itself refetches the project's
/// items that were not fetched in the last two minutes, so their states are current, then gives
/// Claude the items, the handoff, the recent journal, the newest notes and the running Claude
/// sessions as text, and asks it to check the written next step and wait against them. Claude
/// runs with no tools, so it fetches and reads nothing itself. The result is saved for the
/// panel. `check` hears each stage as it starts.
pub fn assess(cfg: &Config, slug: &str, check: &dyn Fn(Check)) -> Result<Assessment> {
    let project = store::load(slug)?;
    check(Check::Refreshing);
    let cached = cache::load();
    let stale: Vec<ItemRef> = project
        .refs()
        .filter(|i| i.is_remote())
        .filter(|i| {
            cached
                .items
                .get(&i.key())
                .is_none_or(|s| (Utc::now() - s.fetched).num_seconds() > FRESH_SECS)
        })
        .cloned()
        .collect();
    if !stale.is_empty() {
        crate::refresh::fetch(cfg, &stale, &|_| {});
    }
    check(Check::ReadingClaude);
    let sessions = claude_text(cfg, &project);
    check(Check::ReadingProject);
    let prompt = assess_prompt(
        &project,
        &context(&project, None),
        &recent_journal(slug, 12),
        &notes_text(slug, 3),
        &sessions,
        Utc::now(),
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "status": { "type": "string" },
            "waiting_on": { "type": "string" },
            "doing": { "type": "string" },
            "next": { "type": "string" },
            "handoff_current": { "type": "boolean" },
            "handoff_note": { "type": "string" },
            "wait": { "type": "string" }
        },
        "required": [
            "status", "waiting_on", "doing", "next", "handoff_current", "handoff_note", "wait"
        ]
    });
    check(Check::Thinking);
    let value = ask(
        cfg,
        &cfg.claude.next_model,
        &store::project_dir(slug),
        schema,
        &[],
        &prompt,
    )?;
    let mut assessment = read_assessment(&project, &value, Utc::now());
    let items = cache::load().items;
    assessment.seen = project
        .refs()
        .filter(|i| i.is_remote())
        .filter_map(|i| Some((i.key(), items.get(&i.key())?.status.clone())))
        .collect();
    if assessment.next.is_empty() && assessment.status.is_empty() {
        anyhow::bail!("Claude gave no answer");
    }
    save_assessment(slug, &assessment)?;
    Ok(assessment)
}

fn assess_prompt(
    project: &Project,
    context: &str,
    journal: &str,
    notes: &str,
    sessions: &str,
    now: DateTime<Utc>,
) -> String {
    let wait = match &project.wait {
        Some(w) => match &w.cleared {
            Some(c) => format!(
                "Written wait: {} (cleared: {})",
                w.condition.describe(),
                c.reason
            ),
            None => format!("Written wait: {}", w.condition.describe()),
        },
        None => "Written wait: none".to_string(),
    };
    let planned = crate::planning::active(&project.slug).is_some();
    let plan_rule = if planned {
        "The active plan below gives the order of the work: its step in progress and next step \
         are the written Doing and Next, and each wait belongs to a blocked step. When the next \
         thing to do is a step of the plan, name it by its ID, such as s4, at the start of next. \
         handoff_current is about the Left off note and the blocked steps' waits.\n\n"
    } else {
        ""
    };
    format!(
        "{plan_rule}The user is coming back to this project and cannot tell what the next step is. What \
         they wrote they were doing, the next step and the wait may be out of date. The item states, comments, \
         builds and commits below are current; the handoff and journal are what they wrote \
         earlier. Where the two disagree, trust the current facts.\n\n\
         Answer with:\n\
         - status: where the work stands now, in two or three plain sentences.\n\
         - waiting_on: what or whom the project waits on right now, naming the item and the \
         person when the facts say, or an empty string if it waits on nothing.\n\
         - doing: what the user is in the middle of now, in one plain sentence.\n\
         - next: the one thing the user should do next, concrete enough to start on, in one \
         sentence.\n\
         - handoff_current: true if what they wrote they were doing, the written next step and \
         the wait still match the facts.\n\
         - handoff_note: when handoff_current is false, what changed, in one sentence; \
         otherwise an empty string.\n\
         - wait: if the project waits on something, a wait condition in one of these forms, \
         using an item label from the list: `activity <item>` (any comment, vote or change of state), `closed <item>`, `ci <item>`, \
         `state <item> <state>`, `until <30m, 2h, 3d, a weekday or YYYY-MM-DD>`, or a short \
         free-text description. Otherwise an empty string.\n\n\
         Use only the facts below and do not invent details. If they do not say, say so.\n\n\
         Today is {today}.\n{wait}\n\n{context}\nRecent journal:\n{journal}\n\
         Newest notes:{notes}\n{sessions}",
        today = now.with_timezone(&chrono::Local).format("%Y-%m-%d %A"),
    )
}

/// Reads Claude's answer to the `assess` prompt, keeping a suggested wait only when it parses.
fn read_assessment(
    project: &Project,
    value: &serde_json::Value,
    time: DateTime<Utc>,
) -> Assessment {
    let field = |name: &str| value[name].as_str().unwrap_or_default().trim().to_string();
    let handoff_current = value["handoff_current"].as_bool().unwrap_or(true);
    Assessment {
        time,
        status: field("status"),
        waiting_on: field("waiting_on"),
        doing: field("doing"),
        next: field("next"),
        handoff_current,
        handoff_note: if handoff_current {
            String::new()
        } else {
            field("handoff_note")
        },
        wait: checked_wait(project, &field("wait")),
        seen: BTreeMap::new(),
        kept: false,
        acted: false,
    }
}

fn read_tail(path: &Path, bytes: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(bytes)));
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// The user's and Claude's text messages from the end of a transcript, oldest first, at most
/// `limit` characters, but always the last one. Tool calls and results are left out.
fn transcript_text(jsonl: &str, limit: usize) -> String {
    let mut messages = Vec::new();
    for line in jsonl.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let who = match value["type"].as_str() {
            Some("user") => "User",
            Some("assistant") => "Claude",
            _ => continue,
        };
        let text = match &value["message"]["content"] {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        let text = text.trim();
        if !text.is_empty() {
            messages.push(format!("{who}: {}", clip(text, 1500)));
        }
    }
    let mut out = Vec::new();
    let mut used = 0;
    for m in messages.iter().rev() {
        used += m.chars().count();
        if used > limit && !out.is_empty() {
            break;
        }
        out.push(m.as_str());
    }
    out.reverse();
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Entry, State};

    #[test]
    fn the_brief_context_carries_the_active_plan() {
        let _home = crate::store::testing::TempHome::new("brief-plan");
        let project = store::create("Work", None).unwrap();
        assert!(!context(&project, None).contains("Active Plan"));
        assert!(!assess_prompt(&project, "", "", "", "", Utc::now()).contains("ID, such as s4"));
        let mut plan = crate::plan::Plan::new("Ship", crate::plan::PlanStatus::Active);
        plan.add("Wire it", "", crate::plan::Position::Last)
            .unwrap();
        let stamp = crate::plan::Stamp {
            time: Utc::now(),
            author: crate::plan::Author::User,
        };
        crate::planning::create(&project.slug, plan, &stamp).unwrap();
        let text = context(&store::load(&project.slug).unwrap(), None);
        assert!(text.contains("Active Plan: Ship"), "{text}");
        assert!(text.contains("s1 Wire it [todo]"), "{text}");
        let project = store::load(&project.slug).unwrap();
        let prompt = assess_prompt(&project, "", "", "", "", Utc::now());
        assert!(prompt.contains("name it by its ID, such as s4"), "{prompt}");
    }

    #[test]
    fn the_brief_context_says_where_the_user_left_off_and_whether_it_is_stale() {
        let _home = crate::store::testing::TempHome::new("brief-left-off");
        let project = store::create("Work", None).unwrap();
        let mut plan = crate::plan::Plan::new("Ship", crate::plan::PlanStatus::Active);
        plan.add("Wire it", "", crate::plan::Position::Last)
            .unwrap();
        plan.add("Test it", "", crate::plan::Position::Last)
            .unwrap();
        let stamp = crate::plan::Stamp {
            time: Utc::now(),
            author: crate::plan::Author::User,
        };
        let plan = crate::planning::create(&project.slug, plan, &stamp).unwrap();
        crate::ops::set_left_off(&project.slug, "half way through the parser").unwrap();
        let text = context(&store::load(&project.slug).unwrap(), None);
        assert!(
            text.contains("\nLeft off: half way through the parser\n"),
            "{text}"
        );
        crate::planning::change(&project.slug, &plan.slug, &stamp, |p| {
            Ok(((), p.done(&p.find_step("s1")?, "")?))
        })
        .unwrap();
        let text = context(&store::load(&project.slug).unwrap(), None);
        assert!(
            text.contains("Left off (written at s1; the plan is now at s2): half way"),
            "{text}"
        );
    }

    #[test]
    fn a_transcript_gives_its_latest_text_messages() {
        let jsonl = [
            r#"{"type":"user","message":{"role":"user","content":"fix the parser"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Fixed it."}]}}"#,
            r#"{"type":"cost-state","sessionId":"x"}"#,
            "not json",
        ]
        .join("\n");
        assert_eq!(
            transcript_text(&jsonl, 1000),
            "User: fix the parser\nClaude: Fixed it."
        );
        assert_eq!(transcript_text(&jsonl, 5), "Claude: Fixed it.");
    }

    fn project() -> Project {
        Project {
            name: "p".into(),
            slug: "p".into(),
            state: State::Live,
            created: Utc::now(),
            workspace: "p".into(),
            dir: None,
            doing: String::new(),
            next: String::new(),
            handoff: None,
            left_off: None,
            wait: None,
            claude_sessions: Vec::new(),
            dismissed: Vec::new(),
            layout: Vec::new(),
            items: vec![Entry {
                added: Utc::now(),
                item: ItemRef::AdoPr { id: 4711 },
            }],
        }
    }

    #[test]
    fn a_suggested_wait_is_kept_only_when_it_parses() {
        let project = project();
        assert_eq!(
            checked_wait(&project, "`closed 4711`").as_deref(),
            Some("closed 4711")
        );
        assert_eq!(checked_wait(&project, "closed 99"), None);
        assert_eq!(checked_wait(&project, "until soonish"), None);
        assert_eq!(
            checked_wait(&project, "answer from jdoe").as_deref(),
            Some("answer from jdoe")
        );
        assert_eq!(checked_wait(&project, "  "), None);
    }

    #[test]
    fn an_assessment_keeps_a_wait_that_parses_and_drops_a_note_on_a_current_handoff() {
        let project = project();
        let value = json!({
            "status": " PR 4711 is approved. ",
            "waiting_on": "the build on PR 4711",
            "doing": " Getting PR 4711 merged. ",
            "next": "Merge PR 4711.",
            "handoff_current": true,
            "handoff_note": "ignored",
            "wait": "ci 4711"
        });
        let a = read_assessment(&project, &value, Utc::now());
        assert_eq!(a.status, "PR 4711 is approved.");
        assert_eq!(a.doing, "Getting PR 4711 merged.");
        assert_eq!(a.next, "Merge PR 4711.");
        assert!(a.handoff_current && a.handoff_note.is_empty());
        assert_eq!(a.wait.as_deref(), Some("ci 4711"));

        let stale = json!({
            "status": "s", "waiting_on": "", "next": "n",
            "handoff_current": false, "handoff_note": "PR 4711 merged.", "wait": "ci 99"
        });
        let a = read_assessment(&project, &stale, Utc::now());
        assert!(!a.handoff_current);
        assert_eq!(a.handoff_note, "PR 4711 merged.");
        assert_eq!(a.wait, None);
    }

    #[test]
    fn an_assessment_lists_the_items_whose_status_changed_since_it_was_made() {
        let mut project = project();
        let a = Assessment {
            time: Utc::now() - chrono::Duration::hours(1),
            seen: BTreeMap::from([("pr-4711".to_string(), "Active".to_string())]),
            ..Assessment::default()
        };
        let state = |status: &str| crate::item::ItemState::new("t", status, Default::default());
        let mut items = BTreeMap::from([("pr-4711".to_string(), state("Active"))]);
        assert!(a.changes(&project, &items).is_empty());

        items.insert("pr-4711".into(), state("Merged"));
        project.items.push(crate::store::Entry {
            added: Utc::now(),
            item: ItemRef::AdoPr { id: 4712 },
        });
        items.insert("pr-4712".into(), state("Active"));
        // An item already in the project at the check, but not fetched then, is not news.
        project.items.push(crate::store::Entry {
            added: Utc::now() - chrono::Duration::days(1),
            item: ItemRef::AdoPr { id: 4713 },
        });
        items.insert("pr-4713".into(), state("Active"));
        assert_eq!(
            a.changes(&project, &items),
            ["PR 4711: Active → Merged", "PR 4712 was added"]
        );
        assert!(Assessment::default().changes(&project, &items).is_empty());
    }

    #[test]
    fn the_assess_prompt_names_the_written_wait_and_the_date() {
        let mut project = project();
        let prompt = assess_prompt(&project, "Items:\n", "", "", "", Utc::now());
        assert!(prompt.contains("Written wait: none"));
        assert!(prompt.contains("Today is "));
        project.wait = Some(crate::wait::Wait::new(crate::wait::Condition::Command {
            label: "the deploy".into(),
        }));
        let prompt = assess_prompt(&project, "", "", "", "", Utc::now());
        assert!(prompt.contains("Written wait: "));
        assert!(!prompt.contains("Written wait: none"));
    }

    #[test]
    fn keeping_the_handoff_marks_the_saved_answer_and_survives_a_reload() {
        let _home = crate::store::testing::TempHome::new("keep-handoff");
        assert!(keep_handoff("demo").is_err());
        let a = Assessment {
            next: "Ask about the retry limit.".into(),
            ..Assessment::default()
        };
        save_assessment("demo", &a).unwrap();
        assert!(!load_assessment("demo").unwrap().kept);
        assert!(keep_handoff("demo").unwrap().kept);
        assert!(!load_assessment("demo").unwrap().acted);
        assert!(act_on_answer("demo").unwrap().acted);
        let reloaded = load_assessment("demo").unwrap();
        assert!(reloaded.kept && reloaded.acted);
        assert_eq!(reloaded.next, a.next);
    }

    #[test]
    fn an_answer_saved_before_ctx_kept_the_flag_is_not_kept() {
        let old = r#"{"time":"2026-11-01T00:00:00Z","status":"","waiting_on":"","next":"x",
            "handoff_current":true,"handoff_note":"","wait":null}"#;
        let a = serde_json::from_str::<Assessment>(old).unwrap();
        assert!(!a.kept && !a.acted);
    }
}
