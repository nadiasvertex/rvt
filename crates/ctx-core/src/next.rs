//! What a project gives you to do: something new since you last saw it, and its next step.

use chrono::{DateTime, Utc};

use crate::plan::{Plan, StepStatus};
use crate::store::Project;
use crate::wait::{Condition, Event, EventKind};

/// Something that happened in a project since you last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// A Claude session waits for you to allow something.
    Permission,
    /// Claude asked a question about the plan.
    Question { text: String, at: DateTime<Utc> },
    /// Claude finished what you asked, with the start of its last message.
    Finished { message: String, at: DateTime<Utc> },
    /// What the project waited on happened.
    Cleared { reason: String, at: DateTime<Utc> },
}

impl News {
    /// What happened, in a few words.
    pub fn headline(&self) -> String {
        match self {
            News::Permission => "Claude needs your permission".into(),
            News::Question { .. } => "Claude asked a question".into(),
            News::Finished { .. } => "Claude finished".into(),
            News::Cleared { reason, .. } => {
                let mut chars = reason.chars();
                let first = chars.next().into_iter().flat_map(char::to_uppercase);
                first.chain(chars).collect()
            }
        }
    }

    pub fn at(&self) -> Option<DateTime<Utc>> {
        match self {
            News::Permission => None,
            News::Question { at, .. } | News::Finished { at, .. } | News::Cleared { at, .. } => {
                Some(*at)
            }
        }
    }
}

/// The news that matters most: Claude asking for something, or else the newest. `seen` is when
/// you last saw the project, and `asking` says whether a Claude session waits on a permission.
///
/// A Claude session that ends is not news, since quitting the app ends every one of them. Nor is
/// the end of a wait on Claude: what Claude did last says it better.
pub fn news(
    project: &Project,
    plan: Option<&Plan>,
    events: &[Event],
    asking: bool,
    seen: Option<DateTime<Utc>>,
) -> Option<News> {
    if asking {
        return Some(News::Permission);
    }
    let unseen = |at: DateTime<Utc>| seen.is_none_or(|s| at > s);
    let question = plan
        .into_iter()
        .flat_map(Plan::open_questions)
        .find_map(|q| {
            let at = q.stamp.as_ref()?.time;
            unseen(at).then(|| News::Question {
                text: q.text.clone(),
                at,
            })
        });
    if question.is_some() {
        return question;
    }
    let finished = events
        .iter()
        .rev()
        .find(|e| e.kind == EventKind::ClaudeStop && !e.detail.trim().is_empty())
        .filter(|e| unseen(e.time))
        .map(|e| News::Finished {
            message: e.detail.clone(),
            at: e.time,
        });
    let cleared = project
        .wait
        .as_ref()
        .filter(|w| !matches!(w.condition, Condition::Claude { .. }))
        .and_then(|w| w.cleared.as_ref())
        .filter(|c| unseen(c.at))
        .map(|c| News::Cleared {
            reason: c.reason.clone(),
            at: c.at,
        });
    finished.into_iter().chain(cleared).max_by_key(News::at)
}

/// Whether the session's last event is Claude asking for your permission.
pub fn asks_permission(events: &[Event], session: &str) -> bool {
    events
        .iter()
        .rev()
        .find(|e| e.session.as_deref() == Some(session))
        .is_some_and(|e| e.kind == EventKind::ClaudeNotification && e.detail.contains("permission"))
}

/// The project's next step: the step of its plan you can take now, or the one you wrote when it
/// has no plan.
pub fn next_step(project: &Project, plan: Option<&Plan>) -> Option<String> {
    let step = match plan {
        Some(plan) => plan
            .current()
            .filter(|s| s.status == StepStatus::Doing || plan.is_ready(s))
            .map(|s| s.title.clone()),
        None => Some(project.written_next()),
    };
    step.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Author, PlanStatus, Position, Stamp};
    use crate::store::{self, testing::TempHome};
    use crate::wait::{Cleared, Condition, Wait};
    use chrono::TimeZone;

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, hour, 0, 0).unwrap()
    }

    fn event(kind: EventKind, hour: u32, detail: &str) -> Event {
        Event {
            time: at(hour),
            kind,
            terminal: None,
            session: Some("s".into()),
            detail: detail.into(),
        }
    }

    fn manual() -> Condition {
        Condition::Manual { text: "Bob".into() }
    }

    fn cleared(hour: u32) -> Option<Wait> {
        let mut wait = Wait::new(manual());
        wait.cleared = Some(Cleared {
            at: at(hour),
            reason: "PR 12 merged".into(),
        });
        Some(wait)
    }

    #[test]
    fn what_happened_before_you_looked_is_not_news() {
        let _home = TempHome::new("next-seen");
        let mut p = store::create("a", None).unwrap();
        p.wait = cleared(10);
        let events = [event(EventKind::ClaudeStop, 9, "Built it.")];
        let found = |seen| news(&p, None, &events, false, seen).map(|n| n.headline());
        assert_eq!(found(Some(at(11))), None);
        assert_eq!(found(Some(at(10))), None);
        assert_eq!(found(Some(at(9))).as_deref(), Some("PR 12 merged"));
        assert_eq!(found(None).as_deref(), Some("PR 12 merged"));
    }

    #[test]
    fn the_newest_news_wins_unless_claude_asks_for_something() {
        let _home = TempHome::new("next-newest");
        let mut p = store::create("a", None).unwrap();
        p.wait = cleared(10);
        let events = [event(EventKind::ClaudeStop, 12, "Built it.")];
        let finished = News::Finished {
            message: "Built it.".into(),
            at: at(12),
        };
        assert_eq!(news(&p, None, &events, false, None), Some(finished));

        let mut plan = Plan::new("Ship", PlanStatus::Active);
        let stamp = Stamp {
            time: at(11),
            author: Author::Claude { session: None },
        };
        plan.ask("Which one?", &stamp).unwrap();
        let asked = news(&p, Some(&plan), &events, false, None).unwrap();
        assert_eq!(asked.headline(), "Claude asked a question");
        let seen = news(&p, Some(&plan), &events, false, Some(at(11))).unwrap();
        assert_eq!(seen.headline(), "Claude finished");
        assert_eq!(
            news(&p, Some(&plan), &events, true, Some(at(23))),
            Some(News::Permission)
        );
    }

    #[test]
    fn a_session_that_ends_or_says_nothing_is_not_news() {
        let _home = TempHome::new("next-quiet");
        let p = store::create("a", None).unwrap();
        let events = [
            event(EventKind::ClaudeStop, 9, ""),
            event(
                EventKind::ClaudeNotification,
                10,
                "Claude is waiting for your input",
            ),
            event(EventKind::ClaudeEnd, 11, ""),
        ];
        assert_eq!(news(&p, None, &events, false, None), None);
    }

    #[test]
    fn a_wait_on_claude_that_ends_leaves_what_claude_did_as_the_news() {
        let _home = TempHome::new("next-claude-wait");
        let mut p = store::create("a", None).unwrap();
        p.wait = cleared(10);
        p.wait.as_mut().unwrap().condition = Condition::Claude {
            terminal: Some("gui:1".into()),
        };
        assert_eq!(news(&p, None, &[], false, None), None);
        let events = [event(EventKind::ClaudeStop, 9, "Built it.")];
        let found = news(&p, None, &events, false, None).unwrap();
        assert_eq!(found.headline(), "Claude finished");
    }

    #[test]
    fn a_headline_starts_with_a_capital() {
        let news = News::Cleared {
            reason: "date reached".into(),
            at: at(1),
        };
        assert_eq!(news.headline(), "Date reached");
    }

    #[test]
    fn only_the_last_event_of_a_session_says_whether_it_asks() {
        let ask = event(
            EventKind::ClaudeNotification,
            9,
            "Claude needs your permission",
        );
        let idle = event(
            EventKind::ClaudeNotification,
            10,
            "Claude is waiting for your input",
        );
        assert!(asks_permission(std::slice::from_ref(&ask), "s"));
        assert!(!asks_permission(std::slice::from_ref(&ask), "other"));
        assert!(!asks_permission(&[ask, idle], "s"));
    }

    #[test]
    fn the_next_step_is_the_plans_unless_there_is_no_plan() {
        let _home = TempHome::new("next-step");
        let mut p = store::create("a", None).unwrap();
        assert_eq!(next_step(&p, None), None);
        p.next = " call Bob \n".into();
        assert_eq!(next_step(&p, None).as_deref(), Some("call Bob"));

        let mut plan = Plan::new("Ship", PlanStatus::Active);
        plan.add("Build", "", Position::Last).unwrap();
        assert_eq!(next_step(&p, Some(&plan)).as_deref(), Some("Build"));
        let s1 = plan.find_step("s1").unwrap();
        plan.start(&s1).unwrap();
        assert_eq!(next_step(&p, Some(&plan)).as_deref(), Some("Build"));
        plan.block(&s1, manual()).unwrap();
        assert_eq!(next_step(&p, Some(&plan)), None);
    }
}
