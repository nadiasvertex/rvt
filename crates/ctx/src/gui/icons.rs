//! The icons the app draws beside items, journal entries, waits, tabs and groups, and the asset
//! source that embeds them. They are Lucide icons from the component library's catalog, tinted
//! with the theme's colors.

use std::borrow::Cow;

use ctx_core::item::ItemRef;
use ctx_core::order::{Group, Section};
use ctx_core::wait::Condition;
use gpui_kit::assets::{IconName, icon_assets};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::theme::*;

icon_assets!(
    Icons,
    [
        Activity,
        BellRing,
        Bot,
        Calendar,
        Circle,
        CircleCheck,
        ClipboardList,
        Clock,
        FileText,
        GitBranch,
        GitMerge,
        GitPullRequest,
        Hand,
        Hourglass,
        Inbox,
        Link,
        ListChecks,
        MessageSquare,
        Play,
        RotateCcw,
        Snowflake,
        Sparkles,
        SquareTerminal,
        StickyNote,
        TimerOff,
        TriangleAlert,
        Workflow,
    ]
);

/// The app's icons, then the component library's own.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Icons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(Icons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

pub const TERMINAL: IconName = IconName::SquareTerminal;
pub const CLAUDE_SESSION: IconName = IconName::Bot;
pub const NOTE: IconName = IconName::StickyNote;
pub const FILE: IconName = IconName::FileText;
pub const REVIEW: IconName = IconName::GitPullRequest;
pub const PLAN: IconName = IconName::ListChecks;
/// The home view's group of waits to check on.
pub const STALE: IconName = IconName::Hourglass;

/// The home view's Unfiled section.
pub const UNFILED: IconName = IconName::Inbox;

/// An icon at a size, in a color.
pub fn icon(name: IconName, size: f32, color: Color) -> Svg {
    svg()
        .path(name.path())
        .flex_none()
        .size(px(size))
        .text_color(themed(color))
}

/// What kind of thing an item is: a PR, an MR, a work item, a branch, a file or a link.
pub fn item(item: &ItemRef) -> IconName {
    match item {
        ItemRef::AdoPr { .. } | ItemRef::GithubPr { .. } | ItemRef::ForgejoPr { .. } => {
            IconName::GitPullRequest
        }
        ItemRef::GitlabMr { .. } => IconName::GitMerge,
        ItemRef::WorkItem { .. } => IconName::ClipboardList,
        ItemRef::Branch { .. } => IconName::GitBranch,
        ItemRef::File { .. } => FILE,
        ItemRef::Url { .. } => IconName::Link,
    }
}

/// What a wait watches for.
pub fn wait(condition: &Condition) -> IconName {
    match condition {
        Condition::Manual { .. } => IconName::Hand,
        Condition::Review { .. } | Condition::Comment { .. } => IconName::MessageSquare,
        Condition::Closed { item, .. } if item.starts_with("wi-") => IconName::CircleCheck,
        Condition::Closed { .. } => IconName::GitMerge,
        Condition::CiDone { .. } => IconName::Workflow,
        Condition::WorkItemState { .. } => IconName::ClipboardList,
        Condition::Until { .. } => IconName::Calendar,
        Condition::Claude { .. } => IconName::Bot,
        Condition::Command { .. } => IconName::SquareTerminal,
        Condition::Any { of } => of.first().map_or(IconName::Hourglass, wait),
        Condition::OpenReviews { .. } => IconName::MessageSquare,
    }
}

/// A sidebar group's icon and color, which the home view's matching section shares.
pub fn group(group: Group) -> (IconName, Color) {
    match group {
        Group::Live => (IconName::Activity, LIVE),
        Group::Ready => (IconName::BellRing, ACCENT),
        Group::Waiting => (IconName::Hourglass, WAIT),
        Group::Done => (IconName::CircleCheck, MUTED),
    }
}

/// The icon and color of a section of the home view.
pub fn section(section: Section) -> (IconName, Color) {
    match section {
        Section::Ready => group(Group::Ready),
        Section::NeedsStep => (IconName::Circle, MUTED),
        Section::Waiting => group(Group::Waiting),
        Section::Frozen => (IconName::Snowflake, MUTED),
    }
}

/// A journal entry's icon and color, from the heading ctx wrote for it.
pub fn entry(heading: &str) -> (IconName, Color) {
    if heading.starts_with("frozen Claude session") && heading.ends_with(" lost") {
        return (IconName::TriangleAlert, BAD);
    }
    if heading == "frozen" || heading.starts_with("froze Claude session") {
        return (IconName::Snowflake, ICE);
    }
    if heading == "thawed" || heading.starts_with("thawed Claude session") {
        return (IconName::Play, LIVE);
    }
    if heading.starts_with("waiting on ") {
        return (IconName::Hourglass, WAIT);
    }
    if heading.starts_with("ready: ") {
        return (IconName::BellRing, ACCENT);
    }
    if heading == "summary from Claude" || heading.starts_with("Claude: ") {
        return (IconName::Bot, CLAUDE);
    }
    if let Some(added) = heading.strip_prefix("added ") {
        return (added_item(added), ACCENT);
    }
    match heading {
        "created" => (IconName::Sparkles, ACCENT),
        "done" => (IconName::CircleCheck, LIVE),
        "reopened" => (IconName::RotateCcw, LIVE),
        "wait removed" => (IconName::TimerOff, MUTED),
        _ => (IconName::Circle, FAINT),
    }
}

/// The icon for an item named as `ItemRef::describe` names it, such as `PR 4711` or
/// `work item #99`.
fn added_item(described: &str) -> IconName {
    let kinds = [
        ("PR ", IconName::GitPullRequest),
        ("MR ", IconName::GitMerge),
        ("work item ", IconName::ClipboardList),
        ("branch ", IconName::GitBranch),
        ("file ", IconName::FileText),
        ("link ", IconName::Link),
    ];
    kinds
        .into_iter()
        .find(|(prefix, _)| described.starts_with(prefix))
        .map_or(IconName::Circle, |(_, icon)| icon)
}

#[cfg(test)]
mod tests {
    use super::{
        AppAssets, CLAUDE_SESSION, NOTE, REVIEW, TERMINAL, UNFILED, entry, group, item, wait,
    };
    use chrono::Utc;
    use ctx_core::item::ItemRef;
    use ctx_core::order::Group;
    use ctx_core::wait::Condition;
    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;
    use std::path::PathBuf;

    #[test]
    fn each_journal_heading_ctx_writes_gets_its_own_icon() {
        let cases = [
            ("created", IconName::Sparkles),
            ("frozen", IconName::Snowflake),
            ("froze Claude session fix-ci", IconName::Snowflake),
            ("frozen Claude session fix-ci lost", IconName::TriangleAlert),
            ("thawed", IconName::Play),
            ("thawed Claude session fix-ci", IconName::Play),
            ("reopened", IconName::RotateCcw),
            ("done", IconName::CircleCheck),
            ("waiting on activity on PR 4711", IconName::Hourglass),
            ("wait removed", IconName::TimerOff),
            ("ready: PR 4711 merged", IconName::BellRing),
            ("summary from Claude", IconName::Bot),
            ("Claude: PR 4711, #99", IconName::Bot),
            ("added PR 4711", IconName::GitPullRequest),
            ("added MR mfn-lib-core!1423", IconName::GitMerge),
            ("added work item #99", IconName::ClipboardList),
            ("added branch main", IconName::GitBranch),
            ("added file notes.md", IconName::FileText),
            ("added link Docs", IconName::Link),
            ("something new", IconName::Circle),
        ];
        for (heading, expected) in cases {
            assert_eq!(entry(heading).0, expected, "{heading}");
        }
    }

    #[test]
    fn an_added_item_gets_the_icon_its_item_row_shows() {
        let items = [
            ItemRef::AdoPr { id: 4711 },
            ItemRef::GitlabMr {
                project: "meps/mfn-lib-core".into(),
                iid: 1423,
            },
            ItemRef::WorkItem { id: 99 },
            ItemRef::Branch {
                repo: PathBuf::from("/src/rvt"),
                branch: "main".into(),
            },
            ItemRef::File {
                path: PathBuf::from("/src/notes.md"),
            },
            ItemRef::Url {
                url: "https://example.com".into(),
                title: "Docs".into(),
            },
        ];
        for i in &items {
            let heading = format!("added {}", i.describe());
            assert_eq!(entry(&heading).0, item(i), "{heading}");
        }
    }

    #[test]
    fn a_work_item_closing_shows_a_check_and_a_pr_closing_shows_a_merge() {
        let closed = |item: &str| Condition::Closed {
            item: item.into(),
            label: String::new(),
        };
        assert_eq!(
            wait(&closed(&ItemRef::WorkItem { id: 721451 }.key())),
            IconName::CircleCheck
        );
        assert_eq!(
            wait(&closed(&ItemRef::AdoPr { id: 4711 }.key())),
            IconName::GitMerge
        );
    }

    #[test]
    fn every_icon_the_app_draws_is_embedded() {
        let conditions = [
            Condition::Manual { text: "Bob".into() },
            Condition::Review {
                item: "ado-pr:1".into(),
                label: "PR 1".into(),
                after: None,
                status: None,
            },
            Condition::Closed {
                item: "ado-pr:1".into(),
                label: "PR 1".into(),
            },
            Condition::CiDone {
                item: "ado-pr:1".into(),
                label: "PR 1".into(),
            },
            Condition::Comment {
                item: "ado-pr:1".into(),
                label: "PR 1".into(),
                after: 0,
            },
            Condition::WorkItemState {
                item: "work-item:1".into(),
                label: "#1".into(),
                state: "Done".into(),
            },
            Condition::Until { at: Utc::now() },
            Condition::Claude { terminal: None },
            Condition::Command {
                label: "make".into(),
            },
        ];
        let headings = [
            "created",
            "frozen",
            "frozen Claude session a lost",
            "thawed",
            "reopened",
            "done",
            "waiting on x",
            "wait removed",
            "ready: x",
            "Claude: x",
            "added PR 1",
            "added MR a!1",
            "added work item #1",
            "added branch b",
            "added file f",
            "added link l",
            "other",
        ];
        let mut drawn: Vec<IconName> = conditions.iter().map(wait).collect();
        drawn.extend(headings.iter().map(|h| entry(h).0));
        drawn.extend([Group::Live, Group::Ready, Group::Waiting, Group::Done].map(|g| group(g).0));
        drawn.extend([TERMINAL, CLAUDE_SESSION, NOTE, REVIEW, UNFILED]);
        for name in drawn {
            let path = name.path();
            assert!(
                matches!(AppAssets.load(&path), Ok(Some(_))),
                "{path} is drawn but not embedded"
            );
        }
    }
}
