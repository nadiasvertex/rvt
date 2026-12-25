use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::Deserialize;

use crate::cache;
use crate::config::Config;
use crate::ops;
use crate::plan::{Author, Stamp};
use crate::planning;
use crate::refresh;
use crate::store::{self, ClaudeSession, State};
use crate::terminals::Terminals;
use crate::wait::{Condition, Event, EventKind};

/// How often wait conditions are checked between refreshes. Dates and events written while the
/// watcher sleeps are picked up within this time.
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// An item whose state has not changed for this many refreshes is refreshed less often.
const QUIET_ROUNDS: u32 = 10;
const QUIET_EVERY: u32 = 4;

fn pid_path() -> PathBuf {
    store::home().join("watch.pid")
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The pid of a running watcher, if any.
pub fn running() -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(pid_path())
        .ok()?
        .trim()
        .parse()
        .ok()?;
    (pid != std::process::id() && alive(pid)).then_some(pid)
}

/// Refreshes items every few minutes and checks wait conditions every few seconds. With
/// `daemon`, a second watcher exits at once and the watcher stops when the front end does.
pub fn run(cfg: &Config, terminals: &dyn Terminals, daemon: bool, once: bool) -> Result<()> {
    if let Some(pid) = running() {
        if daemon {
            return Ok(());
        }
        bail!("ctx watch is already running as pid {pid}");
    }
    store::write_atomic(&pid_path(), std::process::id().to_string().as_bytes())?;
    let interval = Duration::from_secs(cfg.watch.interval_minutes.max(1) * 60);
    let mut quiet: HashMap<String, u32> = HashMap::new();
    let mut round: u32 = 0;
    let mut next_refresh = Instant::now();
    loop {
        if Instant::now() >= next_refresh {
            refresh_round(cfg, round, &mut quiet);
            round = round.wrapping_add(1);
            next_refresh = Instant::now() + interval;
        }
        check_all(terminals);
        if once {
            break;
        }
        if daemon && !terminals.running() {
            break;
        }
        thread::sleep(CHECK_EVERY);
    }
    if running().is_none() {
        let _ = std::fs::remove_file(pid_path());
    }
    Ok(())
}

/// The age past which the watcher has missed an item. Quiet items wait `QUIET_EVERY` rounds, and
/// twice that allows for the time the rounds themselves take.
pub fn overdue_secs(cfg: &Config) -> i64 {
    (cfg.watch.interval_minutes.max(1) * 60 * u64::from(QUIET_EVERY) * 2) as i64
}

fn refresh_round(cfg: &Config, round: u32, quiet: &mut HashMap<String, u32>) {
    let interval = (cfg.watch.interval_minutes.max(1) * 60) as i64;
    crate::inbox::refresh(cfg, interval);
    let projects = store::list();
    let before = cache::load();
    let due: Vec<_> = refresh::wanted(&projects, None)
        .into_iter()
        .filter(|r| {
            quiet.get(&r.key()).copied().unwrap_or(0) < QUIET_ROUNDS || round % QUIET_EVERY == 0
        })
        .collect();
    refresh::fetch(cfg, &due, &|_| {});
    let after = cache::load();
    for item in &due {
        let key = item.key();
        let same = match (before.items.get(&key), after.items.get(&key)) {
            (Some(a), Some(b)) => {
                a.status == b.status
                    && a.comments == b.comments
                    && a.head == b.head
                    && a.ci == b.ci
                    && a.conflicts == b.conflicts
            }
            _ => false,
        };
        let count = quiet.entry(key).or_insert(0);
        *count = if same { count.saturating_add(1) } else { 0 };
    }
}

fn check_all(terminals: &dyn Terminals) {
    for project in store::list() {
        let watched = project.waiting()
            || crate::planning::active(&project.slug).is_some_and(|p| p.blocked().next().is_some());
        if project.state != State::Done && watched {
            ops::evaluate(terminals, &project.slug);
        }
    }
}

/// The fields of a Claude Code hook payload that ctx reads. All are optional so that a change
/// in the payload cannot make a hook fail.
#[derive(Debug, Default, Deserialize)]
struct HookPayload {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    /// Notification text, such as a permission request.
    #[serde(default)]
    message: Option<String>,
    /// Claude's last reply, sent with Stop.
    #[serde(default)]
    last_assistant_message: Option<String>,
    /// The tool a PostToolUse hook reports on, and its input.
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: Option<serde_json::Value>,
}

impl HookPayload {
    /// Reads a payload, taking an unreadable one as empty.
    fn parse(input: &str) -> HookPayload {
        serde_json::from_str(input).unwrap_or_default()
    }
}

/// Handles a Claude Code hook. Does nothing outside a project session, and never fails, so a
/// hook cannot get in Claude's way.
pub fn event(terminals: &dyn Terminals, kind: &str) -> Result<()> {
    let Some(slug) = std::env::var("CTX_PROJECT").ok().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if store::load(&slug).is_err() {
        return Ok(());
    }
    let mut input = String::new();
    if !std::io::stdin().is_terminal() {
        let _ = std::io::stdin().read_to_string(&mut input);
    }
    let payload = HookPayload::parse(&input);
    if matches!(kind, "plan-approved" | "prompt") {
        if let Some(text) = plan_hook(&slug, kind, &payload) {
            print!("{text}");
        }
        return Ok(());
    }
    let kind = match kind {
        "claude-start" | "session-start" => EventKind::ClaudeStart,
        "claude-end" | "session-end" => EventKind::ClaudeEnd,
        "claude-stop" | "stop" => EventKind::ClaudeStop,
        "claude-notification" | "notification" => EventKind::ClaudeNotification,
        _ => return Ok(()),
    };
    let terminal = terminals.current_terminal();
    let event = Event {
        time: Utc::now(),
        kind,
        terminal: terminal.clone(),
        session: payload.session_id.clone(),
        detail: payload
            .message
            .or(payload.last_assistant_message)
            .map(|m| crate::item::snippet(&m).chars().take(200).collect())
            .unwrap_or_default(),
    };
    let _ = store::record_event(&slug, &event);
    if matches!(kind, EventKind::ClaudeStart | EventKind::ClaudeStop) {
        if let Some(cwd) = &payload.cwd {
            let _ = ops::track_worktree(&slug, cwd);
        }
    }
    if kind == EventKind::ClaudeStart {
        if let Some(id) = payload.session_id {
            let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
            let mut lost = Vec::new();
            let _ = store::update(&slug, |p| {
                let name = p
                    .claude_sessions
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.name.clone());
                lost = p.add_claude_session(
                    ClaudeSession {
                        id,
                        started: Utc::now(),
                        cwd: payload.cwd,
                        terminal,
                        config_dir,
                        name,
                        frozen: None,
                    },
                    ClaudeSession::resumable,
                );
            });
            for s in lost {
                let _ = store::append_journal(
                    &slug,
                    &format!("frozen Claude session {} lost", s.label()),
                    "Its transcript is gone, so it can no longer be resumed.\n",
                );
            }
        }
        if let Some(summary) = planning::session_summary(&slug) {
            print!("{summary}");
        }
    } else {
        ops::evaluate(terminals, &slug);
    }
    Ok(())
}

/// Handles the hooks that concern the active plan, and returns what Claude is given: for
/// `plan-approved`, the approved plan from plan mode is captured and Claude is told its step IDs;
/// for `prompt`, answers the user gave in the app since the last prompt.
fn plan_hook(slug: &str, kind: &str, payload: &HookPayload) -> Option<String> {
    match kind {
        "plan-approved" => {
            if payload
                .tool_name
                .as_deref()
                .is_some_and(|t| t != "ExitPlanMode")
            {
                return None;
            }
            let text = payload.tool_input.as_ref()?.get("plan")?.as_str()?;
            let stamp = Stamp {
                time: Utc::now(),
                author: Author::User,
            };
            let captured = planning::capture(slug, text, &stamp).ok()?;
            let context = approved_context(slug, &captured);
            let output = serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": context,
                }
            });
            Some(format!("{output}\n"))
        }
        "prompt" => {
            let stamp = Stamp {
                time: Utc::now(),
                author: Author::Claude {
                    session: payload.session_id.clone(),
                },
            };
            planning::take_answers(slug, &stamp).ok().flatten()
        }
        _ => None,
    }
}

fn approved_context(slug: &str, captured: &planning::Captured) -> String {
    let (plan, lead) = match captured {
        planning::Captured::Added(plan) => (
            plan,
            format!("ctx added the approved plan to project {slug} as its active plan."),
        ),
        planning::Captured::Revised { plan, dropped } => {
            let mut lead = format!(
                "ctx updated the active plan of project {slug} with the approved text. Steps \
                 whose titles match kept their IDs and progress."
            );
            if !dropped.is_empty() {
                lead.push_str(&format!(" Dropped steps: {}.", dropped.join("; ")));
            }
            (plan, lead)
        }
    };
    let mut out = format!(
        "{lead} Record progress with `ctx plan start` and `ctx plan done` as the ctx skill \
         says, not by editing a Markdown file.\nSteps of {} (--plan {}):\n",
        plan.title, plan.slug
    );
    for step in &plan.steps {
        out.push_str(&format!(
            "  {} {} [{}]\n",
            step.id,
            step.title,
            step.status.label()
        ));
    }
    out
}

/// Runs a command in the foreground and records when it exits. Unless the project already
/// waits on something, it waits on this command.
pub fn run_command(terminals: &dyn Terminals, args: &[String], set_wait: bool) -> Result<i32> {
    let Some((program, rest)) = args.split_first() else {
        bail!("usage: ctx run [--no-wait] -- <command> [args...]");
    };
    let slug = std::env::var("CTX_PROJECT")
        .ok()
        .filter(|s| store::load(s).is_ok());
    let label = args.join(" ");
    if let Some(slug) = &slug {
        let _ = store::record_event(
            slug,
            &Event {
                time: Utc::now(),
                kind: EventKind::CommandStart,
                terminal: terminals.current_terminal(),
                session: None,
                detail: label.clone(),
            },
        );
        let waiting = store::load(slug).is_ok_and(|p| p.waiting());
        if set_wait && !waiting {
            ops::set_wait(
                terminals,
                slug,
                Some(Condition::Command {
                    label: label.clone(),
                }),
            )?;
        }
    }
    let status = Command::new(program)
        .args(rest)
        .status()
        .with_context(|| format!("could not start {program}"))?;
    let code = status.code().unwrap_or(1);
    if let Some(slug) = &slug {
        let _ = store::record_event(
            slug,
            &Event {
                time: Utc::now(),
                kind: EventKind::CommandExit,
                terminal: terminals.current_terminal(),
                session: None,
                detail: code.to_string(),
            },
        );
        ops::evaluate(terminals, slug);
    }
    Ok(code)
}

/// The hooks that `hooks_snippet` installs, by the argument they pass to `ctx event`.
const HOOK_KINDS: [&str; 6] = [
    "claude-start",
    "claude-end",
    "claude-stop",
    "claude-notification",
    "prompt",
    "plan-approved",
];

/// The `settings.json` files under these Claude config directories that run ctx's hooks but
/// lack some of those `hooks_snippet` now installs, so `ctx hooks` should be merged in again.
/// Files that run none of ctx's hooks are left alone: those Claude setups do not use them.
pub fn hooks_lacking(config_dirs: &[PathBuf]) -> Vec<PathBuf> {
    config_dirs
        .iter()
        .map(|dir| dir.join("settings.json"))
        .filter(|path| {
            let Ok(text) = std::fs::read_to_string(path) else {
                return false;
            };
            let has = |kind: &str| text.contains(&format!(" event {kind}\""));
            HOOK_KINDS.iter().any(|k| has(k)) && !HOOK_KINDS.iter().all(|k| has(k))
        })
        .collect()
}

pub fn hooks_snippet() -> String {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "ctx".into());
    let hook = |kind: &str| serde_json::json!([{ "hooks": [{ "type": "command", "command": format!("{exe} event {kind}") }] }]);
    let value = serde_json::json!({
        "hooks": {
            "SessionStart": hook("claude-start"),
            "SessionEnd": hook("claude-end"),
            "Stop": hook("claude-stop"),
            "Notification": hook("claude-notification"),
            "UserPromptSubmit": hook("prompt"),
            "PostToolUse": [{
                "matcher": "ExitPlanMode",
                "hooks": [{ "type": "command", "command": format!("{exe} event plan-approved") }],
            }],
        }
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::StepStatus;
    use crate::plan::storage;
    use crate::store::testing::TempHome;

    const APPROVED: &str = r##"{
  "session_id": "0b1c2d3e-4f50-6172-8394-a5b6c7d8e9f0",
  "transcript_path": "/Users/me/.claude/projects/x/0b1c2d3e.jsonl",
  "cwd": "/work/rvt",
  "permission_mode": "plan",
  "hook_event_name": "PostToolUse",
  "tool_name": "ExitPlanMode",
  "tool_input": {
    "plan": "# Ship the widget\n\nMake the widget shippable.\n\n## Steps\n\n### Step 1: Write the widget\n\n- [ ] it compiles\n\n### Step 2: Test the widget\n\nRun the tests.\n"
  },
  "tool_response": {"plan": "...", "isAgent": false}
}"##;

    fn approved(plan: &str) -> String {
        let mut payload: serde_json::Value = serde_json::from_str(APPROVED).unwrap();
        payload["tool_input"]["plan"] = plan.into();
        payload.to_string()
    }

    fn hook(kind: &str, input: &str) -> Option<String> {
        plan_hook("work", kind, &HookPayload::parse(input))
    }

    fn context(output: &str) -> String {
        let value: serde_json::Value = serde_json::from_str(output).unwrap();
        assert_eq!(value["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        value["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn an_approved_plan_becomes_the_active_plan_and_claude_is_told_its_steps() {
        let _home = TempHome::new("hook-approved");
        store::create("Work", None).unwrap();
        let output = hook("plan-approved", APPROVED).unwrap();
        let context = context(&output);
        assert!(context.contains("s1 Write the widget [todo]"), "{context}");
        assert!(context.contains("s2 Test the widget"), "{context}");
        let plan = planning::active("work").unwrap();
        assert_eq!(plan.title, "Ship the widget");
        assert_eq!(plan.steps[0].checks.len(), 1);
    }

    #[test]
    fn approving_the_plan_again_keeps_the_progress_of_matching_steps() {
        let _home = TempHome::new("hook-reapproved");
        store::create("Work", None).unwrap();
        hook("plan-approved", APPROVED).unwrap();
        let slug = planning::active_slug("work").unwrap();
        let stamp = Stamp {
            time: Utc::now(),
            author: Author::User,
        };
        planning::change("work", &slug, &stamp, |p| {
            Ok(((), p.done(&p.find_step("s1")?, "written")?))
        })
        .unwrap();
        let revised = "# Ship the widget\n\n## Steps\n\n### Step 1: Write the widget\n\n\
                       ### Step 2: Document the widget\n\n### Step 3: Test the widget\n";
        let context = context(&hook("plan-approved", &approved(revised)).unwrap());
        assert!(context.contains("kept their IDs"), "{context}");
        let (plans, _) = storage::list("work");
        assert_eq!(plans.len(), 1);
        let plan = &plans[0];
        let steps: Vec<(&str, &str)> = plan
            .steps
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str()))
            .collect();
        assert_eq!(
            steps,
            [
                ("s1", "Write the widget"),
                ("s3", "Document the widget"),
                ("s2", "Test the widget")
            ]
        );
        assert_eq!(plan.steps[0].status, StepStatus::Done);
    }

    #[test]
    fn a_plan_without_steps_is_kept_as_one_step() {
        let _home = TempHome::new("hook-no-steps");
        store::create("Work", None).unwrap();
        let text = "# Fix the flaky test\n\nRetry the socket read, then run it 100 times.\n";
        hook("plan-approved", &approved(text)).unwrap();
        let plan = planning::active("work").unwrap();
        assert_eq!(plan.title, "Fix the flaky test");
        assert_eq!(plan.steps.len(), 1);
        assert!(plan.steps[0].body.contains("100 times"));
    }

    #[test]
    fn a_malformed_payload_changes_nothing() {
        let _home = TempHome::new("hook-malformed");
        store::create("Work", None).unwrap();
        let journal = || std::fs::read_to_string(store::project_dir("work").join("journal.md"));
        let before = journal().ok();
        let mut other_tool: serde_json::Value = serde_json::from_str(APPROVED).unwrap();
        other_tool["tool_name"] = "Bash".into();
        for input in [
            "",
            "not json",
            r#"{"tool_name": "ExitPlanMode"}"#,
            r#"{"tool_name": "ExitPlanMode", "tool_input": {"plan": 7}}"#,
            r#"{"tool_name": "ExitPlanMode", "tool_input": {"plan": "   "}}"#,
            &other_tool.to_string(),
        ] {
            assert_eq!(hook("plan-approved", input), None, "{input}");
        }
        assert!(storage::list("work").0.is_empty());
        assert_eq!(journal().ok(), before);
    }

    #[test]
    fn answers_reach_the_next_prompt_once() {
        let _home = TempHome::new("hook-answers");
        store::create("Work", None).unwrap();
        hook("plan-approved", APPROVED).unwrap();
        let prompt =
            r#"{"session_id": "abc", "hook_event_name": "UserPromptSubmit", "prompt": "go on"}"#;
        assert_eq!(hook("prompt", prompt), None);
        let slug = planning::active_slug("work").unwrap();
        let stamp = Stamp {
            time: Utc::now(),
            author: Author::User,
        };
        planning::change("work", &slug, &stamp, |p| {
            let (q, mut changes) = p.ask("Which colour?", &stamp)?;
            changes.extend(p.answer(&q, "Blue.", &stamp)?);
            Ok(((), changes))
        })
        .unwrap();
        let text = hook("prompt", prompt).unwrap();
        assert!(
            text.contains("q1 Which colour?\n    Answer: Blue."),
            "{text}"
        );
        assert_eq!(hook("prompt", prompt), None);
    }

    #[test]
    fn the_session_summary_stays_within_its_lines() {
        let _home = TempHome::new("hook-summary");
        store::create("Work", None).unwrap();
        assert_eq!(planning::session_summary("work"), None);
        let mut plan = String::from("# Long\n\n## Steps\n\n### Step 1: First\n\n");
        for n in 0..60 {
            plan.push_str(&format!("line {n}\n"));
        }
        hook("plan-approved", &approved(&plan)).unwrap();
        let slug = planning::active_slug("work").unwrap();
        let stamp = Stamp {
            time: Utc::now(),
            author: Author::User,
        };
        planning::change("work", &slug, &stamp, |p| {
            let mut changes = Vec::new();
            for n in 0..40 {
                changes.extend(p.ask(&format!("Question {n}?"), &stamp)?.1);
            }
            Ok(((), changes))
        })
        .unwrap();
        let summary = planning::session_summary("work").unwrap();
        assert_eq!(summary.lines().count(), 40, "{summary}");
        assert!(summary.starts_with("This ctx project has an active plan."));
        assert!(summary.ends_with("prints the rest.\n"));
    }

    #[test]
    fn settings_with_older_ctx_hooks_are_found_and_others_left_alone() {
        let home = TempHome::new("hooks-lacking");
        let dir = |name: &str, settings: Option<&str>| {
            let dir = home.dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(text) = settings {
                std::fs::write(dir.join("settings.json"), text).unwrap();
            }
            dir
        };
        let old = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command",
            "command": "/bin/ctx event claude-start"}]}]}}"#;
        let dirs = [
            dir("old", Some(old)),
            dir("current", Some(&hooks_snippet())),
            dir("none", Some(r#"{"model": "opus"}"#)),
            dir("missing", None),
        ];
        assert_eq!(hooks_lacking(&dirs), [dirs[0].join("settings.json")]);
    }

    #[test]
    fn the_hooks_snippet_has_the_plan_hooks() {
        let value: serde_json::Value = serde_json::from_str(&hooks_snippet()).unwrap();
        let hooks = &value["hooks"];
        assert_eq!(hooks["PostToolUse"][0]["matcher"], "ExitPlanMode");
        let command = |event: &str, i: usize| {
            hooks[event][i]["hooks"][0]["command"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        assert!(command("PostToolUse", 0).ends_with(" event plan-approved"));
        assert!(command("UserPromptSubmit", 0).ends_with(" event prompt"));
        assert!(command("SessionStart", 0).ends_with(" event claude-start"));
    }
}
