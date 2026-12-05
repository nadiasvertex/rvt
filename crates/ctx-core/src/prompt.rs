//! The prompt the app hands a new Claude session to take a project's next step. It points
//! Claude at what it can read about the project rather than copying it in.

use std::fmt::Write as _;

use crate::item::ItemRef;
use crate::store::{self, Project};

/// A prompt that asks Claude to take `step` on the project, with pointers to the project's
/// items and files and a directive to use the `ctx` skill.
pub fn next_step(project: &Project, step: &str) -> String {
    let mut out = format!(
        "Take the next step on my project \"{}\":\n\n{}\n\n",
        project.name,
        step.trim()
    );
    out.push_str(
        "## About the project\n\n\
         I track this project with ctx. Use the ctx skill to find out more about it before you \
         start, and to record what you finish.\n\n",
    );
    let (doing, _) = crate::planning::doing_and_next(project);
    if !doing.trim().is_empty() {
        let _ = writeln!(out, "What I am doing: {}\n", doing.trim());
    }
    if project.items.is_empty() {
        out.push_str("The project holds no items yet.\n\n");
    } else {
        out.push_str("The project's items, with the form ctx commands take:\n\n");
        for item in project.refs() {
            let _ = writeln!(out, "- {}", item_line(item));
        }
        out.push('\n');
    }
    out.push_str(&files(project));
    out
}

/// The first prompt of a session that holds a briefing: a recap the user can check before they
/// say what to do.
pub const RECAP: &str = "In a few short lines, tell me where this project stands, from what ctx \
     gave you: what I am doing, the current or next step, and anything it is waiting on or \
     blocked by. Do not look anything else up or change anything. Then ask me what to do.";

/// The most journal entries a briefing gives, newest last.
const JOURNAL_ENTRIES: usize = 6;
/// The most characters of the journal a briefing gives.
const JOURNAL_CHARS: usize = 5000;
/// The most notes a briefing lists.
const NOTES: usize = 20;

/// Where the project stands, for a new Claude session to hold before the user says what to do:
/// its handoff, plan, wait, items with their state, recent journal entries and notes.
pub fn briefing(project: &Project) -> String {
    let mut out = format!(
        "The user opened this Claude session from ctx, the app that tracks their project \
         \"{}\". Below is where the project stands. Take it as the background to what the user \
         asks, without acting on it until they do. Use the ctx skill to find out more, and to \
         record what you finish.\n\n",
        project.name
    );
    out.push_str(&crate::brief::context(project, None));
    if let Some(wait) = project.wait.as_ref().filter(|w| w.is_waiting()) {
        let _ = writeln!(out, "\nWaiting on: {}", wait.condition.describe());
    }
    if let Some(brief) = crate::brief::load_brief(&project.slug) {
        let _ = writeln!(
            out,
            "\nLatest summary ({}):\n{}",
            brief
                .time
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M"),
            brief.text.trim()
        );
    }
    let journal = recent_journal(&store::journal(&project.slug));
    if !journal.is_empty() {
        let _ = write!(out, "\nRecent journal entries, newest last:\n\n{journal}");
    }
    let notes = store::notes(&project.slug);
    if !notes.is_empty() {
        out.push_str("\nNotes, newest first:\n");
        for note in notes.iter().take(NOTES) {
            let _ = writeln!(out, "- {} (`{}`)", note.title, note.path.display());
        }
    }
    out.push('\n');
    out.push_str(&files(project));
    out
}

/// The last journal entries that fit the limits, newest last.
fn recent_journal(text: &str) -> String {
    let entries = store::journal_entries(text);
    let mut kept: Vec<String> = Vec::new();
    let mut size = 0;
    for (heading, body) in entries.iter().rev().take(JOURNAL_ENTRIES) {
        let entry = format!("## {heading}\n{body}\n\n");
        size += entry.len();
        if size > JOURNAL_CHARS && !kept.is_empty() {
            break;
        }
        kept.push(entry);
    }
    kept.into_iter().rev().collect()
}

/// Where the project's files are and how to reach the project with ctx.
fn files(project: &Project) -> String {
    format!(
        "The project's files, which you can read:\n\n\
         - `{dir}/project.toml`: items, handoff and wait condition\n\
         - `{dir}/journal.md`: handoffs and summaries of finished work, newest last\n\
         - `{dir}/notes/`: notes I saved from Teams, email and elsewhere\n\n\
         `ctx search <words>` searches the project's notes, journal and items. In this terminal, \
         ctx commands default to the project; elsewhere, add `--project {slug}`.\n",
        dir = store::project_dir(&project.slug).display(),
        slug = project.slug,
    )
}

/// An item as a prompt lists it, such as ``PR 4711 (`pr:4711`)``.
fn item_line(item: &ItemRef) -> String {
    match item {
        ItemRef::AdoPr { id } => format!("PR {id} (`pr:{id}`)"),
        ItemRef::WorkItem { id } => format!("work item {id} (`wi:{id}`)"),
        ItemRef::GitlabMr { project, iid } => format!("MR {} (`{project}!{iid}`)", item.label()),
        ItemRef::GithubPr { .. } | ItemRef::ForgejoPr { .. } => {
            format!("PR {} (`{}`)", item.label(), crate::respond::cli_ref(item))
        }
        ItemRef::Branch { repo, branch } => format!(
            "branch {branch} in `{}` (`branch:{branch}`, run from that repository)",
            repo.display()
        ),
        ItemRef::File { path } => format!("file `{}`", path.display()),
        ItemRef::Url { url, .. } => format!("link {}: {url}", item.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Entry, State};
    use chrono::Utc;
    use std::path::PathBuf;

    fn project(items: Vec<ItemRef>) -> Project {
        Project {
            name: "Parser fixes".into(),
            slug: "parser-fixes".into(),
            state: State::Live,
            created: Utc::now(),
            workspace: "parser-fixes".into(),
            dir: None,
            doing: "Reworking the tokenizer".into(),
            next: String::new(),
            handoff: None,
            left_off: None,
            wait: None,
            claude_sessions: Vec::new(),
            dismissed: Vec::new(),
            layout: Vec::new(),
            items: items
                .into_iter()
                .map(|item| Entry {
                    added: Utc::now(),
                    item,
                })
                .collect(),
        }
    }

    #[test]
    fn the_prompt_gives_the_step_and_points_at_the_project() {
        let p = project(vec![
            ItemRef::AdoPr { id: 4711 },
            ItemRef::WorkItem { id: 98 },
            ItemRef::GitlabMr {
                project: "tools/parser".into(),
                iid: 7,
            },
            ItemRef::Branch {
                repo: PathBuf::from("/src/parser"),
                branch: "fix-tokens".into(),
            },
        ]);
        let prompt = next_step(&p, "  Address the review threads.\n");
        let dir = store::project_dir("parser-fixes").display().to_string();
        assert!(
            prompt.starts_with(
                "Take the next step on my project \"Parser fixes\":\n\nAddress the review threads.\n\n"
            ),
            "{prompt}"
        );
        for expected in [
            "Use the ctx skill",
            "What I am doing: Reworking the tokenizer",
            "- PR 4711 (`pr:4711`)",
            "- work item 98 (`wi:98`)",
            "- MR parser!7 (`tools/parser!7`)",
            "- branch fix-tokens in `/src/parser` (`branch:fix-tokens`, run from that repository)",
            &format!("`{dir}/journal.md`"),
            &format!("`{dir}/notes/`"),
            "`--project parser-fixes`",
        ] {
            assert!(
                prompt.contains(expected),
                "missing {expected:?} in:\n{prompt}"
            );
        }
    }

    #[test]
    fn a_project_without_items_says_so() {
        let prompt = next_step(&project(Vec::new()), "Plan the work.");
        assert!(
            prompt.contains("The project holds no items yet."),
            "{prompt}"
        );
        assert!(!prompt.contains("items, with the form"), "{prompt}");
    }

    #[test]
    fn the_briefing_gives_the_handoff_the_latest_journal_entries_and_the_notes() {
        let _home = crate::store::testing::TempHome::new("briefing");
        let p = project(vec![ItemRef::WorkItem { id: 98 }]);
        std::fs::create_dir_all(store::notes_dir(&p.slug)).unwrap();
        for n in 1..=8 {
            store::append_journal(&p.slug, &format!("entry {n}"), &format!("body {n}")).unwrap();
        }
        store::write_note(
            &p.slug,
            "Tokenizer thread",
            "teams",
            "",
            "Use the new lexer.",
        )
        .unwrap();
        let briefing = briefing(&p);
        for expected in [
            "from ctx, the app that tracks their project \"Parser fixes\"",
            "Doing: Reworking the tokenizer",
            "- work item #98",
            "body 3",
            "· entry 8\nbody 8",
            "- Tokenizer thread (`",
            "`--project parser-fixes`",
        ] {
            assert!(
                briefing.contains(expected),
                "missing {expected:?} in:\n{briefing}"
            );
        }
        assert!(!briefing.contains("body 2"), "{briefing}");
        assert!(
            briefing.find("entry 3") < briefing.find("entry 8"),
            "{briefing}"
        );
    }
}
