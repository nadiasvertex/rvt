#[cfg(target_os = "macos")]
mod gui;
mod plan_cmd;

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::path::Path;
use std::process::Command as Process;

use anyhow::{Context, Result, bail};
use ctx_core::store::{Project, Window};
use ctx_core::terminals::Terminals;
use ctx_core::{
    brief, cache, config, inbox, item, ops, refresh, respond, reviews, search, store, watch,
};

use config::Config;
use item::{ItemRef, ParseContext};
use store::State;

const USAGE: &str = "ctx: switch between projects without losing your place

Keep one project per piece of work. Add its items, plan it with Claude, set a wait when you
need something from someone else, and take the next project from the top of Ready in the app.

ctx with no arguments opens the ctx app.

put things in a project:
  ctx link <item>         add a URL, path, `pr 123`, `#456`, `project!78`, `!78`,
                          `owner/repo#12`, `Codeberg:owner/repo#12` or `branch`
        [--title T]
  ctx unlink <item>       remove an item, named as for ctx link or by its title or file path
  ctx note [title]        write a note in $EDITOR
  ctx clip                save the clipboard (or stdin) as a note
        [--title T] [--source teams|email|web|ai|local] [--link URL]
  ctx import <link|words> summarize a Teams thread or email into a note, through Claude

do the work:
  ctx plan <command>      plans in a project, step by step; ctx plan --help lists the commands
  ctx next <step>         set what to do next; with a plan, adds a step after the one in progress
  ctx update <item>...    add a summary of finished work to the journal of each project that
        [--add <item>]... holds the items; --add puts new items in those projects too, and
        [--message T | --message -] [--project NAME] [--step <step>]
                          --step also finishes a step of the active plan
  ctx respond post <item> post the checked replies to a PR's or MR's review threads, saved
                          in the project's responses for it, and resolve the threads marked

wait on something:
  ctx wait <condition>    set a wait condition; --clear removes it
        <item> | activity <item> | closed <item> | ci <item> | state <item> <state>
        prs (activity on any open PR or MR of the project, and on those added later)
        until <30m|2h|3d|thu|2026-11-20> | claude | cmd [label] | <free text>
        <condition> or <condition>...   wait on several; the first one met ends the wait
                          --also keeps what the project waits on now and adds to it
  ctx run -- <command>    run a command and wait on it [--no-wait]

find your place:
  ctx list                projects and their state
  ctx reviews             PRs and MRs with comment threads that wait on you, by project
  ctx search <words>      search notes, handoffs and items [--all]
  ctx path [project]      print the folder that holds a project's data; outside a project, or
        [--all]           with --all, the folder that holds all of ctx's data
  ctx summarize <project> ask Claude for a summary of the project's last handoff
  ctx brief <project>     ask Claude for a brief on picking the project back up

finish:
  ctx done [project]      hide a finished project (it stays searchable)
  ctx reopen <project>    make a done project live again

setup and upkeep:
  ctx hooks               print the Claude Code hooks that report to ctx
  ctx skill               print the Claude skill for reading and updating projects
        [--write]         install it, replacing the ctx-update skill
  ctx refresh [project]   fetch items now
  ctx reindex             rebuild the search index
  ctx version             print the version and check GitHub for a newer one

Most commands take --project <name>; in a terminal of the ctx app they default to its project.";

/// The front end for commands run from a shell. It has no workspaces of its own and refuses
/// what only the ctx app can do. It reads the terminal it runs in from `CTX_TERMINAL`, which the
/// app sets in its terminals. `ops::current_project` reads `CTX_PROJECT` itself.
struct Cli;

impl Terminals for Cli {
    fn current_workspace(&self) -> Option<String> {
        None
    }
    fn current_terminal(&self) -> Option<String> {
        std::env::var("CTX_TERMINAL").ok().filter(|s| !s.is_empty())
    }
    fn is_open(&self, _: &Project) -> bool {
        false
    }
    fn open(&self, _: &Project) -> Result<()> {
        bail!("opening a project needs the ctx app")
    }
    fn show(&self, _: &Project, _: Option<&str>) -> Result<()> {
        bail!("showing a project needs the ctx app")
    }
    fn show_home(&self) -> Result<()> {
        bail!("showing home needs the ctx app")
    }
    fn close(&self, _: &Project) -> Result<()> {
        bail!("closing a project needs the ctx app")
    }
    fn layout(&self, _: &Project) -> Option<Vec<Window>> {
        None
    }
    fn message(&self, text: &str) {
        eprintln!("{text}");
    }
    fn type_line(&self, _: &str, _: &str) -> Result<()> {
        bail!("typing into a terminal needs the ctx app")
    }
    fn workspace_of(&self, _: &str) -> Option<String> {
        None
    }
    fn running(&self) -> bool {
        false
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("ctx: {e:#}");
            std::process::exit(1);
        }
    }
}

/// Removes `--name value` from the arguments and returns the value.
fn take_value(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        args.remove(i);
        return None;
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Some(value)
}

/// Whether a command's arguments ask for help. What follows `--`, such as the command `ctx run`
/// starts, is left alone.
fn wants_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "-h" || a == "--help")
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|a| a == name) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

fn project_arg(args: &mut Vec<String>) -> Result<String> {
    let projects = store::list();
    let name = take_value(args, "--project").or_else(|| (!args.is_empty()).then(|| args.join(" ")));
    ops::resolve(&Cli, &projects, name.as_deref())
}

/// The project named by `--project`, or the current one.
fn flag_project(args: &mut Vec<String>) -> Result<String> {
    let projects = store::list();
    let name = take_value(args, "--project");
    ops::resolve(&Cli, &projects, name.as_deref())
}

fn run(mut args: Vec<String>) -> Result<i32> {
    let command = if args.is_empty() {
        None
    } else {
        Some(args.remove(0))
    };
    if command.as_deref() == Some("plan") {
        return plan_cmd::run(args);
    }
    if matches!(command.as_deref(), Some("-h" | "--help" | "help")) || wants_help(&args) {
        println!("{USAGE}");
        return Ok(0);
    }
    if matches!(command.as_deref(), Some("-V" | "--version" | "version")) {
        let checked = ctx_core::update::check_now();
        println!("ctx {}", ctx_core::update::CURRENT);
        println!("{}", ctx_core::update::report("ctx", &checked));
        return Ok(0);
    }
    if command.as_deref() == Some("event") {
        // Hooks must never fail Claude, whatever the config says.
        let _ = watch::event(&Cli, args.first().map(String::as_str).unwrap_or_default());
        return Ok(0);
    }
    if command.as_deref() == Some("path") {
        return cmd_path(args);
    }
    let cfg = config::load()?;
    match command.as_deref() {
        #[cfg(target_os = "macos")]
        None => gui::run(),
        #[cfg(not(target_os = "macos"))]
        None => {
            println!("{USAGE}");
            Ok(0)
        }
        Some("done") => {
            let slug = project_arg(&mut args)?;
            ops::done(&slug)?;
            println!("{slug} is done");
            Ok(0)
        }
        Some("reopen") => {
            let slug = project_arg(&mut args)?;
            ops::reopen(&slug)?;
            println!("{slug} is live");
            Ok(0)
        }
        Some("list" | "ls") => cmd_list(),
        Some("reviews") => cmd_reviews(&cfg, &args),
        Some("next") => {
            let slug = flag_project(&mut args)?;
            let stamp = ctx_core::planning::stamp(&store::load(&slug)?);
            ops::set_next(&slug, &args.join(" "), &stamp)?;
            println!("set what to do next in {slug}");
            Ok(0)
        }
        Some("wait") => cmd_wait(args),
        Some("note") => {
            let slug = flag_project(&mut args)?;
            let path = ops::new_note(&slug, &args.join(" "))?;
            edit(&path)?;
            ops::finish_note(&slug, &path);
            Ok(0)
        }
        Some("clip") => cmd_clip(args),
        Some("link") => cmd_link(&cfg, args),
        Some("unlink") => cmd_unlink(&cfg, args),
        Some("update") => cmd_update(&cfg, args),
        Some("skill") => cmd_skill(&cfg, args),
        Some("respond") => cmd_respond(&cfg, args),
        Some("import") => {
            let slug = flag_project(&mut args)?;
            let query = args.join(" ");
            if query.trim().is_empty() {
                bail!("usage: ctx import <Teams or Outlook link, or words to search for>");
            }
            eprintln!("asking Claude to find it in Microsoft 365…");
            let imported = brief::import(&cfg, &slug, &query)?;
            println!(
                "saved {} note \"{}\" to {}",
                imported.source,
                imported.title,
                imported.path.display()
            );
            if !imported.link.is_empty() {
                println!("source: {}", imported.link);
            }
            Ok(0)
        }
        Some("search") => {
            let all = take_flag(&mut args, "--all");
            let projects = store::list();
            let scope = if all {
                None
            } else {
                ops::current_project(&Cli, &projects)
            };
            for hit in search::search(&args.join(" "), scope.as_deref(), 50)? {
                let snippet = hit
                    .snippet
                    .replace([search::MATCH_START, search::MATCH_END], "");
                println!(
                    "{}  {}  {}\n    {}",
                    hit.project, hit.kind, hit.title, snippet
                );
            }
            Ok(0)
        }
        Some("run") => {
            let set_wait = !take_flag(&mut args, "--no-wait");
            if args.first().map(String::as_str) == Some("--") {
                args.remove(0);
            }
            watch::run_command(&Cli, &args, set_wait)
        }
        Some("refresh") => {
            let projects = store::list();
            let only = if args.is_empty() {
                None
            } else {
                Some(store::find(&projects, &args.join(" "))?)
            };
            if only.is_none() {
                eprintln!("looking for your PRs, MRs and work items…");
                inbox::refresh(&cfg, (cfg.watch.interval_minutes.max(1) * 60) as i64);
                for e in inbox::load().errors {
                    eprintln!("failed: {e}");
                }
            }
            let items = refresh::wanted(&projects, only.as_deref());
            eprintln!("fetching {} items…", items.len());
            refresh::fetch(&cfg, &items, &|key| eprintln!("  {key}"));
            let cache = cache::load();
            for (key, e) in items
                .iter()
                .filter_map(|i| cache.errors.get(&i.key()).map(|e| (i.key(), e)))
            {
                eprintln!("failed: {key}: {e}");
            }
            for p in store::list() {
                ops::evaluate(&Cli, &p.slug);
            }
            Ok(0)
        }
        Some("reindex") => {
            let n = search::reindex(&store::list(), &cache::load().items)?;
            println!("indexed {n} projects");
            Ok(0)
        }
        Some("hooks") => {
            println!(
                "# Merge this into the settings.json of each Claude config directory you use,\n\
                 # for example ~/.claude/settings.json or ~/.claude-work/settings.json.\n\
                 # The hooks do nothing outside a terminal of the ctx app."
            );
            println!("{}", watch::hooks_snippet());
            Ok(0)
        }
        Some("summarize") => {
            brief::summarize(
                &cfg,
                args.first().context("usage: ctx summarize <project>")?,
            )?;
            Ok(0)
        }
        Some("brief") => {
            brief::brief(&cfg, args.first().context("usage: ctx brief <project>")?)?;
            Ok(0)
        }
        Some(other) => bail!("unknown command {other}; ctx --help lists them"),
    }
}

/// Prompts on the terminal, showing the current value; Enter keeps it.
fn prompt(tty: &mut (impl BufRead + Write), label: &str, current: &str) -> Result<String> {
    if current.is_empty() {
        write!(tty, "{label}: ")?;
    } else {
        write!(tty, "{label} [{current}]: ")?;
    }
    tty.flush()?;
    let mut line = String::new();
    tty.read_line(&mut line)?;
    let line = line.trim();
    Ok(if line.is_empty() {
        current.to_string()
    } else {
        line.to_string()
    })
}

struct Tty {
    reader: BufReader<std::fs::File>,
    writer: std::fs::File,
}

impl Read for Tty {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reader.read(buf)
    }
}

impl BufRead for Tty {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.reader.fill_buf()
    }
    fn consume(&mut self, amt: usize) {
        self.reader.consume(amt)
    }
}

impl Write for Tty {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writer.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

fn open_tty() -> Result<Tty> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("no terminal to ask on")?;
    Ok(Tty {
        reader: BufReader::new(file.try_clone()?),
        writer: file,
    })
}

fn cmd_wait(mut args: Vec<String>) -> Result<i32> {
    let slug = flag_project(&mut args)?;
    if take_flag(&mut args, "--clear") {
        match ops::wait_on(&Cli, &slug, None)? {
            Some(step) => println!("{slug} no longer waits; step {step} is unblocked"),
            None => println!("{slug} no longer waits"),
        }
        return Ok(0);
    }
    let also = take_flag(&mut args, "--also");
    let any_terminal = take_flag(&mut args, "--any");
    // A mistyped option would otherwise become a free-text wait.
    if let Some(option) = args.first().filter(|a| a.starts_with('-')) {
        bail!("unknown option {option}; ctx --help lists the wait conditions");
    }
    let project = store::load(&slug)?;
    let condition = ops::parse_wait(&project, &args)
        .map_err(anyhow::Error::msg)?
        .in_terminal(Cli.current_terminal().filter(|_| !any_terminal));
    let (step, condition) = match also {
        true => ops::wait_also(&Cli, &slug, condition)?,
        false => (
            ops::wait_on(&Cli, &slug, Some(condition.clone()))?,
            condition,
        ),
    };
    let described = condition.describe();
    match step {
        Some(step) => println!(
            "step {step} of {slug}'s plan waits on {described}; ctx unblocks it when it is met"
        ),
        None => println!("{slug} waits on {described}"),
    }
    Ok(0)
}

fn cmd_list() -> Result<i32> {
    let projects = store::list();
    let current = ops::current_project(&Cli, &projects);
    for state in [State::Live, State::Frozen, State::Done] {
        let group: Vec<_> = projects.iter().filter(|p| p.state == state).collect();
        if group.is_empty() {
            continue;
        }
        println!("{}", state.label());
        for p in group {
            let mark = if current.as_deref() == Some(p.slug.as_str()) {
                ">"
            } else {
                " "
            };
            let mut line = format!(" {mark} {:<20} {} items", p.slug, p.items.len());
            if let Some(w) = &p.wait {
                match &w.cleared {
                    Some(c) => line.push_str(&format!(" · ready: {}", c.reason)),
                    None => line.push_str(&format!(" · waiting: {}", w.condition.describe())),
                }
            }
            let waiting_on = p.wait.as_ref().filter(|w| w.is_waiting());
            match ctx_core::planning::active(&p.slug) {
                Some(plan) => {
                    let plan_line = waiting_on
                        .and_then(|w| ctx_core::planning::waiting_line(&plan, &w.condition))
                        .unwrap_or_else(|| ctx_core::planning::status_line(&plan));
                    line.push_str(&format!(" · {plan_line}"));
                }
                None if !p.next.is_empty() => line.push_str(&format!(" · next: {}", p.next)),
                None => {}
            }
            println!("{line}");
        }
    }
    Ok(0)
}

/// Lists the PRs and MRs whose threads wait on you, after fetching those that the ctx app's
/// background refresh has missed.
fn cmd_reviews(cfg: &Config, args: &[String]) -> Result<i32> {
    if !args.is_empty() {
        bail!("usage: ctx reviews");
    }
    let projects = store::list();
    let cached = cache::load();
    let candidates = reviews::candidates(&projects, &cached);
    let stale = refresh::stale(candidates.clone(), &cached, watch::overdue_secs(cfg));
    if !stale.is_empty() {
        eprintln!("fetching {} PRs and MRs…", stale.len());
        refresh::fetch(cfg, &stale, &|_| {});
    }
    let cache = cache::load();
    for item in &candidates {
        if let Some(e) = cache.errors.get(&item.key()) {
            eprintln!("could not refresh {}: {e}", item.label());
        }
    }
    let waiting = reviews::waiting(&projects, &cache);
    if waiting.is_empty() {
        eprintln!("no comment threads wait on you");
    }
    print!("{}", review_lines(&waiting));
    Ok(0)
}

/// One line for each PR or MR: its project, its id and its title, in columns.
fn review_lines(waiting: &[reviews::Waiting]) -> String {
    let columns = |w: &reviews::Waiting| {
        (
            w.project.slug.chars().count(),
            w.item.label().chars().count(),
        )
    };
    let (slugs, labels) = waiting
        .iter()
        .map(columns)
        .fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
    waiting
        .iter()
        .map(|w| {
            let (slug, label, title) = (&w.project.slug, w.item.label(), &w.state.title);
            format!("{slug:<slugs$}  {label:<labels$}  {title}\n")
        })
        .collect()
}

fn clipboard() -> String {
    Process::new("pbpaste")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn cmd_clip(mut args: Vec<String>) -> Result<i32> {
    let slug = flag_project(&mut args)?;
    let title = take_value(&mut args, "--title");
    let source = take_value(&mut args, "--source");
    let link = take_value(&mut args, "--link").unwrap_or_default();
    let body = if std::io::stdin().is_terminal() {
        clipboard()
    } else {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    };
    if body.trim().is_empty() {
        bail!("the clipboard is empty");
    }
    let suggested: String = item::snippet(&body).chars().take(60).collect();
    let (title, source) = match (title, source) {
        (Some(t), Some(s)) => (t, s),
        (title, source) => match open_tty() {
            Ok(mut tty) => {
                let t = match title {
                    Some(t) => t,
                    None => prompt(&mut tty, "Title", &suggested)?,
                };
                let s = match source {
                    Some(s) => s,
                    None => prompt(&mut tty, "Source (teams, email, web, ai, local)", "teams")?,
                };
                (t, s)
            }
            Err(_) => (
                title.unwrap_or(suggested),
                source.unwrap_or_else(|| "local".into()),
            ),
        },
    };
    let path = ops::capture(&slug, &title, &source, &link, &body)?;
    println!("saved {}", path.display());
    Ok(0)
}

fn parse_context<'a>(cfg: &'a Config, cwd: &'a Path) -> ParseContext<'a> {
    ParseContext {
        cwd,
        gitlab_host: cfg.gitlab.as_ref().map(|g| g.host.as_str()),
        gitlab_group: cfg.gitlab.as_ref().map(|g| g.group.as_str()),
        hosts: item::Hosts::of(cfg),
    }
}

fn cmd_link(cfg: &Config, mut args: Vec<String>) -> Result<i32> {
    let slug = flag_project(&mut args)?;
    let title = take_value(&mut args, "--title");
    let cwd = std::env::current_dir()?;
    let mut item = item::parse(&args.join(" "), &parse_context(cfg, &cwd))?;
    if let (ItemRef::Url { title: t, .. }, Some(title)) = (&mut item, title) {
        *t = title;
    }
    if !ops::add_item(&slug, item.clone())? {
        println!("{} is already in {slug}", item.label());
        return Ok(0);
    }
    refresh::fetch(cfg, std::slice::from_ref(&item), &|_| {});
    let cache = cache::load();
    match (cache.items.get(&item.key()), cache.errors.get(&item.key())) {
        (_, Some(e)) => println!(
            "added {} to {slug}, but fetching it failed: {e}",
            item.label()
        ),
        (Some(s), _) => println!(
            "added {} to {slug}: {} [{}]",
            item.describe(),
            s.title,
            s.status
        ),
        _ => println!("added {} to {slug}", item.label()),
    }
    Ok(0)
}

fn cmd_unlink(cfg: &Config, mut args: Vec<String>) -> Result<i32> {
    let slug = flag_project(&mut args)?;
    let input = args.join(" ");
    if input.trim().is_empty() {
        bail!("usage: ctx unlink <item> [--project NAME]");
    }
    let cwd = std::env::current_dir()?;
    // What does not parse may still be an item's label, or a file that is gone.
    let parsed = item::parse(&input, &parse_context(cfg, &cwd)).unwrap_or_else(|_| ItemRef::File {
        path: cwd.join(&input),
    });
    let held = ops::held_item(&store::load(&slug)?, Some(&parsed), &input)?;
    let removed = ops::remove_item(&slug, &held.key())?;
    println!("removed {} from {slug}", removed.describe());
    Ok(0)
}

fn cmd_path(mut args: Vec<String>) -> Result<i32> {
    let all = take_flag(&mut args, "--all");
    let named = !args.is_empty();
    let slug = if all {
        None
    } else if named {
        Some(project_arg(&mut args)?)
    } else {
        ops::current_project(&Cli, &store::list())
    };
    let dir = slug.map_or_else(store::home, |slug| store::project_dir(&slug));
    println!("{}", dir.display());
    Ok(0)
}

const SKILL: &str = include_str!("../skill/SKILL.md");

#[derive(Debug, Default, PartialEq)]
struct UpdateArgs {
    items: Vec<String>,
    add: Vec<String>,
    message: Option<String>,
    project: Option<String>,
    step: Option<String>,
}

/// Reads `ctx update` arguments. An item may be one argument, such as `pr:12`, or two, such as
/// `PR 12`.
fn update_args(args: &[String]) -> Result<UpdateArgs> {
    let mut out = UpdateArgs::default();
    let mut rest = args.iter();
    let item = |first: &String, rest: &mut std::slice::Iter<String>| -> String {
        if matches!(first.to_lowercase().as_str(), "pr" | "wi") {
            if let Some(id) = rest.clone().next().filter(|a| !a.starts_with("--")) {
                rest.next();
                return format!("{first} {id}");
            }
        }
        first.clone()
    };
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--message" | "-m" => {
                out.message = Some(rest.next().context("--message needs a value")?.clone());
            }
            "--project" => {
                out.project = Some(rest.next().context("--project needs a value")?.clone());
            }
            "--step" => {
                out.step = Some(rest.next().context("--step needs a step")?.clone());
            }
            "--add" => {
                let first = rest.next().context("--add needs an item")?;
                out.add.push(item(first, &mut rest));
            }
            _ => out.items.push(item(arg, &mut rest)),
        }
    }
    Ok(out)
}

/// Writes Claude's summary of its work to the journal of each project that holds the items.
fn cmd_update(cfg: &Config, args: Vec<String>) -> Result<i32> {
    let args = update_args(&args)?;
    if args.items.is_empty() {
        bail!("usage: ctx update <item>... [--add <item>]... [--message TEXT | --message -]");
    }
    let message = match args.message.as_deref() {
        Some("-") => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
        Some(text) => text.to_string(),
        None => String::new(),
    };
    let cwd = std::env::current_dir()?;
    let context = parse_context(cfg, &cwd);
    let parse = |inputs: &[String]| -> Result<Vec<ItemRef>> {
        inputs.iter().map(|i| item::parse(i, &context)).collect()
    };
    let (items, add) = (parse(&args.items)?, parse(&args.add)?);
    if message.trim().is_empty() && add.is_empty() && args.step.is_none() {
        bail!("nothing to record: give --message, items to --add, or the --step you finished");
    }
    let projects = store::list();
    let (found, slugs) = match &args.project {
        Some(name) => (ops::Found::Current, vec![store::find(&projects, name)?]),
        None => {
            let mut found = ops::projects_for(&projects, &items, &cache::load().items, None);
            if found.is_none() {
                let cached = cache::load();
                let unknown: Vec<ItemRef> = items
                    .iter()
                    .filter(|i| i.is_remote() && !cached.items.contains_key(&i.key()))
                    .cloned()
                    .collect();
                if !unknown.is_empty() {
                    refresh::fetch(cfg, &unknown, &|_| {});
                }
                let current = ops::current_project(&Cli, &projects);
                found =
                    ops::projects_for(&projects, &items, &cache::load().items, current.as_deref());
            }
            found.with_context(|| {
                let labels: Vec<String> = items.iter().map(ItemRef::label).collect();
                format!(
                    "no open project holds {} or an item linked to it, and this is not a \
                     project's session. Name one with --project, or ctx link the item first.",
                    labels.join(", ")
                )
            })?
        }
    };
    if args.step.is_some() && slugs.len() > 1 {
        bail!(
            "the items are in projects {}; name the one whose plan holds the step with --project",
            slugs.join(", ")
        );
    }
    let mut fetch: Vec<ItemRef> = Vec::new();
    for slug in &slugs {
        let mut to_add = add.clone();
        if found == ops::Found::Current {
            to_add.splice(0..0, items.iter().cloned());
        }
        let journal = if args.step.is_some() {
            ""
        } else {
            message.as_str()
        };
        let added = ops::record_update(slug, &items, journal, &to_add)?;
        if let Some(step) = &args.step {
            let project = store::load(slug)?;
            let plan = ctx_core::planning::resolve(slug, None)?;
            let stamp = ctx_core::planning::stamp(&project);
            let (plan, id) =
                ctx_core::planning::finish_step(slug, &plan, step, &items, &message, &stamp)?;
            let (finished, total) = plan.progress();
            println!(
                "finished step {id} of {} ({finished} of {total}) and wrote to the {slug} journal",
                plan.title
            );
        } else if !message.trim().is_empty() {
            println!("wrote to the {slug} journal");
        }
        for item in added {
            println!("added {} to {slug}", item.describe());
            if !fetch.iter().any(|f| f.key() == item.key()) {
                fetch.push(item);
            }
        }
    }
    if !fetch.is_empty() {
        refresh::fetch(cfg, &fetch, &|_| {});
    }
    Ok(0)
}

/// Posts the checked replies saved in the project's responses for a PR or MR. Claude runs this
/// after it pushes the fixes the ctx app handed it.
fn cmd_respond(cfg: &Config, mut args: Vec<String>) -> Result<i32> {
    let usage = "usage: ctx respond post <item> [--project NAME]";
    let slug = flag_project(&mut args)?;
    let (Some("post"), Some(input), None) =
        (args.first().map(String::as_str), args.get(1), args.get(2))
    else {
        bail!(usage);
    };
    let cwd = std::env::current_dir()?;
    let item = item::parse(input, &parse_context(cfg, &cwd))?;
    let summary = respond::post_checked(cfg, &slug, &item, &|step| eprintln!("{step}…"))?;
    println!(
        "posted {} {} and resolved {} {} on {}",
        summary.replied,
        if summary.replied == 1 {
            "reply"
        } else {
            "replies"
        },
        summary.resolved,
        if summary.resolved == 1 {
            "thread"
        } else {
            "threads"
        },
        item.label(),
    );
    if let Some(note) = summary.left_open_note() {
        println!("{note}");
    }
    match summary.error {
        Some(e) => bail!("{e}"),
        None => Ok(0),
    }
}

fn cmd_skill(cfg: &Config, mut args: Vec<String>) -> Result<i32> {
    if !take_flag(&mut args, "--write") {
        print!("{SKILL}");
        return Ok(0);
    }
    let path = cfg.claude.skill_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
    }
    store::write_atomic(&path, SKILL.as_bytes())?;
    println!("wrote {}", path.display());
    let old = cfg.claude.old_skill_dir().join("SKILL.md");
    let ours =
        std::fs::read_to_string(&old).is_ok_and(|t| t.starts_with("---\nname: ctx-update\n"));
    if ours {
        std::fs::remove_file(&old)
            .with_context(|| format!("could not remove {}", old.display()))?;
        let _ = std::fs::remove_dir(cfg.claude.old_skill_dir());
        println!("removed the old ctx-update skill at {}", old.display());
    }
    Ok(0)
}

fn edit(path: &Path) -> Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let status = Process::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path)
        .status()
        .with_context(|| format!("could not start {editor}"))?;
    if !status.success() {
        bail!("{editor} exited with {status}");
    }
    Ok(())
}

#[cfg(test)]
mod update_tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn update_items_may_be_one_word_or_two() {
        let parsed = update_args(
            &[
                args("PR 12 wi:4 WI 5 --add pr 13 --add !7 --project tables wi --step s3"),
                vec!["--message".into(), "Fixed it.".into()],
            ]
            .concat(),
        )
        .unwrap();
        assert_eq!(
            parsed,
            UpdateArgs {
                items: vec!["PR 12".into(), "wi:4".into(), "WI 5".into(), "wi".into()],
                add: vec!["pr 13".into(), "!7".into()],
                message: Some("Fixed it.".into()),
                project: Some("tables".into()),
                step: Some("s3".into()),
            }
        );
        assert!(update_args(&args("pr:1 --message")).is_err());
        assert!(update_args(&args("pr:1 --add")).is_err());
    }

    #[test]
    fn the_skill_names_itself_ctx() {
        assert!(
            SKILL.starts_with("---\nname: ctx\ndescription: "),
            "{SKILL}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{review_lines, wants_help};
    use ctx_core::item::{ItemRef, ItemState};
    use ctx_core::reviews::Waiting;
    use ctx_core::store::Project;

    #[test]
    fn review_lines_name_the_project_the_id_and_the_title_in_columns() {
        let project = |slug: &str| -> Project {
            let mut project: Project = serde_json::from_value(serde_json::json!({
                "name": slug, "state": "live", "created": "2026-12-01T00:00:00Z", "session": slug,
            }))
            .unwrap();
            project.slug = slug.into();
            project
        };
        let state = |title: &str| -> ItemState {
            serde_json::from_value(serde_json::json!({
                "title": title, "status": "Active", "open": true, "fetched": "2026-12-01T00:00:00Z",
            }))
            .unwrap()
        };
        let (tables, zip) = (project("tables"), project("zip"));
        let (pr, mr) = (
            ItemRef::AdoPr { id: 12 },
            ItemRef::GitlabMr {
                project: "group/parser".into(),
                iid: 7,
            },
        );
        let (first, second) = (state("Fix rows"), state("Read headers"));
        let lines = review_lines(&[
            Waiting {
                project: &tables,
                item: &pr,
                state: &first,
            },
            Waiting {
                project: &zip,
                item: &mr,
                state: &second,
            },
        ]);
        assert_eq!(
            lines,
            "tables  PR 12     Fix rows\nzip     parser!7  Read headers\n"
        );
    }

    #[test]
    fn the_skill_names_only_plan_commands_that_exist() {
        let named: Vec<&str> = super::SKILL
            .split("ctx plan ")
            .skip(1)
            .filter_map(|rest| rest.split([' ', '`', '\n']).next())
            .filter(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase()))
            .collect();
        assert!(named.len() > 10, "{named:?}");
        for word in named {
            assert!(
                super::plan_cmd::USAGE.contains(&format!("ctx plan {word} "))
                    || super::plan_cmd::USAGE.contains(&format!("; {word} <")),
                "the skill names ctx plan {word}, which ctx plan --help does not list"
            );
        }
    }

    #[test]
    fn help_after_a_command_shows_the_usage_but_not_after_a_double_dash() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert!(wants_help(&args(&["--help"])));
        assert!(wants_help(&args(&["activity", "-h"])));
        assert!(!wants_help(&args(&["activity", "pr:4711"])));
        assert!(!wants_help(&args(&["--", "cargo", "--help"])));
    }
}
