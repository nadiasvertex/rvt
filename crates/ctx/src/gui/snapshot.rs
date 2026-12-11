//! What the app shows of the store: projects, their items, journals and Claude sessions, read
//! through ctx-core on a background thread. The app reloads it when a file in the store changes.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use ctx_core::cache::{self, Cache};
use ctx_core::config::Config;
use ctx_core::inbox;
use ctx_core::item::{ItemRef, ItemState};
use ctx_core::live::{self, LiveSession, Status};
use ctx_core::ops::{self, Since};
use ctx_core::order::{self, Section};
use ctx_core::plan::Plan;
use ctx_core::planning;
use ctx_core::store::{self, ClaudeSession, Note, Project, State};
use ctx_core::transcript;
use ctx_core::watch;

pub struct JournalEntry {
    pub time: Option<NaiveDateTime>,
    pub heading: String,
    pub body: String,
}

#[derive(Default)]
pub struct Snapshot {
    pub projects: Vec<Project>,
    pub order: Vec<String>,
    pub cache: Cache,
    /// Your open items that no project holds.
    pub unfiled: Vec<ItemRef>,
    pub since: HashMap<String, Since>,
    /// Each project's journal, newest last.
    pub journals: HashMap<String, Vec<JournalEntry>>,
    /// Each project's Claude sessions that run now.
    pub claude: HashMap<String, Vec<(ClaudeSession, LiveSession)>>,
    /// Each project's notes, newest first.
    pub notes: HashMap<String, Vec<Note>>,
    /// Titles read from the transcripts of Claude sessions with no name, by session ID. `None`
    /// for a session with no transcript or nothing to call it by.
    pub session_titles: HashMap<String, Option<String>>,
    /// IDs of the Claude sessions whose transcript Claude kept, so `claude --resume` can open
    /// them.
    pub resumable: HashSet<String>,
    /// Each project's active plan.
    pub plans: HashMap<String, Plan>,
    /// Claude settings files that run older ctx hooks and lack the newer ones.
    pub hooks_lacking: Vec<PathBuf>,
    /// Claude's installed ctx skill, when it is not the one this ctx has.
    pub old_skill: Option<PathBuf>,
}

impl Snapshot {
    /// Reads the store. A session title in `known` is kept rather than read again, since
    /// reading transcripts is the slow part and the app reloads every few seconds.
    pub fn load(cfg: Option<&Config>, known: &HashMap<String, Option<String>>) -> Snapshot {
        let projects = store::list();
        let cache = cache::load();
        let unfiled = inbox::unfiled(&inbox::load(), &projects, &cache.items);
        let default_config = cfg.and_then(|c| c.claude.config_path());
        let config_dirs = ops::claude_config_dirs(default_config.clone(), &projects);
        let running = live::sessions(&config_dirs);
        let resumable = projects
            .iter()
            .filter(|p| p.state != State::Done)
            .flat_map(|p| &p.claude_sessions)
            .filter(|s| resumable(s, default_config.as_deref()))
            .map(|s| s.id.clone())
            .collect();
        let mut plans = HashMap::new();
        let mut since = HashMap::new();
        let mut journals = HashMap::new();
        let mut claude = HashMap::new();
        let mut all_notes = HashMap::new();
        let mut session_titles = HashMap::new();
        for p in projects.iter().filter(|p| p.state != State::Done) {
            for session in p.claude_sessions.iter().filter(|s| s.name.is_none()) {
                let title = known.get(&session.id).cloned().unwrap_or_else(|| {
                    session
                        .transcript()
                        .and_then(|path| transcript::read_title(&path))
                });
                session_titles.insert(session.id.clone(), title);
            }
            if let Some(plan) = planning::active(&p.slug) {
                plans.insert(p.slug.clone(), plan);
            }
            let notes = store::notes(&p.slug);
            since.insert(p.slug.clone(), ops::since(p, &cache.items, &notes));
            all_notes.insert(p.slug.clone(), notes);
            journals.insert(p.slug.clone(), journal(&store::journal(&p.slug)));
            let live: Vec<_> = p
                .claude_sessions
                .iter()
                .filter_map(|s| running.get(&s.id).map(|l| (s.clone(), l.clone())))
                .collect();
            claude.insert(p.slug.clone(), live);
        }
        Snapshot {
            order: order::load(),
            projects,
            cache,
            unfiled,
            since,
            journals,
            claude,
            notes: all_notes,
            session_titles,
            resumable,
            plans,
            hooks_lacking: watch::hooks_lacking(&config_dirs),
            old_skill: cfg
                .map(|c| c.claude.skill_path())
                .filter(|path| skill_is_old(path)),
        }
    }

    pub fn project(&self, slug: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.slug == slug)
    }

    pub fn sections(&self) -> Vec<(Section, Vec<&Project>)> {
        order::sections(&self.projects, &self.order, |p| self.claude_busy(&p.slug))
    }

    /// The projects in `section`, in sidebar order.
    pub fn section(&self, section: Section) -> Vec<&Project> {
        self.sections()
            .into_iter()
            .find(|(s, _)| *s == section)
            .map(|(_, ps)| ps)
            .unwrap_or_default()
    }

    pub fn state(&self, item: &ItemRef) -> Option<&ItemState> {
        self.cache.items.get(&item.key())
    }

    /// Whether Claude works now in one of the project's sessions.
    pub fn claude_busy(&self, slug: &str) -> bool {
        self.claude
            .get(slug)
            .is_some_and(|c| c.iter().any(|(_, l)| l.status != Status::Idle))
    }

    /// The projects ready for you: the live ones that wait on nothing while Claude works in none
    /// of their sessions, then the frozen ones whose wait cleared or that wait on nothing.
    pub fn ready(&self) -> Vec<&Project> {
        self.section(Section::Ready)
    }
}

/// Whether a ctx skill is installed at `path` that is not the one this ctx has.
fn skill_is_old(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text != crate::SKILL)
}

/// Journal entries from the text of `journal.md`, whose headings start with the local time.
pub fn journal(text: &str) -> Vec<JournalEntry> {
    store::journal_entries(text)
        .into_iter()
        .map(|(heading, body)| {
            let (time, heading) = match heading.split_once(" · ") {
                Some((when, rest)) => match NaiveDateTime::parse_from_str(when, "%Y-%m-%d %H:%M") {
                    Ok(t) => (Some(t), rest.to_string()),
                    Err(_) => (None, heading),
                },
                None => (None, heading),
            };
            JournalEntry {
                time,
                heading,
                body,
            }
        })
        .collect()
}

/// A number that changes when a file the app shows changes: the project files, journals,
/// marks, events and notes, the item cache, the inbox and the order.
pub fn fingerprint() -> u64 {
    let mut hasher = DefaultHasher::new();
    let home = store::home();
    for name in ["cache.json", "inbox.json", "order"] {
        stamp(&home.join(name), &mut hasher);
    }
    let mut dirs: Vec<_> = fs::read_dir(store::projects_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        dir.hash(&mut hasher);
        for name in [
            "project.toml",
            "journal.md",
            "snapshot.json",
            "visit.json",
            "events.jsonl",
            "notes",
        ] {
            stamp(&dir.join(name), &mut hasher);
        }
        stamp(&dir.join("plans").join("active"), &mut hasher);
        let mut plans: Vec<_> = fs::read_dir(dir.join("plans"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().join("plan.toml"))
            .collect();
        plans.sort();
        for plan in plans {
            stamp(&plan, &mut hasher);
        }
    }
    hasher.finish()
}

/// Whether Claude kept the session's transcript. A session recorded without its config
/// directory ran under the configured one.
fn resumable(session: &ClaudeSession, default_config: Option<&Path>) -> bool {
    match (&session.config_dir, default_config) {
        (None, Some(dir)) => ClaudeSession {
            config_dir: Some(dir.to_path_buf()),
            ..session.clone()
        }
        .resumable(),
        _ => session.resumable(),
    }
}

fn stamp(path: &Path, hasher: &mut DefaultHasher) {
    if let Ok(meta) = fs::metadata(path) {
        meta.len().hash(hasher);
        meta.modified().ok().hash(hasher);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ctx_core::store::Entry;
    use ctx_core::wait::{Condition, Wait};
    use std::path::PathBuf;

    fn project(slug: &str, state: State, wait: Option<Wait>) -> Project {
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
            wait,
            claude_sessions: Vec::new(),
            dismissed: Vec::new(),
            layout: Vec::new(),
            items: Vec::<Entry>::new(),
        }
    }

    fn session(status: Status) -> (ClaudeSession, LiveSession) {
        (
            ClaudeSession {
                id: "s".into(),
                started: Utc::now(),
                cwd: None,
                terminal: None,
                config_dir: None,
                name: None,
                frozen: None,
            },
            LiveSession {
                id: "s".into(),
                pid: 1,
                status,
                terminal: None,
                name: None,
                file: PathBuf::new(),
            },
        )
    }

    #[test]
    fn a_change_to_a_plan_changes_the_fingerprint() {
        use ctx_core::plan::{Author, Plan, PlanStatus, Position, Stamp};
        let _home = ctx_core::store::testing::TempHome::new("gui-fingerprint-plan");
        store::create("Work", None).unwrap();
        let stamp = Stamp {
            time: Utc::now(),
            author: Author::User,
        };
        let mut plan = Plan::new("Ship", PlanStatus::Active);
        plan.add("Build", "", Position::Last).unwrap();
        let plan = planning::create("work", plan, &stamp).unwrap();
        let before = fingerprint();
        planning::change("work", &plan.slug, &stamp, |p| {
            Ok(((), p.note(&p.find_step("s1")?, "a note", &stamp)?))
        })
        .unwrap();
        assert_ne!(fingerprint(), before);
    }

    #[test]
    fn ready_lists_live_projects_free_to_work_on_before_frozen_ones() {
        let waits = || Some(Wait::new(Condition::Manual { text: "Bob".into() }));
        let mut cleared = Wait::new(Condition::Manual { text: "Bob".into() });
        cleared.cleared = Some(ctx_core::wait::Cleared {
            at: Utc::now(),
            reason: "Bob answered".into(),
        });
        let snapshot = Snapshot {
            projects: vec![
                project("frozen-ready", State::Frozen, Some(cleared)),
                project("live-free", State::Live, None),
                project("live-waiting", State::Live, waits()),
                project("live-claude-busy", State::Live, None),
                project("live-claude-idle", State::Live, None),
                project("frozen-waiting", State::Frozen, waits()),
                project("done", State::Done, None),
            ],
            order: [
                "frozen-ready",
                "live-free",
                "live-claude-busy",
                "live-claude-idle",
            ]
            .map(String::from)
            .to_vec(),
            claude: HashMap::from([
                ("live-claude-busy".to_string(), vec![session(Status::Busy)]),
                ("live-claude-idle".to_string(), vec![session(Status::Idle)]),
            ]),
            ..Snapshot::default()
        };
        let slugs: Vec<&str> = snapshot.ready().iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(slugs, ["live-free", "live-claude-idle", "frozen-ready"]);
    }

    #[test]
    fn a_session_without_a_config_dir_is_looked_up_under_the_configured_one() {
        let config =
            std::env::temp_dir().join(format!("ctx-snapshot-resumable-{}", std::process::id()));
        let folder = config.join("projects/-src");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("kept.jsonl"), "{}").unwrap();
        let session = |id: &str| ClaudeSession {
            id: id.into(),
            started: Utc::now(),
            cwd: Some(PathBuf::from("/src")),
            terminal: None,
            config_dir: None,
            name: None,
            frozen: None,
        };

        let kept = resumable(&session("kept"), Some(&config));
        let gone = resumable(&session("gone"), Some(&config));
        let _ = fs::remove_dir_all(&config);
        assert!(kept);
        assert!(!gone);
    }

    #[test]
    fn journal_headings_split_into_time_and_text() {
        let text = "## 2026-11-19 16:04 · created\n\n## 2026-11-19 16:05 · frozen\n\n\
                    **Doing:** a meeting\n\n## odd heading\n";
        let entries = journal(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(
            entries[1].time.unwrap().format("%H:%M").to_string(),
            "16:05"
        );
        assert_eq!(entries[1].heading, "frozen");
        assert_eq!(entries[1].body, "**Doing:** a meeting");
        assert!(entries[2].time.is_none());
        assert_eq!(entries[2].heading, "odd heading");
    }
}
