//! `ctx plan`: plans in a project, for Claude to record progress and for the user to read.

use std::io::Read;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use ctx_core::plan::{self, Plan, PlanStatus, Position, markdown, storage};
use ctx_core::planning::{self, Detail};
use ctx_core::terminals::Terminals;
use ctx_core::{ops, store, wait};

use super::{Cli, flag_project, take_flag, take_value};

pub const USAGE: &str = "ctx plan: plans in a project, step by step

usage:
  ctx plan list                       the project's plans and their progress
  ctx plan new [--from FILE | -]      import a Markdown plan, or start an empty one
        [--title T] [--draft]         importing the file of an open plan updates that plan
  ctx plan show [--full] [--json]     the active plan: goal, current step, what comes next
  ctx plan activate <plan>            make a plan the active one
  ctx plan start <step>               mark a step as being worked on
  ctx plan note <step> -m TEXT        add a progress note to a step
  ctx plan check <step> <n>           tick a step's check n
  ctx plan done <step> [-m TEXT]      finish a step and write it to the journal
  ctx plan skip <step> -m TEXT        skip a step, saying why
  ctx plan block <step> <condition>   block a step on what ctx wait takes; unblock <step> undoes it
  ctx plan add <title> [--after S | --first] [--body TEXT | --body -] [--needs S,S]
  ctx plan needs <step> <step>...     the steps a step needs finished first; --none clears them
  ctx plan next <title> [--body TEXT]  add a step to do next, after the step in progress
  ctx plan edit <step> [--title T] [--body TEXT | --body -]
  ctx plan move <step> (--after S | --first | --last)
  ctx plan decide TEXT [--why TEXT]   record a decision
  ctx plan ask TEXT                   ask the user a question
  ctx plan answer <question> TEXT     answer a question
  ctx plan finish [--abandon]         close the plan
  ctx plan export [--to FILE]         write the plan as Markdown, to its file or stdout

A step is named by its ID, such as s3, or a unique start of its title. Every command takes
--project NAME, and --plan NAME for a plan other than the active one. -m - and --body - read
stdin.";

pub fn run(mut args: Vec<String>) -> Result<i32> {
    let sub = if args.is_empty() {
        String::new()
    } else {
        args.remove(0)
    };
    if matches!(sub.as_str(), "" | "help" | "-h" | "--help") || super::wants_help(&args) {
        println!("{USAGE}");
        return Ok(0);
    }
    let slug = flag_project(&mut args)?;
    let project = store::load(&slug)?;
    let plan_name = take_value(&mut args, "--plan");
    let stamp = planning::stamp(&project);
    let target = || planning::resolve(&slug, plan_name.as_deref());
    match sub.as_str() {
        "list" | "ls" => {
            let (plans, errors) = storage::list(&slug);
            let active = planning::active_slug(&slug);
            for plan in &plans {
                let (finished, total) = plan.progress();
                let mark = if active.as_deref() == Some(plan.slug.as_str()) {
                    '*'
                } else {
                    ' '
                };
                println!(
                    "{mark} {:<28} {:<9} {finished}/{total}  {}",
                    plan.slug,
                    plan.status.label(),
                    plan.title
                );
            }
            if plans.is_empty() {
                println!("{slug} has no plans; ctx plan new adds one");
            }
            for e in errors {
                eprintln!("could not read a plan: {e:#}");
            }
            Ok(0)
        }
        "new" => new(&slug, &mut args, &stamp),
        "show" => {
            let json = take_flag(&mut args, "--json");
            let detail = if take_flag(&mut args, "--full") {
                Detail::Full
            } else {
                Detail::Summary
            };
            reject_rest(&args)?;
            let plan = storage::load(&slug, &target()?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                print!("{}", planning::show(&plan, detail));
            }
            Ok(0)
        }
        "activate" => {
            let name = rest(&args).context("usage: ctx plan activate <plan>")?;
            let plan = planning::resolve(&slug, Some(&name))?;
            let plan = planning::activate(&slug, &plan, &stamp)?;
            println!("{} is the active plan of {slug}", plan.title);
            Ok(0)
        }
        "start" => step_change(&slug, &target()?, &args, &stamp, "started", |p, id, _| {
            p.start(id)
        }),
        "note" => {
            let text = message(&mut args)?.context("usage: ctx plan note <step> -m TEXT")?;
            step_change(&slug, &target()?, &args, &stamp, "noted", |p, id, s| {
                p.note(id, &text, s)
            })
        }
        "check" => {
            let number: usize = args
                .pop()
                .and_then(|n| n.parse().ok())
                .context("usage: ctx plan check <step> <n>, n counted from 1")?;
            step_change(&slug, &target()?, &args, &stamp, "checked", |p, id, _| {
                p.check(id, number)
            })
        }
        "done" => {
            let text = message(&mut args)?.unwrap_or_default();
            let name = rest(&args).context("usage: ctx plan done <step> [-m TEXT]")?;
            let (plan, id) = planning::finish_step(&slug, &target()?, &name, &[], &text, &stamp)?;
            report(&plan, &id, "done");
            Ok(0)
        }
        "skip" => {
            let reason = message(&mut args)?.context("usage: ctx plan skip <step> -m REASON")?;
            step_change(&slug, &target()?, &args, &stamp, "skipped", |p, id, _| {
                p.skip(id, &reason)
            })
        }
        "block" => {
            let Some(step) = (!args.is_empty()).then(|| args.remove(0)) else {
                bail!("usage: ctx plan block <step> <condition>, as ctx wait takes it");
            };
            let mut condition = wait::parse_shell(&args, |arg| ops::find_item(&project, arg))
                .map_err(anyhow::Error::msg)?;
            if let wait::Condition::Claude { terminal } = &mut condition {
                *terminal = Cli.current_terminal();
            }
            let (plan, id, waits) =
                ops::block_step(&Cli, &slug, &target()?, &step, condition, &stamp)?;
            report(&plan, &id, "blocked");
            if waits {
                println!("{slug} now waits on the same; ctx unblocks the step when it is met");
            }
            Ok(0)
        }
        "unblock" => {
            let step = rest(&args)
                .context("name a step by its ID, such as s3, or the start of its title")?;
            let (plan, id, cleared) = ops::unblock_step(&Cli, &slug, &target()?, &step, &stamp)?;
            report(&plan, &id, "unblocked");
            if cleared {
                println!("removed {slug}'s wait, which was the step's");
            }
            Ok(0)
        }
        "add" => {
            let body = body(&mut args)?.unwrap_or_default();
            let at = position(&mut args)?.unwrap_or(Where::Last);
            let needs: Vec<String> = take_value(&mut args, "--needs")
                .map(|list| list.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_default();
            let title = rest(&args).context("usage: ctx plan add <title> [--after S]")?;
            let (plan, id) = planning::change(&slug, &target()?, &stamp, |p| {
                let at = at.resolve(p)?;
                let needs = find_steps(p, &needs)?;
                let (id, mut changes) = p.add(&title, &body, at)?;
                if !needs.is_empty() {
                    changes.extend(p.set_needs(&id, needs)?);
                }
                Ok((id, changes))
            })?;
            report(&plan, &id, "added");
            Ok(0)
        }
        "next" => {
            let body = body(&mut args)?.unwrap_or_default();
            let title =
                rest(&args).context("usage: ctx plan next <title> [--body TEXT | --body -]")?;
            let (plan, id) =
                planning::change(&slug, &target()?, &stamp, |p| p.add_next(&title, &body))?;
            report(&plan, &id, "added as the next step");
            Ok(0)
        }
        "edit" => {
            let body = body(&mut args)?;
            let title = take_value(&mut args, "--title");
            if body.is_none() && title.is_none() {
                bail!("usage: ctx plan edit <step> [--title T] [--body TEXT | --body -]");
            }
            step_change(&slug, &target()?, &args, &stamp, "changed", |p, id, _| {
                let mut changes = Vec::new();
                if let Some(title) = &title {
                    changes.extend(p.rename(id, title)?);
                }
                if let Some(body) = &body {
                    changes.extend(p.edit(id, body)?);
                }
                Ok(changes)
            })
        }
        "needs" => {
            let none = take_flag(&mut args, "--none");
            let usage = "usage: ctx plan needs <step> <step>..., or ctx plan needs <step> --none";
            if args.is_empty() || none == (args.len() > 1) {
                bail!(usage);
            }
            let step = args.remove(0);
            let (plan, id) = planning::change(&slug, &target()?, &stamp, |p| {
                let id = p.find_step(&step)?;
                let needs = find_steps(p, &args)?;
                let changes = p.set_needs(&id, needs)?;
                Ok((id, changes))
            })?;
            let needs: Vec<&plan::StepId> = plan
                .step(&id)
                .map(|s| s.needs.iter().collect())
                .unwrap_or_default();
            if needs.is_empty() {
                report(&plan, &id, "needs no other step");
            } else {
                report(&plan, &id, &format!("needs {}", planning::join_ids(&needs)));
            }
            Ok(0)
        }
        "move" => {
            let at = position(&mut args)?
                .context("usage: ctx plan move <step> (--after S | --first | --last)")?;
            step_change(&slug, &target()?, &args, &stamp, "moved", |p, id, _| {
                let at = at.resolve(p)?;
                p.move_to(id, at)
            })
        }
        "decide" => {
            let why = take_value(&mut args, "--why").unwrap_or_default();
            let text = rest(&args).context("usage: ctx plan decide TEXT [--why TEXT]")?;
            let (plan, ()) = planning::change(&slug, &target()?, &stamp, |p| {
                Ok(((), p.decide(&text, &why, &stamp)?))
            })?;
            println!("recorded the decision in {}", plan.title);
            Ok(0)
        }
        "ask" => {
            let text = rest(&args).context("usage: ctx plan ask TEXT")?;
            let (plan, id) = planning::change(&slug, &target()?, &stamp, |p| p.ask(&text, &stamp))?;
            println!("asked {id} in {}; the user sees it in the plan", plan.title);
            Ok(0)
        }
        "answer" => {
            let Some(question) = (!args.is_empty()).then(|| args.remove(0)) else {
                bail!("usage: ctx plan answer <question> TEXT");
            };
            let text = rest(&args).context("usage: ctx plan answer <question> TEXT")?;
            let (plan, ()) = planning::change(&slug, &target()?, &stamp, |p| {
                let id = p.find_question(&question)?;
                Ok(((), p.answer(&id, &text, &stamp)?))
            })?;
            println!("answered {question} in {}", plan.title);
            Ok(0)
        }
        "finish" => {
            let abandon = take_flag(&mut args, "--abandon");
            reject_rest(&args)?;
            let (plan, ()) = planning::change(&slug, &target()?, &stamp, |p| {
                Ok(((), if abandon { p.abandon()? } else { p.finish()? }))
            })?;
            println!("plan {} is {}", plan.title, plan.status.label());
            Ok(0)
        }
        "export" => {
            let to = take_value(&mut args, "--to").map(absolute).transpose()?;
            reject_rest(&args)?;
            let name = target()?;
            let mut plan = storage::load(&slug, &name)?;
            if let Some(to) = to {
                plan = planning::change(&slug, &name, &stamp, |p| Ok(((), p.set_file(to))))?.0;
            }
            let text = markdown::export(&plan);
            match &plan.file {
                Some(file) => {
                    store::write_atomic(file, text.as_bytes())?;
                    println!("wrote {}", file.display());
                }
                None => print!("{text}"),
            }
            Ok(0)
        }
        other => bail!("unknown plan command {other}; ctx plan --help lists them"),
    }
}

fn new(slug: &str, args: &mut Vec<String>, stamp: &plan::Stamp) -> Result<i32> {
    let status = if take_flag(args, "--draft") {
        PlanStatus::Draft
    } else {
        PlanStatus::Active
    };
    let title = take_value(args, "--title");
    let from = take_value(args, "--from");
    reject_rest(args)?;
    let (mut plan, file) = match from.as_deref() {
        Some("-") => (markdown::import(&stdin()?, status, stamp)?, None),
        Some(path) => {
            let path = absolute(path.to_string())?;
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            (markdown::import(&text, status, stamp)?, Some(path))
        }
        None => {
            let title = title
                .clone()
                .context("usage: ctx plan new --title T, or --from FILE")?;
            (Plan::new(&title, status), None)
        }
    };
    if let Some(title) = title {
        plan.title = title;
    }
    plan.file = file.clone();
    let (plans, _) = storage::list(slug);
    let same_file = file.as_ref().and_then(|f| {
        plans
            .iter()
            .find(|p| !p.status.is_closed() && p.file.as_ref() == Some(f))
    });
    if let Some(existing) = same_file {
        let (revised, changes) = planning::change(slug, &existing.slug, stamp, |p| {
            let changes = p.revise(plan)?;
            Ok((changes.clone(), changes))
        })?;
        println!("updated plan {} from its file", revised.title);
        if let Some(plan::Change::Revised { dropped }) = changes.first() {
            for title in dropped {
                println!("dropped step {title}, which the file no longer has");
            }
        }
        return Ok(0);
    }
    let plan = planning::create(slug, plan, stamp)?;
    println!(
        "added {} plan {} with {} steps to {slug} (--plan {})",
        plan.status.label(),
        plan.title,
        plan.steps.len(),
        plan.slug
    );
    Ok(0)
}

/// Changes one step, named by the remaining arguments, and says what happened.
fn step_change(
    slug: &str,
    plan: &str,
    args: &[String],
    stamp: &plan::Stamp,
    verb: &str,
    apply: impl FnOnce(&mut Plan, &plan::StepId, &plan::Stamp) -> Result<Vec<plan::Change>>,
) -> Result<i32> {
    let step =
        rest(args).context("name a step by its ID, such as s3, or the start of its title")?;
    let (plan, id) = planning::change(slug, plan, stamp, |p| {
        let id = p.find_step(&step)?;
        let changes = apply(p, &id, stamp)?;
        Ok((id, changes))
    })?;
    report(&plan, &id, verb);
    Ok(0)
}

fn report(plan: &Plan, id: &plan::StepId, verb: &str) {
    let title = plan.step(id).map(|s| s.title.as_str()).unwrap_or_default();
    let (finished, total) = plan.progress();
    println!(
        "{id} {title}: {verb} ({finished} of {total} steps finished in {})",
        plan.title
    );
    if plan.status == PlanStatus::Done {
        println!("plan {} is done", plan.title);
    }
    if let Some(step) = plan.step(id)
        && !step.status.is_finished()
    {
        let waiting = plan.waiting_on(step);
        if !waiting.is_empty() {
            println!(
                "{id} waits on {}, which {} not finished",
                planning::join_ids(&waiting),
                if waiting.len() == 1 { "is" } else { "are" }
            );
        }
    }
}

fn find_steps(plan: &Plan, names: &[String]) -> Result<Vec<plan::StepId>> {
    names
        .iter()
        .filter(|n| !n.trim().is_empty())
        .map(|n| plan.find_step(n))
        .collect()
}

fn rest(args: &[String]) -> Option<String> {
    let text = args.join(" ");
    (!text.trim().is_empty()).then_some(text)
}

fn reject_rest(args: &[String]) -> Result<()> {
    match args.first() {
        Some(arg) => bail!("unexpected argument {arg}; ctx plan --help lists the commands"),
        None => Ok(()),
    }
}

fn stdin() -> Result<String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    Ok(text)
}

/// The text of `-m` or `--message`, read from stdin for `-`.
fn message(args: &mut Vec<String>) -> Result<Option<String>> {
    let value = take_value(args, "-m").or_else(|| take_value(args, "--message"));
    from_stdin_if_dash(value)
}

fn body(args: &mut Vec<String>) -> Result<Option<String>> {
    from_stdin_if_dash(take_value(args, "--body"))
}

fn from_stdin_if_dash(value: Option<String>) -> Result<Option<String>> {
    match value.as_deref() {
        Some("-") => stdin().map(Some),
        _ => Ok(value),
    }
}

/// Where `--after S`, `--first` or `--last` puts a step, before the step after `--after` is
/// looked up in the plan.
enum Where {
    First,
    After(String),
    Last,
}

impl Where {
    fn resolve(self, plan: &Plan) -> Result<Position> {
        Ok(match self {
            Where::First => Position::First,
            Where::Last => Position::Last,
            Where::After(step) => Position::After(plan.find_step(&step)?),
        })
    }
}

fn position(args: &mut Vec<String>) -> Result<Option<Where>> {
    let after = take_value(args, "--after");
    let first = take_flag(args, "--first");
    let last = take_flag(args, "--last");
    match (after, first, last) {
        (None, false, false) => Ok(None),
        (Some(step), false, false) => Ok(Some(Where::After(step))),
        (None, true, false) => Ok(Some(Where::First)),
        (None, false, true) => Ok(Some(Where::Last)),
        _ => bail!("give one of --after, --first and --last"),
    }
}

fn absolute(path: String) -> Result<PathBuf> {
    let path = PathBuf::from(path);
    Ok(if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    })
}
