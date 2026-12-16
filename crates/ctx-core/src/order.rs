//! The user's order of projects, and the sections they show in.
//!
//! The order is one list of project slugs in the `order` file, one per line. Each section shows
//! its projects in that list's order, so a project keeps its place among the others when it
//! moves to another section. Projects missing from the file, such as ones made before it existed,
//! come above the rest, newest first.

use std::fs;
use std::path::PathBuf;

use anyhow::Result;

use crate::store::{self, Project, State};

pub fn path() -> PathBuf {
    store::home().join("order")
}

/// The saved order. A missing or unreadable file is an empty order.
pub fn load() -> Vec<String> {
    fs::read_to_string(path())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

pub fn save(order: &[String]) -> Result<()> {
    let mut text = order.join("\n");
    text.push('\n');
    store::write_atomic(&path(), text.as_bytes())
}

/// The projects in the user's order: those missing from `order` first, newest first, then the rest
/// in `order`'s order.
pub fn arrange<'a>(projects: &'a [Project], order: &[String]) -> Vec<&'a Project> {
    let rank = |p: &Project| order.iter().position(|s| *s == p.slug);
    let mut missing: Vec<&Project> = projects.iter().filter(|p| rank(p).is_none()).collect();
    missing.sort_by_key(|p| std::cmp::Reverse(p.created));
    let mut listed: Vec<&Project> = projects.iter().filter(|p| rank(p).is_some()).collect();
    listed.sort_by_key(|p| rank(p));
    missing.extend(listed);
    missing
}

/// Puts a new project at the top of the saved order.
pub fn add_to_top(slug: &str) -> Result<()> {
    let mut order = load();
    order.retain(|s| s != slug);
    order.insert(0, slug.to_string());
    save(&order)
}

/// `order` with `slug` moved just above or below `target`. Both must be in `order`; otherwise
/// the order comes back unchanged.
pub fn moved(mut order: Vec<String>, slug: &str, target: &str, above: bool) -> Vec<String> {
    if slug == target || !order.iter().any(|s| s == target) {
        return order;
    }
    let Some(from) = order.iter().position(|s| s == slug) else {
        return order;
    };
    let moving = order.remove(from);
    let at = order.iter().position(|s| s == target).unwrap_or(0);
    order.insert(if above { at } else { at + 1 }, moving);
    order
}

/// Moves a project just above or below another and saves the order. The saved list becomes the
/// full order, so projects that were missing from it keep the places they showed in,
/// and projects that no longer exist drop out.
pub fn place(projects: &[Project], slug: &str, target: &str, above: bool) -> Result<()> {
    let full: Vec<String> = arrange(projects, &load())
        .into_iter()
        .map(|p| p.slug.clone())
        .collect();
    save(&moved(full, slug, target, above))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// Projects whose workspace is open.
    Live,
    /// Frozen projects that wait on nothing, or whose wait cleared.
    Ready,
    /// Frozen projects whose wait has not cleared.
    Waiting,
    Done,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Live => "Live",
            Group::Ready => "Ready",
            Group::Waiting => "Waiting",
            Group::Done => "Done",
        }
    }

    pub fn of(project: &Project) -> Group {
        match project.state {
            State::Live => Group::Live,
            State::Frozen if project.waiting() => Group::Waiting,
            State::Frozen => Group::Ready,
            State::Done => Group::Done,
        }
    }
}

/// A section of the app's home view: what you can work on, what needs you to say what comes next,
/// what waits on something else while live, and frozen projects with nothing to do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Ready,
    NeedsStep,
    Waiting,
    Frozen,
}

/// What places a project in a section beside its state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Standing {
    /// Claude works now in one of the project's sessions.
    pub busy: bool,
    /// Something happened since you last saw the project.
    pub news: bool,
    /// The project has a next step you can take.
    pub next: bool,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Section::Ready => "Ready",
            Section::NeedsStep => "Needs a next step",
            Section::Waiting => "Waiting",
            Section::Frozen => "Frozen",
        }
    }

    /// The section a project shows in, or `None` for a done one. A live project where Claude is
    /// busy waits on Claude. A frozen project that waits stays in Frozen until its wait clears.
    pub fn of(project: &Project, standing: Standing) -> Option<Section> {
        match Group::of(project) {
            Group::Done => None,
            Group::Waiting => Some(Section::Frozen),
            Group::Live if project.waiting() || standing.busy => Some(Section::Waiting),
            _ if standing.news || standing.next => Some(Section::Ready),
            Group::Ready => Some(Section::Frozen),
            _ => Some(Section::NeedsStep),
        }
    }
}

/// The sections. Ready lists the projects with something new first, so the top of it is what to
/// do next. Then each section lists its live projects before its frozen ones, all in the
/// user's order. Sections with no projects are left out, and so are done projects.
pub fn sections<'a>(
    projects: &'a [Project],
    order: &[String],
    standing: impl Fn(&Project) -> Standing,
) -> Vec<(Section, Vec<&'a Project>)> {
    let arranged = arrange(projects, order);
    [
        Section::Ready,
        Section::NeedsStep,
        Section::Waiting,
        Section::Frozen,
    ]
    .into_iter()
    .map(|section| {
        let mut members: Vec<&Project> = arranged
            .iter()
            .copied()
            .filter(|p| Section::of(p, standing(p)) == Some(section))
            .collect();
        members.sort_by_key(|p| {
            let news = section == Section::Ready && standing(p).news;
            (!news, p.state != State::Live)
        });
        (section, members)
    })
    .filter(|(_, ps)| !ps.is_empty())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempHome;
    use crate::wait::{Condition, Wait};
    use chrono::{TimeZone, Utc};

    fn project(slug: &str, state: State, day: u32) -> Project {
        let mut p = store::create(slug, None).unwrap();
        p.state = state;
        p.created = Utc.with_ymd_and_hms(2026, 11, day, 0, 0, 0).unwrap();
        p
    }

    fn slugs(ps: &[&Project]) -> Vec<String> {
        ps.iter().map(|p| p.slug.clone()).collect()
    }

    fn owned(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn missing_projects_come_first_newest_first() {
        let _home = TempHome::new("order-arrange");
        let ps = vec![
            project("a", State::Live, 1),
            project("b", State::Live, 2),
            project("c", State::Live, 3),
            project("d", State::Live, 4),
        ];
        let order = owned(&["c", "gone", "a"]);
        assert_eq!(slugs(&arrange(&ps, &order)), ["d", "b", "c", "a"]);
    }

    #[test]
    fn a_moved_project_lands_next_to_its_target() {
        let order = owned(&["a", "b", "c", "d"]);
        assert_eq!(moved(order.clone(), "d", "b", true), ["a", "d", "b", "c"]);
        assert_eq!(moved(order.clone(), "a", "c", false), ["b", "c", "a", "d"]);
        assert_eq!(moved(order.clone(), "a", "a", true), order);
        assert_eq!(moved(order.clone(), "x", "a", true), order);
        assert_eq!(moved(order.clone(), "a", "x", true), order);
    }

    #[test]
    fn sections_put_news_first_then_live_before_frozen_and_idle_frozen_last() {
        let _home = TempHome::new("order-sections");
        let waits = || Some(Wait::new(Condition::Manual { text: "x".into() }));
        let mut ps = vec![
            project("frozen-ready", State::Frozen, 1),
            project("live-waiting", State::Live, 2),
            project("frozen-waiting", State::Frozen, 3),
            project("live-ready", State::Live, 4),
            project("live-busy", State::Live, 5),
            project("done", State::Done, 6),
        ];
        ps[1].wait = waits();
        ps[2].wait = waits();
        let order = owned(&[
            "frozen-ready",
            "live-waiting",
            "frozen-waiting",
            "live-ready",
            "live-busy",
            "done",
        ]);
        ps.push(project("live-idle", State::Live, 7));
        ps.push(project("frozen-news", State::Frozen, 8));
        ps.push(project("frozen-idle", State::Frozen, 9));
        let standing = |p: &Project| Standing {
            busy: p.slug == "live-busy",
            news: p.slug == "frozen-news",
            next: p.slug.ends_with("-ready"),
        };
        let names: Vec<(Section, Vec<String>)> = sections(&ps, &order, standing)
            .iter()
            .map(|(s, ps)| (*s, slugs(ps)))
            .collect();
        assert_eq!(
            names,
            [
                (
                    Section::Ready,
                    owned(&["frozen-news", "live-ready", "frozen-ready"])
                ),
                (Section::NeedsStep, owned(&["live-idle"])),
                (Section::Waiting, owned(&["live-waiting", "live-busy"])),
                (Section::Frozen, owned(&["frozen-idle", "frozen-waiting"])),
            ]
        );
    }

    #[test]
    fn a_frozen_project_that_waits_shows_in_frozen_until_its_wait_clears() {
        let _home = TempHome::new("order-frozen-wait");
        let mut ps = vec![project("a", State::Frozen, 1)];
        ps[0].wait = Some(Wait::new(Condition::Manual { text: "x".into() }));
        let news = |_: &Project| Standing {
            news: true,
            next: true,
            ..Standing::default()
        };
        assert_eq!(sections(&ps, &[], news)[0].0, Section::Frozen);
        ps[0].wait = None;
        assert_eq!(sections(&ps, &[], news)[0].0, Section::Ready);
    }

    #[test]
    fn a_project_keeps_its_place_when_it_changes_section() {
        let _home = TempHome::new("order-groups");
        let mut ps = vec![
            project("a", State::Frozen, 1),
            project("b", State::Frozen, 2),
            project("c", State::Frozen, 3),
        ];
        ps[1].wait = Some(Wait::new(Condition::Manual { text: "x".into() }));
        let order = owned(&["c", "b", "a"]);
        let none = |_: &Project| Standing {
            next: true,
            ..Standing::default()
        };
        let grouped = sections(&ps, &order, none);
        assert_eq!(slugs(&grouped[0].1), ["c", "a"]);
        assert_eq!(slugs(&grouped[1].1), ["b"]);
        // b's wait clears, so it moves from Frozen to Ready, between c and a as in the order.
        ps[1].wait = None;
        let grouped = sections(&ps, &order, none);
        assert_eq!(slugs(&grouped[0].1), ["c", "b", "a"]);
    }

    #[test]
    fn placing_saves_the_whole_order_and_new_projects_go_on_top() {
        let _home = TempHome::new("order-place");
        let ps = vec![
            project("a", State::Live, 1),
            project("b", State::Live, 2),
            project("c", State::Live, 3),
        ];
        // With no file, the order is c, b, a.
        place(&ps, "a", "c", true).unwrap();
        assert_eq!(load(), ["a", "c", "b"]);
        add_to_top("new").unwrap();
        assert_eq!(load(), ["new", "a", "c", "b"]);
        add_to_top("a").unwrap();
        assert_eq!(load(), ["a", "new", "c", "b"]);
    }
}
