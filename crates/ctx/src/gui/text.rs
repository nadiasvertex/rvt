//! The words the app shows for projects, items and times.

use chrono::{DateTime, Local, NaiveDate, Utc};
use ctx_core::changes::Change;
use ctx_core::item::{ItemRef, ItemState};
use ctx_core::next::News;
use ctx_core::order::Group;
use ctx_core::store::Project;

use super::snapshot::Snapshot;

/// An item's label and title, such as `PR 12 · Fix the parser`. A title that only repeats the
/// label, as a file's does, is left out, and `bare` stands in for both.
pub fn item_title(item: &ItemRef, title: Option<&str>, bare: String) -> String {
    let label = item.label();
    match title
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != label)
    {
        Some(t) => format!("{label} · {t}"),
        None => bare,
    }
}

/// The kinds of the items, by `ItemRef::kind_label`, with how many of each, in the order each
/// kind first appears.
pub fn item_kinds<'a>(items: impl IntoIterator<Item = &'a ItemRef>) -> Vec<(&'static str, usize)> {
    let mut kinds: Vec<(&'static str, usize)> = Vec::new();
    for item in items {
        let kind = item.kind_label();
        match kinds.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => kinds.push((kind, 1)),
        }
    }
    kinds
}

/// A count of items of one kind, such as `1 PR` or `3 branches`.
pub fn kind_count(kind: &str, n: usize) -> String {
    let plural = match (kind, n) {
        (_, 1) => kind.to_string(),
        ("branch", _) => "branches".to_string(),
        _ => format!("{kind}s"),
    };
    format!("{n} {plural}")
}

/// Where a note came from, in words: `Claude` for a note Claude wrote and `Your note` for one
/// you wrote.
pub fn note_source(source: &str) -> String {
    match source {
        "ai" => "Claude".into(),
        "local" | "" => "Your note".into(),
        "teams" => "Teams".into(),
        "email" => "Email".into(),
        "web" => "Web".into(),
        other => other.to_string(),
    }
}

/// A day and local time, such as `Today 14:05` or `Sat 28 Nov 09:30`.
pub fn day_time(at: DateTime<Utc>) -> String {
    let local = at.with_timezone(&Local);
    day(local.date_naive(), Local::now().date_naive()) + &local.format(" %H:%M").to_string()
}

/// How long ago, such as `just now`, `4m ago`, `3h ago` or `2d ago`.
pub fn ago(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let d = now.signed_duration_since(time);
    if d.num_days() > 0 {
        format!("{}d ago", d.num_days())
    } else if d.num_hours() > 0 {
        format!("{}h ago", d.num_hours())
    } else if d.num_minutes() > 0 {
        format!("{}m ago", d.num_minutes())
    } else {
        "just now".into()
    }
}

/// Text with its lines joined into one paragraph by ` · `, so a clamped preview wraps and ends
/// in an ellipsis rather than being cut off at a line break, and fields such as `Next:` and
/// `Waiting on:` stay apart.
pub fn one_paragraph(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The first sentence of a next step, for a view that shows only what to do. Someone coming back
/// to a project reads one action faster than a paragraph of them.
pub fn first_sentence(text: &str) -> String {
    let text = one_paragraph(&plain(text));
    let end = text
        .match_indices(['.', ';', '·'])
        .find(|(i, mark)| {
            let mut after = text[i + mark.len()..].chars();
            let ends = after.next().is_some_and(char::is_whitespace);
            ends && (*mark != "." || after.next().is_some_and(char::is_uppercase))
        })
        .map_or(text.len(), |(i, _)| i);
    text[..end].trim().trim_end_matches('.').to_string()
}

/// An item's state on one line for a list of items: its status, and who last commented and
/// when, if anyone has.
pub fn item_detail(state: Option<&ItemState>, now: DateTime<Utc>) -> String {
    let Some(s) = state else {
        return "not fetched yet".into();
    };
    match last_comment(s, now) {
        Some(c) => format!("{} · {c}", s.status),
        None => s.status.clone(),
    }
}

/// Who last commented on an item and when, such as `jdoe commented 2d ago`.
pub fn last_comment(state: &ItemState, now: DateTime<Utc>) -> Option<String> {
    state
        .last_comment
        .as_ref()
        .map(|c| format!("{} commented {}", c.author, ago(c.date, now)))
}

pub fn change(c: &Change) -> String {
    format!("{} {}", c.label, c.text)
}

/// What to do in a project, from what is new in it and its next step.
pub fn action(news: Option<&News>, next: Option<&str>) -> String {
    match news {
        Some(News::Permission) => "Answer Claude's request for permission".into(),
        Some(News::Question { text, .. }) => format!("Answer Claude: {}", one_paragraph(text)),
        Some(News::Finished { .. }) => "See what Claude did".into(),
        Some(News::Cleared { .. }) | None => match next {
            Some(next) => first_sentence(next),
            None => "Choose the next step".into(),
        },
    }
}

/// How long something has lasted, such as `4m`, `3h` or `2d`.
pub fn lasted(since: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let said = ago(since, now);
    said.strip_suffix(" ago").unwrap_or("now").to_string()
}

/// `text` cut to `max` characters, the last an ellipsis, when it is longer.
pub fn shortened(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// What the button that goes home says, with how many other projects have something new.
pub fn home_label(new: usize) -> String {
    match new {
        0 => "‹ Home".into(),
        n => format!("‹ Home · {n} new"),
    }
}

/// Where a project stands, on one line.
/// What a project's dot means, for its tooltip.
pub fn dot_tip(group: Group) -> &'static str {
    match group {
        Group::Live => "Live: its terminals are open",
        Group::Ready | Group::Waiting => "Frozen: its terminals stay closed until you thaw it",
        Group::Done => "Done",
    }
}

pub fn status(snapshot: &Snapshot, project: &Project, now: DateTime<Utc>) -> String {
    if let Some(wait) = project.wait.as_ref().filter(|w| w.is_waiting()) {
        return snapshot
            .plans
            .get(&project.slug)
            .and_then(|plan| ctx_core::planning::waiting_line(plan, &wait.condition))
            .unwrap_or_else(|| format!("waiting on {}", wait.condition.describe()));
    }
    if let Some(news) = snapshot.news.get(&project.slug) {
        return news.headline();
    }
    let first_change = snapshot
        .since
        .get(&project.slug)
        .and_then(|s| s.changes.first())
        .map(change);
    match Group::of(project) {
        Group::Live => {
            let claude = snapshot.claude.get(&project.slug);
            if snapshot.claude_busy(&project.slug) {
                "Claude working".into()
            } else if claude.is_some_and(|c| !c.is_empty()) {
                "Claude waiting for you".into()
            } else {
                let open_items = project
                    .items
                    .iter()
                    .filter(|e| snapshot.state(&e.item).is_none_or(|s| s.open))
                    .count();
                first_change.unwrap_or_else(|| match snapshot.plans.get(&project.slug) {
                    Some(plan) => ctx_core::planning::status_line(plan),
                    None => quiet_status(&project.written_next(), open_items),
                })
            }
        }
        _ => first_change.unwrap_or_else(|| match &project.handoff {
            Some(h) => format!("frozen {}", ago(h.time, now)),
            None => "frozen".into(),
        }),
    }
}

/// What a live project with no changes and no Claude session shows: its next step, or how many
/// items are open.
fn quiet_status(next: &str, open_items: usize) -> String {
    match plain(next)
        .lines()
        .next()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        Some(line) => format!("next: {line}"),
        None => match open_items {
            0 => "no open items".into(),
            n => count(n, "open item", "open items"),
        },
    }
}

/// A project's group and status on one line, such as `Ready · date reached`, or the status
/// alone when it already starts with the group, so `waiting on PR 4711` reads `Waiting on PR 4711`
/// rather than `Waiting · waiting on PR 4711`.
pub fn group_status(group: &str, status: &str) -> String {
    if status.to_lowercase().starts_with(&group.to_lowercase()) {
        let mut chars = status.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default()
    } else {
        format!("{group} · {status}")
    }
}

/// Markdown reduced to plain text for a short view: no emphasis markers or list bullets.
pub fn plain(markdown: &str) -> String {
    markdown
        .lines()
        .map(|l| {
            let l = l.trim();
            let l = l
                .strip_prefix("- ")
                .or_else(|| l.strip_prefix("* "))
                .unwrap_or(l);
            l.replace("**", "").replace('`', "")
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Text with each Markdown link, such as `[PR 12](https://…)`, reduced to its words.
pub fn without_links(markdown: &str) -> String {
    let mut out = String::new();
    let mut rest = markdown;
    while let Some((start, middle, end)) = link_at(rest) {
        out.push_str(&rest[..start]);
        out.push_str(&rest[start + 1..middle]);
        rest = &rest[end..];
    }
    out + rest
}

/// Where the first Markdown link starts, where its words end, and where it ends. A link cut
/// short ends with the text.
fn link_at(text: &str) -> Option<(usize, usize, usize)> {
    let middle = text.find("](")?;
    let start = text[..middle].rfind('[')?;
    let end = text[middle..]
        .find(')')
        .map_or(text.len(), |i| middle + i + 1);
    Some((start, middle, end))
}

/// `Today`, `Yesterday`, or a date such as `Mon 23 Nov`.
pub fn day(date: NaiveDate, today: NaiveDate) -> String {
    match (today - date).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => date.format("%a %-d %b").to_string(),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_long_name_is_cut_to_fit_with_an_ellipsis() {
        use super::shortened;
        assert_eq!(shortened("rdo-scale", 12), "rdo-scale");
        assert_eq!(shortened("exactly-12ch", 12), "exactly-12ch");
        assert_eq!(shortened("remove-file-service-node", 12), "remove-file…");
        assert_eq!(shortened("añb cdé fgh ijk", 8), "añb cdé…");
    }

    #[test]
    fn the_home_button_counts_only_what_is_new() {
        use super::home_label;
        assert_eq!(home_label(0), "‹ Home");
        assert_eq!(home_label(2), "‹ Home · 2 new");
    }

    #[test]
    fn a_next_step_is_shown_by_its_first_sentence() {
        use super::first_sentence;
        for (next, shown) in [
            ("close project", "close project"),
            (
                "Get PR 194725 reviewed and merged. When the prd1 stage runs, dry-run it.",
                "Get PR 194725 reviewed and merged",
            ),
            (
                "Deploy build 1.0.838, e.g. to stg, and check it.",
                "Deploy build 1.0.838, e.g. to stg, and check it",
            ),
            ("Rebase the branch; then push it", "Rebase the branch"),
            ("- Fix `parse`\n- Test it", "Fix parse"),
            ("", ""),
        ] {
            assert_eq!(first_sentence(next), shown, "{next}");
        }
    }

    #[test]
    fn item_kinds_count_each_kind_once_in_first_seen_order() {
        use super::{item_kinds, kind_count};
        use ctx_core::item::ItemRef;
        let items = [
            ItemRef::WorkItem { id: 1 },
            ItemRef::AdoPr { id: 2 },
            ItemRef::WorkItem { id: 3 },
            ItemRef::GithubPr {
                repo: "o/r".into(),
                number: 4,
            },
            ItemRef::Branch {
                repo: "/r".into(),
                branch: "b".into(),
            },
        ];
        assert_eq!(
            item_kinds(&items),
            [("work item", 2), ("PR", 2), ("branch", 1)]
        );
        assert_eq!(kind_count("work item", 2), "2 work items");
        assert_eq!(kind_count("branch", 3), "3 branches");
        assert_eq!(kind_count("PR", 1), "1 PR");
    }

    #[test]
    fn a_status_that_starts_with_its_group_is_not_repeated() {
        use super::group_status;
        assert_eq!(
            group_status("Waiting", "waiting on PR 4711"),
            "Waiting on PR 4711"
        );
        assert_eq!(
            group_status("Ready", "date reached"),
            "Ready · date reached"
        );
    }

    use super::*;
    use chrono::TimeZone;

    #[test]
    fn a_quiet_live_project_shows_its_next_step_or_its_open_items() {
        assert_eq!(
            quiet_status("Fix the parser\nthen test", 3),
            "next: Fix the parser"
        );
        assert_eq!(quiet_status("  ", 1), "1 open item");
        assert_eq!(quiet_status("", 4), "4 open items");
        assert_eq!(quiet_status("", 0), "no open items");
    }

    #[test]
    fn an_item_detail_names_the_last_comment_rather_than_the_fetch() {
        let now = Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap();
        let state = |last: serde_json::Value| -> ItemState {
            serde_json::from_value(serde_json::json!({
                "title": "t", "status": "Active", "open": true,
                "fetched": "2026-11-30T11:59:00Z", "last_comment": last,
            }))
            .unwrap()
        };
        assert_eq!(item_detail(None, now), "not fetched yet");
        assert_eq!(
            item_detail(Some(&state(serde_json::Value::Null)), now),
            "Active"
        );
        let commented = state(serde_json::json!({
            "author": "jdoe", "date": "2026-11-28T12:00:00Z", "snippet": "",
        }));
        assert_eq!(
            item_detail(Some(&commented), now),
            "Active · jdoe commented 2d ago"
        );
    }

    #[test]
    fn a_preview_joins_its_lines_into_one_paragraph() {
        assert_eq!(
            one_paragraph("The project is frozen.\n\n  Suggested next: close it.\n"),
            "The project is frozen. · Suggested next: close it."
        );
    }

    #[test]
    fn ages_read_naturally() {
        let now = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        let at = |h, m| Utc.with_ymd_and_hms(2026, 11, 26, h, m, 0).unwrap();
        assert_eq!(ago(at(11, 59), now), "1m ago");
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(at(9, 0), now), "3h ago");
        assert_eq!(
            ago(Utc.with_ymd_and_hms(2026, 11, 24, 12, 0, 0).unwrap(), now),
            "2d ago"
        );
    }

    #[test]
    fn markdown_becomes_plain_lines() {
        assert_eq!(
            plain("**Doing:** a `thing`\n\n- one\n* two"),
            "Doing: a thing\none\ntwo"
        );
    }

    #[test]
    fn days_are_named_relative_to_today() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        assert_eq!(day(today, today), "Today");
        assert_eq!(day(today.pred_opt().unwrap(), today), "Yesterday");
        assert_eq!(
            day(NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(), today),
            "Mon 23 Nov"
        );
    }

    #[test]
    fn the_action_is_what_is_new_or_else_the_next_step() {
        let at = Utc::now();
        let finished = News::Finished {
            message: "Built it.".into(),
            at,
        };
        let cleared = News::Cleared {
            reason: "PR 12 merged".into(),
            at,
        };
        assert_eq!(
            action(Some(&finished), Some("Ship it")),
            "See what Claude did"
        );
        assert_eq!(action(Some(&cleared), Some("**Ship** it")), "Ship it");
        assert_eq!(action(Some(&cleared), None), "Choose the next step");
        assert_eq!(action(None, Some("Ship it")), "Ship it");
    }

    #[test]
    fn a_wait_says_how_long_it_has_lasted() {
        let now = Utc::now();
        assert_eq!(lasted(now - chrono::Duration::days(3), now), "3d");
        assert_eq!(lasted(now, now), "now");
    }

    #[test]
    fn links_are_reduced_to_their_words() {
        let linked = "See [PR 12](https://a/12) and [é](b) [x]";
        assert_eq!(without_links(linked), "See PR 12 and é [x]");
        assert_eq!(without_links("Opened [PR 12](https://a"), "Opened PR 12");
        assert_eq!(without_links("odd ](text"), "odd ](text");
    }
}
