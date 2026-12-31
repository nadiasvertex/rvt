use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::item::{Ci, ItemState};
use crate::plan::StepId;

/// Something a project waits on. Every kind except `Manual` can clear itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Condition {
    /// Free text with no check, such as "answer from jdoe".
    Manual { text: String },
    /// Any activity on an item. On a PR or MR that is an approval, a vote for changes, a comment
    /// or a close; on a work item, a comment, a change of state or a close. `after` and `status`
    /// are the comment count and status when the wait was set. Waits saved as `approved` by older
    /// versions have neither, so any comment dated after the wait, and any vote for changes,
    /// clears them.
    #[serde(alias = "approved")]
    Review {
        item: String,
        label: String,
        #[serde(default)]
        after: Option<usize>,
        #[serde(default)]
        status: Option<String>,
    },
    /// A PR or MR is merged or closed, or a work item is done.
    Closed { item: String, label: String },
    /// CI on a PR or MR passes or fails after the wait was set.
    CiDone { item: String, label: String },
    /// Someone comments on an item. The wait dialog and `ctx wait` now set `Review` instead,
    /// which also counts a change of state; this kind remains for waits saved before.
    Comment {
        item: String,
        label: String,
        after: usize,
    },
    /// A work item reaches a state, such as `Done` or `Committed`.
    WorkItemState {
        item: String,
        label: String,
        state: String,
    },
    /// A date passes.
    Until { at: DateTime<Utc> },
    /// A Claude Code session in the project stops or asks for input. With a terminal, only sessions
    /// in that terminal count.
    Claude {
        #[serde(default, rename = "pane")]
        terminal: Option<String>,
    },
    /// A command started with `ctx run` exits.
    Command {
        #[serde(default)]
        label: String,
    },
    /// Any one of several conditions, such as activity on any open PR of the project. The list
    /// is fixed when the wait is set.
    Any { of: Vec<Condition> },
    /// Any activity on any open PR or MR of the project. `of` holds a `Review` for each one ctx
    /// watches now, with where it stood when ctx began to watch it. ctx adds the PRs and MRs the
    /// project comes to hold and drops the ones it no longer holds: see `follow`.
    OpenReviews {
        #[serde(default)]
        of: Vec<Condition>,
    },
}

impl Condition {
    /// The key of the item the condition watches, for the kinds that watch one.
    pub fn item(&self) -> Option<&str> {
        match self {
            Condition::Review { item, .. }
            | Condition::Closed { item, .. }
            | Condition::CiDone { item, .. }
            | Condition::Comment { item, .. }
            | Condition::WorkItemState { item, .. } => Some(item),
            Condition::Manual { .. }
            | Condition::Until { .. }
            | Condition::Claude { .. }
            | Condition::Command { .. }
            | Condition::Any { .. }
            | Condition::OpenReviews { .. } => None,
        }
    }

    /// Whether the condition watches the item with `key`, by itself or as one of several.
    pub fn watches(&self, key: &str) -> bool {
        match self {
            Condition::Any { of } | Condition::OpenReviews { of } => {
                of.iter().any(|c| c.watches(key))
            }
            _ => self.item() == Some(key),
        }
    }

    /// Whether the condition names the item with `key`, so the project must keep the item for
    /// the wait to be met. A wait on any open PR does not: it follows what the project holds.
    pub fn requires(&self, key: &str) -> bool {
        match self {
            Condition::Any { of } => of.iter().any(|c| c.requires(key)),
            Condition::OpenReviews { .. } => false,
            _ => self.item() == Some(key),
        }
    }

    /// Whether ctx can tell when the condition is met. It cannot for free text.
    pub fn is_watched(&self) -> bool {
        self.parts()
            .iter()
            .any(|c| !matches!(c, Condition::Manual { .. }))
    }

    /// Whether the condition holds a date, which ends the wait by itself.
    pub fn has_date(&self) -> bool {
        self.parts()
            .iter()
            .any(|c| matches!(c, Condition::Until { .. }))
    }

    /// Whether the condition holds a wait on any open PR or MR, which `follow` keeps current.
    pub fn follows_reviews(&self) -> bool {
        match self {
            Condition::OpenReviews { .. } => true,
            Condition::Any { of } => of.iter().any(Condition::follows_reviews),
            _ => false,
        }
    }

    /// Makes each wait on any open PR or MR in the condition watch what the project holds now:
    /// `held` says whether the project still has an item, and `open` lists its open PRs and MRs
    /// as keys and labels. One that is new starts from where it stands in `items`. Returns
    /// whether anything changed.
    pub fn follow(
        &mut self,
        held: &dyn Fn(&str) -> bool,
        open: &[(String, String)],
        items: &BTreeMap<String, ItemState>,
    ) -> bool {
        match self {
            Condition::Any { of } => {
                // Every part is followed, so this does not stop at the first that changed.
                let mut changed = false;
                for c in of.iter_mut() {
                    changed |= c.follow(held, open, items);
                }
                changed
            }
            Condition::OpenReviews { of } => {
                let before = of.len();
                of.retain(|c| c.item().is_some_and(held));
                let mut changed = of.len() != before;
                for (item, label) in open {
                    if !of.iter().any(|c| c.item() == Some(item.as_str())) {
                        let new = Condition::Review {
                            item: item.clone(),
                            label: label.clone(),
                            after: None,
                            status: None,
                        };
                        of.push(new.starting_now(items));
                        changed = true;
                    }
                }
                changed
            }
            _ => false,
        }
    }

    /// The condition with every wait on Claude in it set to watch `terminal`, or any terminal of
    /// the project for `None`.
    pub fn in_terminal(self, terminal: Option<String>) -> Self {
        match self {
            Condition::Claude { .. } => Condition::Claude { terminal },
            Condition::Any { of } => Condition::Any {
                of: of
                    .into_iter()
                    .map(|c| c.in_terminal(terminal.clone()))
                    .collect(),
            },
            other => other,
        }
    }

    /// The conditions it takes one of to clear the wait: those it holds, or itself.
    pub fn parts(&self) -> Vec<&Condition> {
        match self {
            Condition::Any { of } | Condition::OpenReviews { of } => {
                of.iter().flat_map(Condition::parts).collect()
            }
            one => vec![one],
        }
    }

    /// The alternatives the wait was set with, as the wait dialog lists them: those a wait on
    /// several holds, or the condition itself. A wait on any open PR is one alternative.
    pub fn alternatives(&self) -> Vec<&Condition> {
        match self {
            Condition::Any { of } => of.iter().flat_map(Condition::alternatives).collect(),
            one => vec![one],
        }
    }

    /// Whether the condition is about something running in a terminal now, a Claude session or a
    /// command, rather than about the work. It belongs to the project even when a plan is active:
    /// Claude working on a step does not block the step. A wait on several things is one when
    /// any of them is.
    pub fn is_session(&self) -> bool {
        match self {
            Condition::Claude { .. } | Condition::Command { .. } => true,
            Condition::Any { of } => of.iter().any(Condition::is_session),
            _ => false,
        }
    }

    /// Whether a project waiting on both would wait on the same thing twice: two times, two
    /// Claude or command waits, the same kind of wait on one item, or the same free text. A wait
    /// on any of several things is of the same kind as another such wait and as each of the
    /// things it holds. A new wait replaces one of the same kind.
    pub fn same_kind(&self, other: &Condition) -> bool {
        use Condition::*;
        match (self, other) {
            (Manual { text: a }, Manual { text: b }) => a.trim().eq_ignore_ascii_case(b.trim()),
            (Until { .. }, Until { .. })
            | (Claude { .. }, Claude { .. })
            | (Command { .. }, Command { .. })
            | (Any { .. }, Any { .. })
            | (OpenReviews { .. }, OpenReviews { .. }) => true,
            (Any { of }, one) | (one, Any { of }) => of.iter().any(|c| c.same_kind(one)),
            (Review { .. } | Comment { .. }, Review { .. } | Comment { .. })
            | (Closed { .. }, Closed { .. })
            | (CiDone { .. }, CiDone { .. })
            | (WorkItemState { .. }, WorkItemState { .. }) => self.item() == other.item(),
            _ => false,
        }
    }

    /// A short description for the home screen, such as `Claude` or `activity on !1422`.
    pub fn describe(&self) -> String {
        match self {
            Condition::Manual { text } => waited_for(text).to_string(),
            Condition::Review { label, .. } => format!("activity on {label}"),
            Condition::Closed { label, .. } => format!("{label} to close"),
            Condition::CiDone { label, .. } => format!("CI on {label}"),
            Condition::Comment { label, .. } => format!("comment on {label}"),
            Condition::WorkItemState { label, state, .. } => format!("{label} → {state}"),
            Condition::Until { at } => {
                let local = at.with_timezone(&chrono::Local);
                let days = (local.date_naive() - chrono::Local::now().date_naive()).num_days();
                if days == 0 {
                    format!("until {}", local.format("%H:%M"))
                } else if (0..7).contains(&days) {
                    format!("until {}", local.format("%a %H:%M"))
                } else {
                    format!("until {}", local.format("%b %-d"))
                }
            }
            Condition::Claude { .. } => "Claude".into(),
            Condition::Command { label } if label.is_empty() => "command".into(),
            Condition::Command { label } => label.clone(),
            Condition::OpenReviews { of } => {
                let merge = |c: &Condition| c.item().is_some_and(|k| k.starts_with("mr-"));
                let kind = match (of.iter().any(merge), of.iter().all(merge)) {
                    (true, true) if !of.is_empty() => "MR",
                    (true, _) => "PR or MR",
                    _ => "PR",
                };
                format!("activity on any open {kind}")
            }
            Condition::Any { of } => {
                let reviewed: Vec<&str> = of
                    .iter()
                    .filter_map(|c| match c {
                        Condition::Review { label, .. } => Some(label.as_str()),
                        _ => None,
                    })
                    .collect();
                let activity =
                    (!reviewed.is_empty()).then(|| format!("activity on {}", one_of(&reviewed)));
                // A wait saved before activity took in a close may hold both for one item.
                let covered = |c: &&Condition| match c {
                    Condition::Review { .. } => true,
                    Condition::Closed { item, .. } | Condition::Comment { item, .. } => of
                        .iter()
                        .any(|o| matches!(o, Condition::Review { item: i, .. } if i == item)),
                    _ => false,
                };
                let rest = of.iter().filter(|c| !covered(c)).map(Condition::describe);
                activity
                    .into_iter()
                    .chain(rest)
                    .collect::<Vec<_>>()
                    .join(" or ")
            }
        }
    }
}

/// Free text of a wait without a lead-in such as `waits on`, which every place that shows a wait
/// already says.
pub fn waited_for(text: &str) -> &str {
    let text = text.trim();
    ["waits on ", "waiting on ", "waiting for ", "blocked on "]
        .iter()
        .find_map(|lead| {
            let start = text.get(..lead.len())?;
            start
                .eq_ignore_ascii_case(lead)
                .then(|| text[lead.len()..].trim_start())
        })
        .filter(|rest| !rest.is_empty())
        .unwrap_or(text)
}

/// The most labels `one_of` names before it counts the rest.
const NAMED: usize = 3;

/// A list of alternatives in words, such as `PR 1, PR 2 or PR 3`, or `PR 1, PR 2 or 3 others`
/// when it is long.
fn one_of(labels: &[&str]) -> String {
    match labels {
        [] => String::new(),
        [only] => only.to_string(),
        _ if labels.len() > NAMED => {
            let named = NAMED - 1;
            format!(
                "{} or {} others",
                labels[..named].join(", "),
                labels.len() - named
            )
        }
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    }
}

/// A wait that the first of `conditions` to be met clears: the only one when there is one, and
/// `None` when there are none. Waits on any of several things are taken apart, so the result
/// holds each condition once and none inside another.
pub fn any_of(conditions: impl IntoIterator<Item = Condition>) -> Option<Condition> {
    fn flat(condition: Condition, into: &mut Vec<Condition>) {
        match condition {
            Condition::Any { of } => of.into_iter().for_each(|c| flat(c, into)),
            Condition::OpenReviews { .. }
                if into
                    .iter()
                    .any(|c| matches!(c, Condition::OpenReviews { .. })) => {}
            one if into.contains(&one) => {}
            one => into.push(one),
        }
    }
    let mut of = Vec::new();
    conditions.into_iter().for_each(|c| flat(c, &mut of));
    // Any activity on an item includes a comment on it and its close, and a wait on any open
    // PR includes the activity on each one it holds.
    let followed: Vec<String> = of
        .iter()
        .filter(|c| matches!(c, Condition::OpenReviews { .. }))
        .flat_map(|c| c.parts())
        .filter_map(|c| c.item().map(str::to_string))
        .collect();
    of.retain(|c| !matches!(c, Condition::Review { item, .. } if followed.contains(item)));
    let active: Vec<String> = of
        .iter()
        .filter_map(|c| match c {
            Condition::Review { item, .. } => Some(item.clone()),
            _ => None,
        })
        .chain(followed)
        .collect();
    of.retain(|c| match c {
        Condition::Closed { item, .. } | Condition::Comment { item, .. } => !active.contains(item),
        _ => true,
    });
    match of.len() {
        0 => None,
        1 => of.pop(),
        _ => Some(Condition::Any { of }),
    }
}

/// A wait for activity on any open PR or MR of a project, which starts with `reviews`, each a
/// key and a label, and then follows the project.
pub fn open_reviews(reviews: Vec<(String, String)>) -> Condition {
    Condition::OpenReviews {
        of: reviews
            .into_iter()
            .map(|(item, label)| Condition::Review {
                item,
                label,
                after: None,
                status: None,
            })
            .collect(),
    }
}

/// Whether the shell form of a wait asks for activity on any open PR or MR of the project:
/// `prs`, `mrs` or `reviews`, alone or after `activity` or `any`.
pub fn asks_any_review(args: &[String]) -> bool {
    let words: Vec<String> = args.iter().map(|w| w.to_lowercase()).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    matches!(
        words.as_slice(),
        ["prs" | "mrs" | "reviews"] | ["activity" | "any", "prs" | "mrs" | "reviews"]
    )
}

impl Condition {
    /// Records where the item stands now, so a review or comment wait clears only on what
    /// happens after it is set.
    pub fn starting_now(mut self, items: &BTreeMap<String, ItemState>) -> Self {
        match &mut self {
            Condition::Review {
                item,
                after,
                status,
                ..
            } => {
                let state = items.get(item.as_str());
                *after = Some(state.map_or(0, |s| s.comments));
                *status = Some(state.map(|s| s.status.clone()).unwrap_or_default());
            }
            Condition::Comment { item, after, .. } => {
                *after = items.get(item.as_str()).map_or(0, |s| s.comments);
            }
            Condition::Any { of } | Condition::OpenReviews { of } => {
                *of = std::mem::take(of)
                    .into_iter()
                    .map(|c| c.starting_now(items))
                    .collect();
            }
            _ => {}
        }
        self
    }
}

/// Whether an item's key names a PR, an MR or a work item, which ctx can watch for activity.
fn has_activity(key: &str) -> bool {
    ["pr-", "mr-", "gh-", "fj-", "wi-"]
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

fn is_review(item: &str) -> bool {
    item.starts_with("pr-") || item.starts_with("mr-")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cleared {
    pub at: DateTime<Utc>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    pub set: DateTime<Utc>,
    pub condition: Condition,
    #[serde(default)]
    pub cleared: Option<Cleared>,
    /// The step of the active plan whose block this wait shows, when the plan set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<StepId>,
}

impl Wait {
    pub fn new(condition: Condition) -> Self {
        Wait {
            set: Utc::now(),
            condition,
            cleared: None,
            step: None,
        }
    }

    /// The wait on a step blocked on `condition` since `since`, so `check` can watch it.
    pub fn on_step(step: StepId, condition: Condition, since: Option<DateTime<Utc>>) -> Self {
        Wait {
            set: since.unwrap_or(DateTime::UNIX_EPOCH),
            condition,
            cleared: None,
            step: Some(step),
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.cleared.is_none()
    }

    /// Whether the project itself still waits on a Claude session or a command.
    pub fn is_session(&self) -> bool {
        self.is_waiting() && self.step.is_none() && self.condition.is_session()
    }
}

/// Something that happened in a project's workspace, recorded by `ctx event` or `ctx run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub time: DateTime<Utc>,
    pub kind: EventKind,
    #[serde(default, rename = "pane")]
    pub terminal: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    ClaudeStart,
    ClaudeEnd,
    ClaudeStop,
    ClaudeNotification,
    CommandStart,
    CommandExit,
}

/// The reason the condition is met, or `None` while it still waits. Item conditions only count
/// item states fetched after the wait was set, so a stale cache cannot clear them.
pub fn check(
    wait: &Wait,
    items: &BTreeMap<String, ItemState>,
    events: &[Event],
    now: DateTime<Utc>,
) -> Option<String> {
    met(&wait.condition, wait.set, items, events, now)
}

/// The reason `condition`, waited on since `set`, is met.
fn met(
    condition: &Condition,
    set: DateTime<Utc>,
    items: &BTreeMap<String, ItemState>,
    events: &[Event],
    now: DateTime<Utc>,
) -> Option<String> {
    let fresh = |key: &str| items.get(key).filter(|s| s.fetched > set);
    let after = |e: &&Event| e.time >= set;
    match condition {
        Condition::Any { of } | Condition::OpenReviews { of } => {
            of.iter().find_map(|c| met(c, set, items, events, now))
        }
        Condition::Manual { .. } => None,
        Condition::Review {
            item,
            label,
            after: count,
            status,
        } => fresh(item).and_then(|s| {
            let voted = status.as_ref() != Some(&s.status);
            let commented = match count {
                Some(count) => s.comments > *count,
                None => s.last_comment.as_ref().is_some_and(|c| c.date > set),
            };
            if !s.open {
                Some(format!("{label} {}", s.status.to_lowercase()))
            } else if s.approved {
                Some(format!("{label} approved"))
            } else if voted && s.status == "Waiting" {
                Some(format!("changes requested on {label}"))
            } else if voted && s.status == "Rejected" {
                Some(format!("{label} rejected"))
            } else if commented {
                Some(match &s.last_comment {
                    Some(c) => format!("{} commented on {label}", c.author),
                    None => format!("new comment on {label}"),
                })
            } else if voted && status.is_some() && !is_review(item) {
                Some(format!("{label} is now {}", s.status))
            } else {
                None
            }
        }),
        Condition::Closed { item, label } => fresh(item)
            .filter(|s| !s.open)
            .map(|s| format!("{label} {}", s.status.to_lowercase())),
        Condition::CiDone { item, label } => fresh(item).and_then(|s| match s.ci {
            Some(Ci::Passed) => Some(format!("CI green on {label}")),
            Some(Ci::Failed) => Some(format!("CI failed on {label}")),
            _ => None,
        }),
        Condition::Comment {
            item,
            label,
            after: count,
        } => fresh(item)
            .filter(|s| s.comments > *count)
            .map(|s| match &s.last_comment {
                Some(c) => format!("{} replied on {label}", c.author),
                None => format!("new comment on {label}"),
            }),
        Condition::WorkItemState { item, label, state } => fresh(item)
            .filter(|s| s.status.eq_ignore_ascii_case(state))
            .map(|_| format!("{label} is {state}")),
        Condition::Until { at } => (now >= *at).then(|| "date reached".to_string()),
        Condition::Claude { terminal } => events
            .iter()
            .filter(after)
            .filter(|e| {
                matches!(
                    e.kind,
                    EventKind::ClaudeStop | EventKind::ClaudeNotification | EventKind::ClaudeEnd
                )
            })
            .filter(|e| terminal.is_none() || e.terminal == *terminal)
            .next_back()
            .map(|e| match e.kind {
                EventKind::ClaudeNotification => "Claude needs input".to_string(),
                EventKind::ClaudeEnd => "Claude exited".to_string(),
                _ => "Claude finished".to_string(),
            }),
        Condition::Command { label } => events
            .iter()
            .filter(after)
            .filter(|e| e.kind == EventKind::CommandExit)
            .next_back()
            .map(|e| {
                let what = if label.is_empty() { "command" } else { label };
                format!("{what} finished, exit {}", e.detail)
            }),
    }
}

/// Parses the shell form of a wait condition, as `ctx wait` takes it: `claude`, `cmd`,
/// `activity <item>`, `closed <item>`, `ci <item>`, `state <item> <state>`, `until <date or
/// duration>`, or any other text as a manual wait. `review`, `approved`, `comment` and `reply`
/// are other names for `activity`, and an item of the project on its own means `activity` on it.
pub fn parse_shell(
    args: &[String],
    resolve: impl Fn(&str) -> Option<(String, String)>,
) -> Result<Condition, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let find = |arg: &str| -> Result<(String, String), String> {
        if arg.is_empty() {
            return Err("name the item to watch".into());
        }
        resolve(arg).ok_or_else(|| format!("no item in the project matches {arg}"))
    };
    // An item may be written as its label, which can be two words, such as `PR 12`.
    let item = |i: usize| find(&words.get(i..).unwrap_or_default().join(" "));
    match words.first().map(|w| w.to_lowercase()).as_deref() {
        None => Err("say what to wait on".into()),
        Some("claude") => Ok(Condition::Claude { terminal: None }),
        Some("cmd" | "command") => Ok(Condition::Command {
            label: words[1..].join(" "),
        }),
        Some("activity" | "review" | "approved" | "approval" | "comment" | "reply") => {
            item(1).map(|(item, label)| Condition::Review {
                item,
                label,
                after: None,
                status: None,
            })
        }
        Some("closed" | "merged" | "done") => {
            item(1).map(|(item, label)| Condition::Closed { item, label })
        }
        Some("ci") => item(1).map(|(item, label)| Condition::CiDone { item, label }),
        Some("state") => {
            let (item, label) = find(words.get(1).copied().unwrap_or_default())?;
            let state = words[2..].join(" ");
            if state.is_empty() {
                return Err("name the state to wait for".into());
            }
            Ok(Condition::WorkItemState { item, label, state })
        }
        Some("until") => parse_when(&words[1..].join(" "), Utc::now())
            .map(|at| Condition::Until { at })
            .ok_or_else(|| {
                "use a duration such as 30m, 2h or 3d, or a date such as 2026-11-20".into()
            }),
        Some(_) => {
            let text = words.join(" ");
            Ok(match resolve(&text).filter(|(key, _)| has_activity(key)) {
                Some((item, label)) => Condition::Review {
                    item,
                    label,
                    after: None,
                    status: None,
                },
                None => Condition::Manual { text },
            })
        }
    }
}

/// Reads `30m`, `2h`, `3d`, a weekday such as `thu`, or `YYYY-MM-DD` (9:00 local that day).
pub fn parse_when(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let nine = |date: NaiveDate| {
        Local
            .from_local_datetime(&date.and_hms_opt(9, 0, 0)?)
            .earliest()
            .map(|d| d.with_timezone(&Utc))
    };
    if let Ok(date) = NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
        return nine(date);
    }
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit())
            .unwrap_or(text.len()),
    );
    if let Ok(n) = number.parse::<i64>() {
        let span = match unit.trim() {
            "m" | "min" | "mins" | "minutes" => Duration::minutes(n),
            "h" | "hr" | "hrs" | "hours" => Duration::hours(n),
            "d" | "day" | "days" => Duration::days(n),
            "w" | "week" | "weeks" => Duration::weeks(n),
            _ => return None,
        };
        return Some(now + span);
    }
    let weekdays = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let target = weekdays.iter().position(|d| text.starts_with(d))? as i64;
    let today = now.with_timezone(&Local).date_naive();
    let current = today.weekday().num_days_from_monday() as i64;
    let ahead = (target - current).rem_euclid(7);
    let at = nine(today + Duration::days(ahead))?;
    if at > now {
        Some(at)
    } else {
        nine(today + Duration::days(ahead + 7))
    }
}

/// The terminal a Claude session runs in: where it last started, unless it ended or another
/// session started in that terminal since.
pub fn claude_terminal(events: &[Event], id: &str) -> Option<String> {
    let start = events
        .iter()
        .rposition(|e| e.kind == EventKind::ClaudeStart && e.session.as_deref() == Some(id))?;
    let terminal = events[start].terminal.clone()?;
    let gone = events[start + 1..].iter().any(|e| match e.kind {
        EventKind::ClaudeStart => e.terminal.as_deref() == Some(terminal.as_str()),
        EventKind::ClaudeEnd => e.session.as_deref() == Some(id),
        _ => false,
    });
    (!gone).then_some(terminal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{LastComment, Tone};
    use chrono::Duration;

    fn state(fetched: DateTime<Utc>) -> ItemState {
        ItemState {
            title: "t".into(),
            status: "Active".into(),
            tone: Tone::Neutral,
            open: true,
            approved: false,
            ci: None,
            conflicts: false,
            replies_due: 0,
            head: None,
            comments: 2,
            last_comment: None,
            url: None,
            text: String::new(),
            description: String::new(),
            conversation: Vec::new(),
            author: String::new(),
            viewer: None,
            related: Vec::new(),
            fetched,
        }
    }

    fn wait(condition: Condition, set: DateTime<Utc>) -> Wait {
        Wait {
            set,
            condition,
            cleared: None,
            step: None,
        }
    }

    #[test]
    fn waits_of_the_same_kind_are_times_sessions_commands_or_one_kind_on_one_item() {
        let now = Utc::now();
        let until = |h| Condition::Until {
            at: now + Duration::hours(h),
        };
        let activity = |item: &str| Condition::Review {
            item: item.into(),
            label: item.into(),
            after: None,
            status: None,
        };
        let closed = |item: &str| Condition::Closed {
            item: item.into(),
            label: item.into(),
        };
        let comment = Condition::Comment {
            item: "pr-1".into(),
            label: "PR 1".into(),
            after: 0,
        };
        let manual = |text: &str| Condition::Manual { text: text.into() };
        assert!(until(1).same_kind(&until(24)));
        assert!(
            Condition::Claude { terminal: None }.same_kind(&Condition::Claude {
                terminal: Some("t1".into())
            })
        );
        assert!(activity("pr-1").same_kind(&comment));
        assert!(closed("pr-1").same_kind(&closed("pr-1")));
        assert!(manual("jdoe ").same_kind(&manual("JDoe")));
        assert!(!activity("pr-1").same_kind(&activity("pr-2")));
        assert!(!activity("pr-1").same_kind(&closed("pr-1")));
        assert!(!manual("jdoe").same_kind(&manual("CI")));
        assert!(!until(1).same_kind(&Condition::Claude { terminal: None }));
    }

    #[test]
    fn item_conditions_clear_only_on_states_fetched_after_the_wait() {
        let set = Utc::now();
        let ci = wait(
            Condition::CiDone {
                item: "mr-x".into(),
                label: "!1".into(),
            },
            set,
        );
        let mut old = state(set - Duration::minutes(1));
        old.ci = Some(Ci::Passed);
        let mut items = BTreeMap::from([("mr-x".to_string(), old)]);
        assert_eq!(
            check(&ci, &items, &[], set),
            None,
            "a fetch from before the wait"
        );

        let mut running = state(set + Duration::minutes(1));
        running.ci = Some(Ci::Running);
        items.insert("mr-x".into(), running.clone());
        assert_eq!(check(&ci, &items, &[], set), None);

        running.ci = Some(Ci::Failed);
        items.insert("mr-x".into(), running);
        assert_eq!(
            check(&ci, &items, &[], set).as_deref(),
            Some("CI failed on !1")
        );
    }

    #[test]
    fn comment_closed_and_state_conditions() {
        let set = Utc::now();
        let later = set + Duration::minutes(5);
        let mut s = state(later);
        s.comments = 3;
        s.last_comment = Some(LastComment {
            author: "jdoe".into(),
            date: later,
            snippet: String::new(),
        });
        let items = BTreeMap::from([("pr-1".to_string(), s.clone())]);
        let comment = |after| {
            wait(
                Condition::Comment {
                    item: "pr-1".into(),
                    label: "PR 1".into(),
                    after,
                },
                set,
            )
        };
        assert_eq!(
            check(&comment(2), &items, &[], later).as_deref(),
            Some("jdoe replied on PR 1")
        );
        assert_eq!(check(&comment(3), &items, &[], later), None);

        let closed = wait(
            Condition::Closed {
                item: "pr-1".into(),
                label: "PR 1".into(),
            },
            set,
        );
        assert_eq!(check(&closed, &items, &[], later), None);
        s.open = false;
        s.status = "Merged".into();
        let items = BTreeMap::from([("pr-1".to_string(), s.clone())]);
        assert_eq!(
            check(&closed, &items, &[], later).as_deref(),
            Some("PR 1 merged")
        );

        let done = wait(
            Condition::WorkItemState {
                item: "pr-1".into(),
                label: "#1".into(),
                state: "merged".into(),
            },
            set,
        );
        assert_eq!(
            check(&done, &items, &[], later).as_deref(),
            Some("#1 is merged")
        );
    }

    fn review(after: usize, status: &str, set: DateTime<Utc>) -> Wait {
        wait(
            Condition::Review {
                item: "pr-1".into(),
                label: "PR 1".into(),
                after: Some(after),
                status: Some(status.into()),
            },
            set,
        )
    }

    #[test]
    fn a_review_wait_clears_on_an_approval_a_vote_a_comment_or_a_close() {
        let set = Utc::now();
        let later = set + Duration::minutes(5);
        let quiet = state(later);
        let reason = |w: &Wait, s: &ItemState| {
            check(
                w,
                &BTreeMap::from([("pr-1".to_string(), s.clone())]),
                &[],
                later,
            )
        };
        assert_eq!(reason(&review(2, "Active", set), &quiet), None);

        let mut commented = quiet.clone();
        commented.comments = 3;
        commented.last_comment = Some(LastComment {
            author: "jdoe".into(),
            date: later,
            snippet: String::new(),
        });
        assert_eq!(
            reason(&review(2, "Active", set), &commented).as_deref(),
            Some("jdoe commented on PR 1")
        );
        assert_eq!(reason(&review(3, "Active", set), &commented), None);

        let mut approved = quiet.clone();
        approved.approved = true;
        approved.status = "Approved".into();
        assert_eq!(
            reason(&review(2, "Active", set), &approved).as_deref(),
            Some("PR 1 approved")
        );

        let mut waiting = quiet.clone();
        waiting.status = "Waiting".into();
        assert_eq!(
            reason(&review(2, "Active", set), &waiting).as_deref(),
            Some("changes requested on PR 1")
        );
        assert_eq!(
            reason(&review(2, "Waiting", set), &waiting),
            None,
            "a vote from before the wait"
        );
        let mut rejected = quiet.clone();
        rejected.status = "Rejected".into();
        assert_eq!(
            reason(&review(2, "Active", set), &rejected).as_deref(),
            Some("PR 1 rejected")
        );

        let mut merged = quiet.clone();
        merged.open = false;
        merged.status = "Merged".into();
        assert_eq!(
            reason(&review(2, "Active", set), &merged).as_deref(),
            Some("PR 1 merged")
        );
    }

    #[test]
    fn an_activity_wait_on_a_work_item_clears_on_a_comment_or_a_change_of_state() {
        let set = Utc::now();
        let later = set + Duration::minutes(5);
        let activity = |status: &str| {
            wait(
                Condition::Review {
                    item: "wi-5".into(),
                    label: "#5".into(),
                    after: Some(2),
                    status: Some(status.into()),
                },
                set,
            )
        };
        let reason = |w: &Wait, s: &ItemState| {
            check(
                w,
                &BTreeMap::from([("wi-5".to_string(), s.clone())]),
                &[],
                later,
            )
        };
        let quiet = state(later);
        assert_eq!(reason(&activity("Active"), &quiet), None);

        let mut resolved = quiet.clone();
        resolved.status = "Resolved".into();
        assert_eq!(
            reason(&activity("Active"), &resolved).as_deref(),
            Some("#5 is now Resolved")
        );

        let mut commented = quiet.clone();
        commented.comments = 3;
        assert_eq!(
            reason(&activity("Active"), &commented).as_deref(),
            Some("new comment on #5")
        );

        let older = wait(
            Condition::Review {
                item: "wi-5".into(),
                label: "#5".into(),
                after: None,
                status: None,
            },
            set,
        );
        assert_eq!(reason(&older, &quiet), None, "a wait with no status saved");
    }

    #[test]
    fn a_pr_status_change_alone_does_not_count_as_activity() {
        let set = Utc::now();
        let later = set + Duration::minutes(5);
        let mut s = state(later);
        s.status = "CI failing".into();
        let items = BTreeMap::from([("pr-1".to_string(), s)]);
        assert_eq!(check(&review(2, "Active", set), &items, &[], later), None);
    }

    fn activity(item: &str, label: &str) -> Condition {
        Condition::Review {
            item: item.into(),
            label: label.into(),
            after: Some(2),
            status: Some("Active".into()),
        }
    }

    #[test]
    fn a_wait_on_any_of_several_clears_on_the_first_that_is_met_and_names_it() {
        let set = Utc::now();
        let later = set + Duration::minutes(1);
        let any = wait(
            Condition::Any {
                of: vec![
                    activity("pr-1", "PR 1"),
                    Condition::CiDone {
                        item: "pr-2".into(),
                        label: "PR 2".into(),
                    },
                    Condition::Until {
                        at: set + Duration::hours(1),
                    },
                ],
            },
            set,
        );
        let mut items = BTreeMap::from([
            ("pr-1".to_string(), state(later)),
            ("pr-2".to_string(), state(later)),
        ]);
        assert_eq!(check(&any, &items, &[], later), None, "nothing happened");

        let mut green = state(later);
        green.ci = Some(Ci::Passed);
        items.insert("pr-2".into(), green);
        assert_eq!(
            check(&any, &items, &[], later).as_deref(),
            Some("CI green on PR 2")
        );

        items.insert("pr-2".into(), state(later));
        assert_eq!(
            check(&any, &items, &[], set + Duration::hours(2)).as_deref(),
            Some("date reached")
        );
    }

    #[test]
    fn any_of_holds_each_condition_once_and_is_the_condition_itself_for_one() {
        let (one, two) = (activity("pr-1", "PR 1"), activity("pr-2", "PR 2"));
        assert_eq!(any_of([]), None);
        assert_eq!(any_of([one.clone(), one.clone()]), Some(one.clone()));
        let both = Condition::Any {
            of: vec![one.clone(), two.clone()],
        };
        assert_eq!(any_of([one.clone(), two.clone()]), Some(both.clone()));
        let claude = Condition::Claude { terminal: None };
        assert_eq!(
            any_of([both, two.clone(), claude.clone()]),
            Some(Condition::Any {
                of: vec![one, two, claude]
            }),
            "a wait on several is taken apart"
        );
    }

    #[test]
    fn free_text_is_described_without_a_lead_in_that_repeats_the_label() {
        let said = |text: &str| Condition::Manual { text: text.into() }.describe();
        assert_eq!(said("waits on phases 1-3"), "phases 1-3");
        assert_eq!(said("Waiting on  the review"), "the review");
        assert_eq!(said("blocked on CI"), "CI");
        assert_eq!(said("answer from jdoe"), "answer from jdoe");
        assert_eq!(said("waits on "), "waits on");
        assert_eq!(said("waitress on shift"), "waitress on shift");
    }

    #[test]
    fn activity_on_an_item_takes_in_its_close_and_its_comments() {
        let closed = |item: &str| Condition::Closed {
            item: item.into(),
            label: item.into(),
        };
        let comment = Condition::Comment {
            item: "pr-1".into(),
            label: "PR 1".into(),
            after: 0,
        };
        assert_eq!(
            any_of([closed("pr-1"), activity("pr-1", "PR 1"), comment]),
            Some(activity("pr-1", "PR 1")),
            "activity already clears on both"
        );
        assert_eq!(
            any_of([activity("pr-1", "PR 1"), closed("pr-2")]),
            Some(Condition::Any {
                of: vec![activity("pr-1", "PR 1"), closed("pr-2")]
            }),
            "the close of another item stays"
        );
    }

    #[test]
    fn a_wait_on_several_is_described_by_what_it_holds() {
        let on = |n: usize| {
            let reviews = (1..=n).map(|i| (format!("pr-{i}"), format!("PR {i}")));
            any_of(reviews.map(|(item, label)| activity(&item, &label)))
                .unwrap()
                .describe()
        };
        assert_eq!(on(1), "activity on PR 1");
        assert_eq!(on(2), "activity on PR 1 or PR 2");
        assert_eq!(on(3), "activity on PR 1, PR 2 or PR 3");
        assert_eq!(on(5), "activity on PR 1, PR 2 or 3 others");
        let mixed = any_of([
            activity("pr-1", "PR 1"),
            Condition::CiDone {
                item: "pr-2".into(),
                label: "PR 2".into(),
            },
        ]);
        assert_eq!(mixed.unwrap().describe(), "activity on PR 1 or CI on PR 2");
    }

    #[test]
    fn a_wait_on_several_starts_each_now_and_watches_each_item() {
        let mut s = state(Utc::now());
        s.comments = 4;
        let items = BTreeMap::from([("pr-2".to_string(), s)]);
        let fresh = |item: &str| Condition::Review {
            item: item.into(),
            label: item.into(),
            after: None,
            status: None,
        };
        let any = any_of([fresh("pr-1"), fresh("pr-2")]).unwrap();
        assert!(any.watches("pr-2") && !any.watches("pr-3"));
        assert_eq!(any.item(), None);
        let Condition::Any { of } = any.starting_now(&items) else {
            panic!("still a wait on several");
        };
        assert!(
            matches!(&of[1], Condition::Review { after: Some(4), status: Some(s), .. } if s == "Active"),
            "{of:?}"
        );
        assert!(matches!(&of[0], Condition::Review { after: Some(0), .. }));
    }

    #[test]
    fn a_wait_on_several_is_of_the_kind_of_each_thing_it_holds() {
        let any = any_of([
            activity("pr-1", "PR 1"),
            Condition::Until { at: Utc::now() },
        ])
        .unwrap();
        assert!(any.same_kind(&activity("pr-1", "PR 1")));
        assert!(Condition::Until { at: Utc::now() }.same_kind(&any));
        assert!(any.same_kind(&any_of([activity("pr-8", ""), activity("pr-9", "")]).unwrap()));
        assert!(!any.same_kind(&activity("pr-2", "PR 2")));
        assert!(!any.is_session());
        let with_claude = any_of([any, Condition::Claude { terminal: None }]).unwrap();
        assert!(
            with_claude.is_session(),
            "it belongs to the project, as a wait on Claude does"
        );
    }

    #[test]
    fn a_wait_on_any_open_pr_takes_in_new_prs_and_lets_go_of_removed_ones() {
        let set = Utc::now() - chrono::Duration::hours(1);
        let reviews = |ids: &[u32]| -> Vec<(String, String)> {
            ids.iter()
                .map(|i| (format!("pr-{i}"), format!("PR {i}")))
                .collect()
        };
        let mut items = BTreeMap::new();
        items.insert("pr-3".to_string(), state(Utc::now()));
        let mut on = open_reviews(reviews(&[1, 2])).starting_now(&items);
        assert_eq!(on.describe(), "activity on any open PR");
        assert!(on.watches("pr-2"), "the panel marks each PR it watches");
        assert!(!on.requires("pr-2"), "but the project may drop one");
        assert!(!on.clone().follow(&|_| true, &reviews(&[1, 2]), &items));

        let held = |key: &str| key != "pr-1";
        assert!(on.follow(&held, &reviews(&[2, 3]), &items));
        let watched: Vec<&str> = on.parts().iter().filter_map(|c| c.item()).collect();
        assert_eq!(watched, ["pr-2", "pr-3"]);
        // PR 3 had two comments when ctx began to watch it, so only a third counts.
        assert_eq!(check(&wait(on.clone(), set), &items, &[], Utc::now()), None);
        items.get_mut("pr-3").unwrap().comments = 3;
        assert_eq!(
            check(&wait(on.clone(), set), &items, &[], Utc::now()).as_deref(),
            Some("new comment on PR 3")
        );

        let saved = toml::to_string(&Wait::new(on.clone())).unwrap();
        let read: Wait = toml::from_str(&saved).unwrap();
        assert_eq!(read.condition, on, "{saved}");
        assert_eq!(
            open_reviews(vec![("mr-g/p!1".into(), "p!1".into())]).describe(),
            "activity on any open MR"
        );
    }

    #[test]
    fn a_wait_on_any_open_pr_is_held_once_and_takes_in_activity_on_one_of_them() {
        let prs = || open_reviews(vec![("pr-1".into(), "PR 1".into())]);
        let ci = Condition::CiDone {
            item: "pr-1".into(),
            label: "PR 1".into(),
        };
        let closed = Condition::Closed {
            item: "pr-1".into(),
            label: "PR 1".into(),
        };
        assert_eq!(
            any_of([prs(), activity("pr-1", "PR 1"), closed, prs(), ci.clone()]),
            Some(Condition::Any {
                of: vec![prs(), ci]
            })
        );
        let any = any_of([prs(), Condition::Claude { terminal: None }]).unwrap();
        assert_eq!(
            any.alternatives().len(),
            2,
            "the dialog lists it as one choice"
        );
        assert!(any.follows_reviews() && any.is_watched() && !any.has_date());
    }

    #[test]
    fn a_wait_on_several_round_trips_through_toml_and_claude_takes_the_terminal() {
        let any = any_of([
            activity("pr-1", "PR 1"),
            Condition::Claude { terminal: None },
        ])
        .unwrap()
        .in_terminal(Some("t1".into()));
        assert_eq!(
            any.parts()[1],
            &Condition::Claude {
                terminal: Some("t1".into())
            }
        );
        let saved = toml::to_string(&Wait::new(any.clone())).unwrap();
        let read: Wait = toml::from_str(&saved).unwrap();
        assert_eq!(read.condition, any, "{saved}");
    }

    #[test]
    fn prs_alone_or_after_activity_asks_for_any_open_review() {
        let words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        for form in ["prs", "PRs", "mrs", "activity prs", "any pr", "any mrs"] {
            assert_eq!(asks_any_review(&words(form)), form != "any pr", "{form}");
        }
        assert!(!asks_any_review(&words("prs from jdoe")));
        assert!(!asks_any_review(&words("closed prs")));
    }

    #[test]
    fn starting_now_takes_the_comment_count_and_status_of_the_item() {
        let mut s = state(Utc::now());
        s.comments = 4;
        s.status = "Waiting".into();
        let items = BTreeMap::from([("pr-1".to_string(), s)]);
        let set = review(0, "", Utc::now()).condition.starting_now(&items);
        assert_eq!(set, review(4, "Waiting", Utc::now()).condition);
        let comment = Condition::Comment {
            item: "pr-1".into(),
            label: "PR 1".into(),
            after: 0,
        };
        assert_eq!(
            comment.starting_now(&items),
            Condition::Comment {
                item: "pr-1".into(),
                label: "PR 1".into(),
                after: 4,
            }
        );
    }

    #[test]
    fn an_approval_wait_saved_by_an_older_version_clears_on_comments_dated_after_it() {
        #[derive(Deserialize)]
        struct Saved {
            wait: Wait,
        }
        let saved: Saved = toml::from_str(
            r#"
            [wait]
            set = "2026-11-01T10:00:00Z"
            [wait.condition]
            kind = "approved"
            item = "pr-1"
            label = "PR 1"
            "#,
        )
        .unwrap();
        assert_eq!(
            saved.wait.condition,
            Condition::Review {
                item: "pr-1".into(),
                label: "PR 1".into(),
                after: None,
                status: None,
            }
        );
        let set = saved.wait.set;
        let mut s = state(set + Duration::minutes(5));
        s.comments = 9;
        s.last_comment = Some(LastComment {
            author: "jdoe".into(),
            date: set - Duration::minutes(1),
            snippet: String::new(),
        });
        let items = |s: &ItemState| BTreeMap::from([("pr-1".to_string(), s.clone())]);
        assert_eq!(
            check(&saved.wait, &items(&s), &[], set),
            None,
            "a comment from before the wait"
        );
        s.last_comment.as_mut().unwrap().date = set + Duration::minutes(1);
        assert_eq!(
            check(&saved.wait, &items(&s), &[], set).as_deref(),
            Some("jdoe commented on PR 1")
        );
    }

    fn event(kind: EventKind, time: DateTime<Utc>, terminal: Option<&str>) -> Event {
        Event {
            time,
            kind,
            terminal: terminal.map(str::to_string),
            session: None,
            detail: "0".into(),
        }
    }

    #[test]
    fn a_claude_session_runs_in_the_terminal_it_last_started_in_until_replaced_or_ended() {
        let t = Utc::now();
        let ev = |kind, terminal: &str, id: &str| Event {
            session: Some(id.into()),
            ..event(kind, t, Some(terminal))
        };
        let resumed = [
            ev(EventKind::ClaudeStart, "%2", "a"),
            ev(EventKind::ClaudeStop, "%2", "a"),
            ev(EventKind::ClaudeStart, "%3", "a"),
            ev(EventKind::ClaudeStart, "%2", "b"),
        ];
        assert_eq!(claude_terminal(&resumed, "a").as_deref(), Some("%3"));
        assert_eq!(claude_terminal(&resumed, "b").as_deref(), Some("%2"));
        let replaced = [
            ev(EventKind::ClaudeStart, "%2", "a"),
            ev(EventKind::ClaudeStart, "%2", "b"),
        ];
        assert_eq!(claude_terminal(&replaced, "a"), None);
        let ended = [
            ev(EventKind::ClaudeStart, "%2", "a"),
            ev(EventKind::ClaudeEnd, "%2", "a"),
        ];
        assert_eq!(claude_terminal(&ended, "a"), None);
        assert_eq!(claude_terminal(&ended, "never"), None);
    }

    #[test]
    fn claude_and_command_conditions_clear_on_later_events() {
        let set = Utc::now();
        let before = set - Duration::seconds(5);
        let after = set + Duration::seconds(5);
        let any = wait(Condition::Claude { terminal: None }, set);
        let in_terminal = wait(
            Condition::Claude {
                terminal: Some("%3".into()),
            },
            set,
        );
        let old = [event(EventKind::ClaudeStop, before, Some("%3"))];
        assert_eq!(check(&any, &BTreeMap::new(), &old, after), None);

        let other_terminal = [event(EventKind::ClaudeStop, after, Some("%4"))];
        assert_eq!(
            check(&any, &BTreeMap::new(), &other_terminal, after).as_deref(),
            Some("Claude finished")
        );
        assert_eq!(
            check(&in_terminal, &BTreeMap::new(), &other_terminal, after),
            None
        );

        let asking = [event(EventKind::ClaudeNotification, after, Some("%3"))];
        assert_eq!(
            check(&in_terminal, &BTreeMap::new(), &asking, after).as_deref(),
            Some("Claude needs input")
        );

        let ended = [event(EventKind::ClaudeEnd, after, Some("%3"))];
        assert_eq!(
            check(&in_terminal, &BTreeMap::new(), &ended, after).as_deref(),
            Some("Claude exited")
        );

        let cmd = wait(
            Condition::Command {
                label: "just test".into(),
            },
            set,
        );
        let started = [event(EventKind::CommandStart, after, None)];
        assert_eq!(check(&cmd, &BTreeMap::new(), &started, after), None);
        let exited = [event(EventKind::CommandExit, after, None)];
        assert_eq!(
            check(&cmd, &BTreeMap::new(), &exited, after).as_deref(),
            Some("just test finished, exit 0")
        );
    }

    #[test]
    fn dates_clear_once_passed_and_parse_from_short_forms() {
        let now = Utc::now();
        let until = wait(
            Condition::Until {
                at: now + Duration::hours(1),
            },
            now,
        );
        assert_eq!(check(&until, &BTreeMap::new(), &[], now), None);
        assert!(check(&until, &BTreeMap::new(), &[], now + Duration::hours(2)).is_some());

        assert_eq!(parse_when("30m", now), Some(now + Duration::minutes(30)));
        assert_eq!(parse_when("2h", now), Some(now + Duration::hours(2)));
        assert_eq!(parse_when("3d", now), Some(now + Duration::days(3)));
        let thu = parse_when("thu", now).unwrap();
        assert!(thu > now && thu <= now + Duration::days(7));
        assert!(parse_when("2026-11-20", now).is_some());
        assert_eq!(parse_when("soon", now), None);
    }

    #[test]
    fn a_weekday_is_its_next_nine_oclock_still_ahead() {
        use chrono::{Local, NaiveDate, TimeZone};
        let thursday = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        let local = |date: NaiveDate, hour: u32| {
            Local
                .from_local_datetime(&date.and_hms_opt(hour, 0, 0).unwrap())
                .earliest()
                .unwrap()
                .with_timezone(&Utc)
        };
        let next_thursday = thursday + Duration::days(7);
        assert_eq!(
            parse_when("thu", local(thursday, 8)),
            Some(local(thursday, 9))
        );
        assert_eq!(
            parse_when("thu", local(thursday, 10)),
            Some(local(next_thursday, 9))
        );
        assert_eq!(
            parse_when("fri", local(thursday, 10)),
            Some(local(thursday + Duration::days(1), 9))
        );
    }

    #[test]
    fn shell_forms_parse_to_conditions() {
        let resolve = |arg: &str| (arg == "!1").then(|| ("mr-x!1".to_string(), "x!1".to_string()));
        let work_item = |arg: &str| (arg == "#5").then(|| ("wi-5".to_string(), "#5".to_string()));
        let words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(
            parse_shell(&words("claude"), resolve),
            Ok(Condition::Claude { terminal: None })
        );
        assert_eq!(
            parse_shell(&words("ci !1"), resolve),
            Ok(Condition::CiDone {
                item: "mr-x!1".into(),
                label: "x!1".into()
            })
        );
        assert!(parse_shell(&words("ci !2"), resolve).is_err());
        for word in ["activity", "review", "approved", "comment"] {
            assert_eq!(
                parse_shell(&words(&format!("{word} !1")), resolve),
                Ok(Condition::Review {
                    item: "mr-x!1".into(),
                    label: "x!1".into(),
                    after: None,
                    status: None,
                }),
                "{word}"
            );
        }
        assert_eq!(
            parse_shell(&words("comment #5"), work_item),
            Ok(Condition::Review {
                item: "wi-5".into(),
                label: "#5".into(),
                after: None,
                status: None,
            })
        );
        assert_eq!(
            parse_shell(&words("answer from jdoe"), resolve),
            Ok(Condition::Manual {
                text: "answer from jdoe".into()
            })
        );
        assert!(parse_shell(&words("until whenever"), resolve).is_err());
        assert_eq!(
            parse_shell(&words("!1"), resolve),
            parse_shell(&words("activity !1"), resolve),
            "an item alone is a wait for activity on it"
        );
        let branch = |_: &str| Some(("branch-/src@x".to_string(), "x".to_string()));
        assert_eq!(
            parse_shell(&words("x"), branch),
            Ok(Condition::Manual { text: "x".into() }),
            "ctx cannot watch a branch"
        );
    }
}
