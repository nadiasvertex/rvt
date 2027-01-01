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
use ctx_core::next::{self, News};
use ctx_core::ops::{self, Since, StaleWait};
use ctx_core::order::{self, Section, Standing};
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
    /// False until the store has been read once, so the window can tell "not read yet" from
    /// "no projects".
    pub loaded: bool,
    pub projects: Vec<Project>,
    pub order: Vec<String>,
    pub cache: Cache,
    /// Your open items that no project holds.
    pub unfiled: Vec<ItemRef>,
    /// The project each unfiled item most likely belongs to, by item key.
    pub suggested: HashMap<String, String>,
    /// Waits that have lasted long enough to check on, each with its project's slug.
    pub stale: Vec<(String, StaleWait)>,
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
    /// What happened in each project since you last saw it.
    pub news: HashMap<String, News>,
    /// Claude settings files that run older ctx hooks and lack the newer ones.
    pub hooks_lacking: Vec<PathBuf>,
    /// Claude's installed ctx skill, when it is not the one this ctx has.
    pub old_skill: Option<PathBuf>,
    /// The release newer than this ctx that the last check found. The check itself runs apart
    /// from the snapshot, which only reads its answer.
    pub newer: Option<String>,
}

impl Snapshot {
    /// Reads the store. A session title in `known` is kept rather than read again, since
    /// reading transcripts is the slow part and the app reloads every few seconds.
    pub fn load(cfg: Option<&Config>, known: &HashMap<String, Option<String>>) -> Snapshot {
        let projects = store::list();
        let cache = cache::load();
        let unfiled = inbox::unfiled(&inbox::load(), &projects, &cache.items);
        let suggested = ops::suggest_projects(&unfiled, &projects, &cache.items);
        let now = chrono::Utc::now();
        let mut stale = Vec::new();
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
        let mut news = HashMap::new();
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
            let changed = ops::since(p, &cache.items, &notes);
            let seen = changed.time;
            since.insert(p.slug.clone(), changed);
            all_notes.insert(p.slug.clone(), notes);
            journals.insert(p.slug.clone(), journal(&store::journal(&p.slug)));
            let live: Vec<_> = p
                .claude_sessions
                .iter()
                .filter_map(|s| running.get(&s.id).map(|l| (s.clone(), l.clone())))
                .collect();
            let events = store::events(&p.slug);
            // ctx cannot read that a session asks for permission from its status alone, which
            // it knows only as one that is neither busy nor idle.
            let asking = live
                .iter()
                .any(|(s, l)| l.status == Status::Other && next::asks_permission(&events, &s.id));
            let plan = plans.get(&p.slug);
            let old = ops::stale_waits(p, plan, now);
            stale.extend(old.into_iter().map(|w| (p.slug.clone(), w)));
            if let Some(found) = next::news(p, plan, &events, asking, seen) {
                news.insert(p.slug.clone(), found);
            }
            claude.insert(p.slug.clone(), live);
        }
        Snapshot {
            loaded: true,
            order: order::load(),
            projects,
            cache,
            unfiled,
            suggested,
            stale,
            since,
            journals,
            claude,
            notes: all_notes,
            session_titles,
            resumable,
            plans,
            news,
            hooks_lacking: watch::hooks_lacking(&config_dirs),
            old_skill: cfg
                .map(|c| c.claude.skill_path())
                .filter(|path| skill_is_old(path)),
            newer: cfg
                .filter(|c| c.updates.check)
                .and_then(|_| ctx_core::update::known())
                .map(|v| v.to_string()),
        }
    }

    pub fn project(&self, slug: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.slug == slug)
    }

    pub fn sections(&self) -> Vec<(Section, Vec<&Project>)> {
        order::sections(&self.projects, &self.order, |p| Standing {
            busy: self.claude_busy(&p.slug),
            news: self.news.contains_key(&p.slug),
            next: self.next_step(p).is_some(),
        })
    }

    /// The home view's section that holds `project`, or `None` for a done one.
    pub fn section_of(&self, project: &Project) -> Option<Section> {
        self.sections()
            .into_iter()
            .find(|(_, projects)| projects.iter().any(|p| p.slug == project.slug))
            .map(|(section, _)| section)
    }

    /// How many projects other than `current` are ready with something new.
    pub fn new_elsewhere(&self, current: Option<&str>) -> usize {
        self.section(Section::Ready)
            .iter()
            .filter(|p| self.news.contains_key(&p.slug) && current != Some(p.slug.as_str()))
            .count()
    }

    /// The projects in `section`, in the user's order.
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

    /// Whether Claude works now in one of the project's sessions. A session that waits for your
    /// permission does not count.
    pub fn claude_busy(&self, slug: &str) -> bool {
        let asking = self.news.get(slug) == Some(&News::Permission);
        self.claude.get(slug).is_some_and(|c| {
            c.iter().any(|(_, l)| match l.status {
                Status::Busy => true,
                Status::Idle => false,
                Status::Other => !asking,
            })
        })
    }

    /// The project's next step, if it has one you can take.
    pub fn next_step(&self, project: &Project) -> Option<String> {
        next::next_step(project, self.plans.get(&project.slug))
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
    use std::path::PathBuf;

    fn project(slug: &str, state: State, wait: Option<ctx_core::wait::Wait>) -> Project {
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
            waits_checked: None,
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
    fn a_session_asking_for_permission_is_ready_and_a_busy_one_waits() {
        let with_next = |slug| Project {
            next: "call Bob".into(),
            ..project(slug, State::Live, None)
        };
        let snapshot = Snapshot {
            projects: vec![
                with_next("busy"),
                with_next("unknown"),
                with_next("free"),
                with_next("asking"),
                project("no-step", State::Live, None),
            ],
            order: ["busy", "unknown", "free", "asking", "no-step"]
                .map(String::from)
                .to_vec(),
            claude: HashMap::from([
                ("busy".to_string(), vec![session(Status::Busy)]),
                ("unknown".to_string(), vec![session(Status::Other)]),
                ("free".to_string(), vec![session(Status::Idle)]),
                ("asking".to_string(), vec![session(Status::Other)]),
            ]),
            news: HashMap::from([("asking".to_string(), News::Permission)]),
            ..Snapshot::default()
        };
        let slugs = |section| -> Vec<&str> {
            let members = snapshot.section(section);
            members.iter().map(|p| p.slug.as_str()).collect()
        };
        assert_eq!(slugs(Section::Ready), ["asking", "free"]);
        assert_eq!(slugs(Section::NeedsStep), ["no-step"]);
        assert_eq!(slugs(Section::Waiting), ["busy", "unknown"]);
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
    fn home_counts_the_other_projects_that_are_ready_with_something_new() {
        let news = || News::Finished {
            message: "Done.".into(),
            at: Utc::now(),
        };
        let snapshot = Snapshot {
            projects: ["here", "new", "quiet", "busy"]
                .map(|slug| project(slug, State::Live, None))
                .into(),
            claude: HashMap::from([("busy".to_string(), vec![session(Status::Busy)])]),
            news: HashMap::from(["here", "new", "busy"].map(|s| (s.to_string(), news()))),
            ..Snapshot::default()
        };
        // A project where Claude works again has nothing for you yet.
        assert_eq!(snapshot.new_elsewhere(Some("here")), 1);
        assert_eq!(snapshot.new_elsewhere(None), 2);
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
