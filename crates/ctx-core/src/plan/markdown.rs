//! The Markdown form of a plan, in the shape of the plans under `Implementation-Plans/`: a
//! `# Title`, the goal, `##` sections, and a `## Steps` section with a `###` heading per step.
//! Export writes a `Status:` line under each step that has started and a `Needs:` line, naming
//! steps by number, under each step that needs others, and import reads both back.

use anyhow::{Result, bail};

use super::{
    Answer, Check, Decision, Plan, PlanStatus, Question, Section, Stamp, Step, StepHeading, StepId,
    StepStatus,
};
use crate::wait::Condition;

/// Larger documents are refused rather than parsed.
pub const MAX_LEN: usize = 1 << 20;
const WRAP: usize = 100;

/// Reads a plan from Markdown. `stamp` dates the answers the text already holds, which count as
/// given to Claude. The plan's slug is left empty.
pub fn import(text: &str, status: PlanStatus, stamp: &Stamp) -> Result<Plan> {
    if text.len() > MAX_LEN {
        bail!(
            "the plan is {} bytes; plans over {MAX_LEN} bytes are refused",
            text.len()
        );
    }
    let lines = Lines::new(text);
    let mut title = None;
    let mut goal = Vec::new();
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    for (line, fenced) in lines {
        if !fenced {
            if let Some(heading) = line.strip_prefix("## ") {
                sections.push((heading.trim().to_string(), Vec::new()));
                continue;
            }
            if title.is_none()
                && sections.is_empty()
                && let Some(heading) = line.strip_prefix("# ")
            {
                title = Some(heading.trim().to_string());
                continue;
            }
        }
        match sections.last_mut() {
            Some((_, body)) => body.push(line),
            None if title.is_some() => goal.push(line),
            None if line.trim().is_empty() => {}
            None => bail!("the plan must start with a `# Title` line, and starts with: {line}"),
        }
    }
    let Some(title) = title.filter(|t| !t.is_empty()) else {
        bail!("the plan has no `# Title` line");
    };
    let mut plan = Plan::new(&title, status);
    plan.goal = block(&goal);
    plan.sections.clear();
    let mut has_steps = false;
    for (heading, body) in sections {
        let key = heading.to_lowercase();
        if key == "steps" && !has_steps {
            has_steps = true;
            let (intro, numbering) = read_steps(&mut plan, &body);
            plan.sections.push(Section::Steps {
                heading,
                intro,
                numbering,
            });
        } else if key == "decisions"
            && let Some(items) = list_items(&body)
        {
            plan.decisions.extend(items.into_iter().map(decision));
            plan.sections.push(Section::Decisions { heading });
        } else if (key == "open questions" || key == "questions")
            && let Some(items) = list_items(&body)
        {
            for item in items {
                let id = plan.new_question_id();
                plan.questions.push(question(id, item, stamp));
            }
            plan.sections.push(Section::Questions { heading });
        } else {
            plan.sections.push(Section::Prose {
                heading,
                body: block(&body),
            });
        }
    }
    if !has_steps {
        bail!(
            "plan {title} has no `## Steps` section, so its steps cannot be told apart; \
             give each step a `### ` heading under `## Steps`"
        );
    }
    Ok(plan)
}

/// Writes a plan as Markdown, ending in one newline.
pub fn export(plan: &Plan) -> String {
    let mut out = format!("# {}\n\n", plan.title);
    push_block(&mut out, &plan.goal);
    let mut sections = plan.sections.clone();
    let has = |sections: &[Section], want: fn(&Section) -> bool| sections.iter().any(want);
    if !plan.steps.is_empty() && !has(&sections, |s| matches!(s, Section::Steps { .. })) {
        sections.push(Section::Steps {
            heading: "Steps".into(),
            intro: String::new(),
            numbering: StepHeading::Step,
        });
    }
    if !plan.decisions.is_empty() && !has(&sections, |s| matches!(s, Section::Decisions { .. })) {
        sections.push(Section::Decisions {
            heading: "Decisions".into(),
        });
    }
    if !plan.questions.is_empty() && !has(&sections, |s| matches!(s, Section::Questions { .. })) {
        sections.push(Section::Questions {
            heading: "Open questions".into(),
        });
    }
    for section in &sections {
        match section {
            Section::Prose { heading, body } => {
                out.push_str(&format!("## {heading}\n\n"));
                push_block(&mut out, body);
            }
            Section::Steps {
                heading,
                intro,
                numbering,
            } => {
                out.push_str(&format!("## {heading}\n\n"));
                push_block(&mut out, intro);
                for (i, step) in plan.steps.iter().enumerate() {
                    write_step(&mut out, plan, i + 1, step, *numbering);
                }
            }
            Section::Decisions { heading } => {
                out.push_str(&format!("## {heading}\n\n"));
                let items: Vec<String> = plan.decisions.iter().map(decision_text).collect();
                push_list(&mut out, &items);
            }
            Section::Questions { heading } => {
                out.push_str(&format!("## {heading}\n\n"));
                let items: Vec<String> = plan.questions.iter().map(question_text).collect();
                push_list(&mut out, &items);
            }
        }
    }
    let mut out = out.trim_end().to_string();
    out.push('\n');
    out
}

/// Takes the `- [ ]` and `- [x]` lines out of a step's body as its checks.
pub fn split_checks(body: &str) -> (String, Vec<Check>) {
    let mut checks = Vec::new();
    let mut rest = Vec::new();
    for (line, fenced) in Lines::new(body) {
        let check = (!fenced)
            .then(|| {
                line.strip_prefix("- [ ] ")
                    .map(|t| (t, false))
                    .or_else(|| line.strip_prefix("- [x] ").map(|t| (t, true)))
                    .or_else(|| line.strip_prefix("- [X] ").map(|t| (t, true)))
            })
            .flatten();
        match check {
            Some((text, done)) => checks.push(Check {
                text: text.trim().to_string(),
                done,
            }),
            None => rest.push(line),
        }
    }
    (block(&rest), checks)
}

/// A step's body with its checks put back at the end.
pub fn join_checks(body: &str, checks: &[Check]) -> String {
    let mut out = body.trim().to_string();
    if !checks.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let lines: Vec<String> = checks
            .iter()
            .map(|c| format!("- [{}] {}", if c.done { 'x' } else { ' ' }, c.text))
            .collect();
        out.push_str(&lines.join("\n"));
    }
    out
}

/// The lines of a text, each with whether it lies inside a fenced code block. Fence lines count
/// as fenced.
struct Lines<'a> {
    inner: std::str::Lines<'a>,
    fence: Option<&'static str>,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        Lines {
            inner: text.lines(),
            fence: None,
        }
    }
}

impl<'a> Iterator for Lines<'a> {
    type Item = (&'a str, bool);

    fn next(&mut self) -> Option<Self::Item> {
        let line = self.inner.next()?;
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m));
        match (self.fence, marker) {
            (None, Some(m)) => {
                self.fence = Some(m);
                Some((line, true))
            }
            (Some(open), Some(m)) if open == m => {
                self.fence = None;
                Some((line, true))
            }
            (fence, _) => Some((line, fence.is_some())),
        }
    }
}

/// Lines joined, without blank lines at either end.
fn block(lines: &[&str]) -> String {
    let start = lines.iter().position(|l| !l.trim().is_empty());
    let end = lines.iter().rposition(|l| !l.trim().is_empty());
    match (start, end) {
        (Some(s), Some(e)) => lines[s..=e]
            .iter()
            .map(|l| l.trim_end())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn push_block(out: &mut String, text: &str) {
    if !text.trim().is_empty() {
        out.push_str(text.trim());
        out.push_str("\n\n");
    }
}

fn read_steps(plan: &mut Plan, body: &[&str]) -> (String, StepHeading) {
    let mut intro = Vec::new();
    let mut steps: Vec<(String, Vec<&str>)> = Vec::new();
    let joined = body.join("\n");
    for (line, fenced) in Lines::new(&joined) {
        if !fenced && let Some(heading) = line.strip_prefix("### ") {
            steps.push((heading.trim().to_string(), Vec::new()));
            continue;
        }
        match steps.last_mut() {
            Some((_, lines)) => lines.push(line),
            None => intro.push(line),
        }
    }
    let mut owned_intro: Vec<String> = intro.iter().map(|l| l.to_string()).collect();
    let mut numbering = StepHeading::Step;
    if steps.is_empty() {
        let (rest, items) = numbered_items(&intro);
        if !items.is_empty() {
            owned_intro = rest;
            numbering = StepHeading::Number;
            let mut numbered = Vec::new();
            for (title, lines) in items {
                let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                let (step, needs) = new_step(plan, &title, &refs);
                numbered.push((step.id.clone(), needs));
                plan.steps.push(step);
            }
            resolve_needs(plan, numbered);
        }
        let intro: Vec<&str> = owned_intro.iter().map(String::as_str).collect();
        return (block(&intro), numbering);
    }
    let mut numbered = Vec::new();
    for (i, (heading, lines)) in steps.iter().enumerate() {
        let (title, style) = step_title(heading);
        if i == 0 {
            numbering = style;
        }
        let (step, needs) = new_step(plan, &title, lines);
        numbered.push((step.id.clone(), needs));
        plan.steps.push(step);
    }
    resolve_needs(plan, numbered);
    let intro: Vec<&str> = owned_intro.iter().map(String::as_str).collect();
    (block(&intro), numbering)
}

/// A step read from its heading's title and lines, and the numbers of the steps its `Needs:`
/// line names.
fn new_step(plan: &mut Plan, title: &str, lines: &[&str]) -> (Step, Vec<usize>) {
    let mut body = block(lines);
    let mut status = StepStatus::Todo;
    let mut needs = Vec::new();
    for _ in 0..2 {
        let (first, rest) = body.split_once('\n').unwrap_or((body.as_str(), ""));
        if let Some(read) = read_status(first) {
            status = read;
        } else if let Some(read) = read_needs(first) {
            needs = read;
        } else {
            break;
        }
        body = rest.trim().to_string();
    }
    let (body, checks) = split_checks(&body);
    let step = Step {
        id: plan.new_step_id(),
        title: title.to_string(),
        body,
        status,
        checks,
        items: Vec::new(),
        notes: Vec::new(),
        needs: Vec::new(),
    };
    (step, needs)
}

/// The step numbers of a `Needs: steps 1 and 3.` line.
fn read_needs(line: &str) -> Option<Vec<usize>> {
    let text = line.strip_prefix("Needs: ")?;
    let numbers: Vec<usize> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty() && !matches!(w.to_lowercase().as_str(), "step" | "steps" | "and"))
        .map(|w| w.parse().ok())
        .collect::<Option<_>>()?;
    (!numbers.is_empty()).then_some(numbers)
}

fn needs_line(plan: &Plan, step: &Step) -> Option<String> {
    let mut numbers: Vec<usize> = step
        .needs
        .iter()
        .filter_map(|need| plan.steps.iter().position(|s| &s.id == need))
        .map(|i| i + 1)
        .collect();
    numbers.sort_unstable();
    let words: Vec<String> = numbers.iter().map(usize::to_string).collect();
    Some(match words.as_slice() {
        [] => return None,
        [one] => format!("Needs: step {one}."),
        [rest @ .., last] => format!("Needs: steps {} and {last}.", rest.join(", ")),
    })
}

/// Turns the step numbers each new step's `Needs:` line named into needs.
fn resolve_needs(plan: &mut Plan, numbered: Vec<(StepId, Vec<usize>)>) {
    for (id, numbers) in numbered {
        for n in numbers {
            if let Some(need) = n.checked_sub(1).and_then(|i| plan.steps.get(i)) {
                let need = need.id.clone();
                plan.add_need(&id, need);
            }
        }
    }
}

/// A step heading's title without its number, and how it was numbered.
fn step_title(heading: &str) -> (String, StepHeading) {
    let numbered = |text: &str| -> Option<String> {
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let rest = &text[digits..];
        rest.strip_prefix(':')
            .or_else(|| rest.strip_prefix('.'))
            .or_else(|| rest.strip_prefix(')'))
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    if let Some(title) = heading.strip_prefix("Step ").and_then(numbered) {
        return (title, StepHeading::Step);
    }
    if let Some(title) = numbered(heading) {
        return (title, StepHeading::Number);
    }
    (heading.to_string(), StepHeading::Plain)
}

/// Top-level `1. ` items, each with its title and its continuation lines dedented, and the lines
/// before the first item.
fn numbered_items(lines: &[&str]) -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let mut before = Vec::new();
    let mut items: Vec<(String, Vec<String>)> = Vec::new();
    for line in lines {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        let title = (digits > 0)
            .then(|| line[digits..].strip_prefix(". "))
            .flatten();
        match (title, items.last_mut()) {
            (Some(title), _) => items.push((title.trim().to_string(), Vec::new())),
            (None, Some((_, body))) => body.push(dedent(line).to_string()),
            (None, None) => before.push(line.to_string()),
        }
    }
    (before, items)
}

fn dedent(line: &str) -> &str {
    let spaces = line.len() - line.trim_start_matches(' ').len();
    &line[spaces.min(4)..]
}

fn read_status(line: &str) -> Option<StepStatus> {
    let text = line.strip_prefix("Status: ")?.trim().trim_end_matches('.');
    let lower = text.to_lowercase();
    if lower == "done" {
        Some(StepStatus::Done)
    } else if lower == "skipped" {
        Some(StepStatus::Skipped)
    } else if lower == "in progress" {
        Some(StepStatus::Doing)
    } else if lower == "blocked" {
        Some(StepStatus::Blocked {
            on: Condition::Manual {
                text: String::new(),
            },
            since: None,
        })
    } else {
        lower
            .strip_prefix("blocked on ")
            .map(|_| StepStatus::Blocked {
                on: Condition::Manual {
                    text: text["blocked on ".len()..].trim().to_string(),
                },
                since: None,
            })
    }
}

fn status_line(status: &StepStatus) -> Option<String> {
    Some(match status {
        StepStatus::Todo => return None,
        StepStatus::Doing => "Status: in progress.".into(),
        StepStatus::Done => "Status: done.".into(),
        StepStatus::Skipped => "Status: skipped.".into(),
        StepStatus::Blocked { on, .. } => {
            let on = on.describe();
            if on.trim().is_empty() {
                "Status: blocked.".into()
            } else {
                format!("Status: blocked on {}.", on.trim().trim_end_matches('.'))
            }
        }
    })
}

fn write_step(out: &mut String, plan: &Plan, number: usize, step: &Step, numbering: StepHeading) {
    let status = status_line(&step.status);
    let needs = needs_line(plan, step);
    let body = join_checks(&step.body, &step.checks);
    match numbering {
        StepHeading::Step => out.push_str(&format!("### Step {number}: {}\n\n", step.title)),
        StepHeading::Number => out.push_str(&format!("### {number}. {}\n\n", step.title)),
        StepHeading::Plain => out.push_str(&format!("### {}\n\n", step.title)),
    }
    match (status, needs) {
        (Some(status), Some(needs)) => out.push_str(&format!("{status}\n{needs}\n\n")),
        (Some(line), None) | (None, Some(line)) => out.push_str(&format!("{line}\n\n")),
        (None, None) => {}
    }
    push_block(out, &body);
}

/// The items of a section that is only a `- ` list, each with its continuation lines joined by
/// newlines; None when the section holds anything else.
fn list_items(lines: &[&str]) -> Option<Vec<String>> {
    let mut items: Vec<Vec<&str>> = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            items.push(vec![text.trim()]);
        } else if line.starts_with(' ') && !items.is_empty() {
            items.last_mut()?.push(line.trim());
        } else {
            return None;
        }
    }
    (!items.is_empty()).then(|| items.into_iter().map(|i| i.join("\n")).collect())
}

fn decision(item: String) -> Decision {
    let bold = item
        .strip_prefix("**")
        .and_then(|rest| rest.split_once("**"));
    match bold {
        Some((text, reason)) => Decision {
            text: text.trim().to_string(),
            reason: reason.trim().to_string(),
            stamp: None,
        },
        None => Decision {
            text: item,
            reason: String::new(),
            stamp: None,
        },
    }
}

fn decision_text(d: &Decision) -> String {
    if d.reason.is_empty() {
        d.text.clone()
    } else {
        format!("**{}** {}", d.text, d.reason)
    }
}

const ANSWER: &str = "**Answer:**";

fn question(id: super::QuestionId, item: String, stamp: &Stamp) -> Question {
    match item.split_once(ANSWER) {
        Some((text, answer)) => Question {
            id,
            text: text.trim().to_string(),
            stamp: None,
            answer: Some(Answer {
                text: answer.trim().to_string(),
                stamp: stamp.clone(),
                delivered: true,
            }),
        },
        None => Question {
            id,
            text: item,
            stamp: None,
            answer: None,
        },
    }
}

fn question_text(q: &Question) -> String {
    match &q.answer {
        Some(answer) => format!("{} {ANSWER} {}", q.text, answer.text),
        None => q.text.clone(),
    }
}

fn push_list(out: &mut String, items: &[String]) {
    for item in items {
        let lines: Vec<String> = if item.contains('\n') {
            item.lines().map(str::to_string).collect()
        } else {
            wrap(item, WRAP - 2)
        };
        for (i, line) in lines.iter().enumerate() {
            out.push_str(if i == 0 { "- " } else { "  " });
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push('\n');
}

/// Words of a single-line text filled into lines of at most `width` characters, where words
/// allow.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::*;
    use crate::plan::{Author, Position, StepId};

    fn stamp() -> Stamp {
        Stamp {
            time: DateTime::parse_from_rfc3339("2026-12-03T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            author: Author::User,
        }
    }

    fn read(text: &str) -> Plan {
        import(text, PlanStatus::Active, &stamp()).unwrap()
    }

    const PLAN: &str = "\
# Split the crate

The goal, over
two lines.

## Current layout

| A | B |
| - | - |

```text
## not a section
### not a step
```

## Steps

Each step builds on its own.

### Step 1: Cut the links

Move `tilde`.

- [ ] builds
- [x] tests pass

### Step 2: Move the modules

Status: in progress.
Needs: step 1.

```sh
### still step 2
```

## Decisions

- **Use GPUI** It draws fast and has a terminal
  crate that fits.
- Keep the store format.

## Open questions

- Keep tmux? **Answer:** No.
- Which Rust version?
";

    #[test]
    fn a_plan_survives_import_and_export_unchanged() {
        let plan = read(PLAN);
        assert_eq!(export(&plan), PLAN);
    }

    #[test]
    fn import_reads_steps_checks_decisions_and_questions() {
        let plan = read(PLAN);
        assert_eq!(plan.title, "Split the crate");
        assert_eq!(plan.goal, "The goal, over\ntwo lines.");
        let titles: Vec<&str> = plan.steps.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Cut the links", "Move the modules"]);
        assert_eq!(plan.steps[0].body, "Move `tilde`.");
        assert_eq!(plan.steps[0].checks.len(), 2);
        assert!(plan.steps[0].checks[1].done);
        assert!(plan.steps[1].body.contains("### still step 2"));
        assert_eq!(plan.decisions[0].text, "Use GPUI");
        assert_eq!(
            plan.decisions[0].reason,
            "It draws fast and has a terminal\ncrate that fits."
        );
        assert_eq!(plan.questions.len(), 2);
        assert_eq!(plan.questions[0].answer.as_ref().unwrap().text, "No.");
        assert!(plan.questions[0].answer.as_ref().unwrap().delivered);
        assert!(plan.questions[1].answer.is_none());
    }

    #[test]
    fn status_lines_are_written_and_read_back() {
        let mut plan = read(PLAN);
        plan.done(&StepId("s1".into()), "").unwrap();
        plan.block(
            &StepId("s2".into()),
            Condition::Manual {
                text: "the reviewer".into(),
            },
        )
        .unwrap();
        let text = export(&plan);
        assert!(text.contains("### Step 1: Cut the links\n\nStatus: done.\n\nMove"));
        assert!(text.contains("Status: blocked on the reviewer.\n"));
        let again = read(&text);
        assert_eq!(again.steps[0].status, StepStatus::Done);
        assert_eq!(again.steps[0].body, "Move `tilde`.");
        let on = |status: &StepStatus| match status {
            StepStatus::Blocked { on, .. } => Some(on.clone()),
            _ => None,
        };
        assert_eq!(on(&again.steps[1].status), on(&plan.steps[1].status));
        assert!(on(&again.steps[1].status).is_some());
        assert_eq!(export(&again), text);
    }

    #[test]
    fn numbered_step_headings_keep_their_style() {
        let text = "# P\n\n## Steps\n\n### 1. First\n\nBody.\n\n### 2. Second\n";
        let plan = read(text);
        assert_eq!(plan.steps[1].title, "Second");
        assert_eq!(export(&plan), text);
    }

    #[test]
    fn a_numbered_list_under_steps_is_read_as_steps() {
        let plan = read("# P\n\n## Steps\n\n1. First\n   more on it\n2. Second\n");
        let titles: Vec<&str> = plan.steps.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["First", "Second"]);
        assert_eq!(plan.steps[0].body, "more on it");
    }

    #[test]
    fn a_plan_without_steps_or_title_is_refused() {
        let no_steps = import("# P\n\nJust prose.\n", PlanStatus::Active, &stamp());
        assert!(no_steps.unwrap_err().to_string().contains("## Steps"));
        let no_title = import("Some text\n\n## Steps\n", PlanStatus::Active, &stamp());
        assert!(no_title.unwrap_err().to_string().contains("# Title"));
        let huge = "x".repeat(MAX_LEN + 1);
        assert!(import(&huge, PlanStatus::Active, &stamp()).is_err());
    }

    #[test]
    fn new_decisions_and_questions_get_sections_and_wrap() {
        let mut plan = read("# P\n\n## Steps\n\n### Step 1: A\n");
        plan.decide(&"word ".repeat(30), "", &stamp()).unwrap();
        plan.ask("Why?", &stamp()).unwrap();
        plan.add("B", "", Position::Last).unwrap();
        let text = export(&plan);
        assert!(text.contains("### Step 2: B"));
        assert!(text.contains("## Decisions\n\n- word"));
        assert!(text.lines().all(|l| l.len() <= WRAP), "{text}");
        assert!(text.ends_with("## Open questions\n\n- Why?\n"));
    }

    #[test]
    fn needs_name_steps_by_number_and_survive_export() {
        let plan = read(
            "# P\n\n## Steps\n\n### 1. A\n\n### 2. B\n\n### 3. C\n\nNeeds: steps 1 and 2.\n\nBody.\n\n\
             ### 4. D\n\nNeeds: 3, 9, 4\n",
        );
        let needs =
            |i: usize| -> Vec<&str> { plan.steps[i].needs.iter().map(StepId::as_str).collect() };
        assert_eq!(needs(2), ["s1", "s2"]);
        assert_eq!(
            needs(3),
            ["s3"],
            "a missing step and the step itself are dropped"
        );
        assert_eq!(plan.steps[2].body, "Body.");
        assert!(export(&plan).contains("### 4. D\n\nNeeds: step 3.\n"));
    }

    #[test]
    fn a_needs_line_that_makes_a_cycle_loses_the_need_that_closes_it() {
        let plan = read("# P\n\n## Steps\n\n### A\n\nNeeds: step 2.\n\n### B\n\nNeeds: step 1.\n");
        assert_eq!(plan.steps[0].needs.len() + plan.steps[1].needs.len(), 1);
    }
}
