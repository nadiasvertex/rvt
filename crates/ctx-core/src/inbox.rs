//! Your open PRs, MRs, Bugs and PBIs, found on the servers, so that those in no project can be
//! filed from the home screen.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use chrono::{DateTime, Utc};
use forge::{ado, forgejo, github, gitlab};
use serde::{Deserialize, Serialize};

use crate::cache;
use crate::config::Config;
use crate::item::{ItemRef, ItemState};
use crate::refresh;
use crate::store::{self, Project};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Inbox {
    #[serde(default)]
    pub updated: Option<DateTime<Utc>>,
    #[serde(default)]
    pub items: Vec<ItemRef>,
    /// One line per query that failed in the last run.
    #[serde(default)]
    pub errors: Vec<String>,
}

pub fn path() -> PathBuf {
    store::home().join("inbox.json")
}

pub fn load() -> Inbox {
    fs::read(path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(inbox: &Inbox) -> Result<()> {
    store::write_atomic(&path(), &serde_json::to_vec(inbox)?)
}

/// One query for your open items on one forge.
type Query<'a> = (
    String,
    Box<dyn Fn() -> Result<Vec<ItemRef>> + Send + Sync + 'a>,
);

/// Whether an item came from the query with the given label, to keep it when that query fails.
type Kind = fn(&ItemRef, &str) -> bool;

/// The queries for your open items on every configured forge.
fn queries(cfg: &Config) -> Vec<(Query<'_>, Kind)> {
    let mut queries: Vec<(Query<'_>, Kind)> = Vec::new();
    if let Some(ado) = &cfg.ado {
        queries.push((
            (
                "ADO PRs".into(),
                Box::new(move || {
                    Ok(ado::my_prs(ado)?
                        .into_iter()
                        .map(|id| ItemRef::AdoPr { id })
                        .collect())
                }),
            ),
            |i, _| matches!(i, ItemRef::AdoPr { .. }),
        ));
        queries.push((
            (
                "ADO work items".into(),
                Box::new(move || {
                    Ok(ado::my_work_items(ado)?
                        .into_iter()
                        .map(|id| ItemRef::WorkItem { id })
                        .collect())
                }),
            ),
            |i, _| matches!(i, ItemRef::WorkItem { .. }),
        ));
    }
    if let Some(gl) = &cfg.gitlab {
        queries.push((
            (
                "GitLab MRs".into(),
                Box::new(move || {
                    Ok(gitlab::my_mrs(gl)?
                        .iter()
                        .map(|mr| ItemRef::GitlabMr {
                            project: gitlab::project_path(mr),
                            iid: mr.iid,
                        })
                        .collect())
                }),
            ),
            |i, _| matches!(i, ItemRef::GitlabMr { .. }),
        ));
    }
    if let Some(gh) = &cfg.github {
        queries.push((
            (
                "GitHub PRs".into(),
                Box::new(move || {
                    Ok(github::my_prs(gh)?
                        .into_iter()
                        .map(|(repo, number)| ItemRef::GithubPr { repo, number })
                        .collect())
                }),
            ),
            |i, _| matches!(i, ItemRef::GithubPr { .. }),
        ));
    }
    for fj in &cfg.forgejo {
        queries.push((
            (
                format!("{} PRs", fj.name),
                Box::new(move || {
                    Ok(forgejo::my_prs(fj)?
                        .into_iter()
                        .map(|(repo, number)| ItemRef::ForgejoPr {
                            instance: fj.name.clone(),
                            repo,
                            number,
                        })
                        .collect())
                }),
            ),
            |i, label| {
                matches!(i, ItemRef::ForgejoPr { instance, .. } if label == format!("{instance} PRs"))
            },
        ));
    }
    queries
}

/// Runs the queries for your open items, one per forge and kind. When one fails, the error is
/// kept along with what that query found in `previous`, and the other queries still count.
pub fn discover(cfg: &Config, previous: &Inbox) -> Inbox {
    let queries = queries(cfg);
    let results: Vec<Result<Vec<ItemRef>>> = std::thread::scope(|s| {
        let handles: Vec<_> = queries.iter().map(|((_, run), _)| s.spawn(run)).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| panicked()))
            .collect()
    });
    let mut inbox = Inbox {
        updated: Some(Utc::now()),
        ..Inbox::default()
    };
    for (((label, _), kind), found) in queries.iter().zip(results) {
        match found {
            Ok(items) => inbox.items.extend(items),
            Err(e) => {
                inbox.errors.push(format!("{label}: {e:#}"));
                inbox
                    .items
                    .extend(previous.items.iter().filter(|i| kind(i, label)).cloned());
            }
        }
    }
    inbox
}

fn panicked<T>() -> Result<T> {
    Err(anyhow::anyhow!("the query panicked"))
}

/// Finds your items, saves them, and fetches the states of the unfiled ones older than
/// `max_age_secs`.
pub fn refresh(cfg: &Config, max_age_secs: i64) {
    let inbox = discover(cfg, &load());
    let _ = save(&inbox);
    let held = held(&store::list());
    let wanted: Vec<ItemRef> = inbox
        .items
        .into_iter()
        .filter(|i| !held.contains(&i.key()))
        .collect();
    let stale = refresh::stale(wanted, &cache::load(), max_age_secs);
    if !stale.is_empty() {
        refresh::fetch(cfg, &stale, &|_| {});
    }
}

fn held(projects: &[Project]) -> HashSet<String> {
    projects
        .iter()
        .flat_map(|p| p.refs().map(ItemRef::key))
        .collect()
}

/// Your items that no project holds and that are still open, PRs and MRs before work items.
pub fn unfiled(
    inbox: &Inbox,
    projects: &[Project],
    states: &BTreeMap<String, ItemState>,
) -> Vec<ItemRef> {
    let held = held(projects);
    let mut items: Vec<ItemRef> = inbox
        .items
        .iter()
        .filter(|i| !held.contains(&i.key()))
        .filter(|i| states.get(&i.key()).is_none_or(|s| s.open))
        .cloned()
        .collect();
    items.sort_by_key(|i| match i {
        ItemRef::AdoPr { .. } => 0,
        ItemRef::GitlabMr { .. } => 1,
        ItemRef::GithubPr { .. } => 2,
        ItemRef::ForgejoPr { .. } => 3,
        _ => 4,
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Entry, State};

    fn state(open: bool) -> ItemState {
        serde_json::from_value(serde_json::json!({
            "title": "t", "status": "s", "open": open, "fetched": Utc::now()
        }))
        .unwrap()
    }

    #[test]
    fn each_forgejo_query_keeps_only_its_own_instances_items_on_failure() {
        let cfg = crate::config::parse(
            "[github]\n\
             [[forgejo]]\nname = \"A\"\nhost = \"a.example.org\"\n\
             [[forgejo]]\nname = \"B\"\nhost = \"b.example.org\"\n",
        )
        .unwrap();
        let queries = queries(&cfg);
        let labels: Vec<_> = queries
            .iter()
            .map(|((label, _), _)| label.as_str())
            .collect();
        assert_eq!(labels, ["GitHub PRs", "A PRs", "B PRs"]);
        let on = |instance: &str| ItemRef::ForgejoPr {
            instance: instance.into(),
            repo: "o/r".into(),
            number: 1,
        };
        let gh = ItemRef::GithubPr {
            repo: "o/r".into(),
            number: 1,
        };
        let (_, kind_a) = &queries[1];
        assert!(kind_a(&on("A"), "A PRs"));
        assert!(!kind_a(&on("B"), "A PRs"));
        assert!(!kind_a(&gh, "A PRs"));
        let (_, kind_gh) = &queries[0];
        assert!(kind_gh(&gh, "GitHub PRs"));
        assert!(!kind_gh(&on("A"), "GitHub PRs"));
    }

    #[test]
    fn unfiled_leaves_out_items_in_any_project_and_closed_ones() {
        let wi = |id| ItemRef::WorkItem { id };
        let pr = |id| ItemRef::AdoPr { id };
        let inbox = Inbox {
            updated: None,
            items: vec![wi(1), wi(2), pr(3), pr(4), wi(5)],
            errors: Vec::new(),
        };
        let mut done: Project = toml::from_str(
            "name = 'old'\nstate = 'done'\ncreated = '2026-01-01T00:00:00Z'\nsession = 'old'",
        )
        .unwrap();
        assert_eq!(done.state, State::Done);
        done.items.push(Entry {
            added: Utc::now(),
            item: wi(2),
        });
        let states: BTreeMap<String, ItemState> =
            [(pr(4).key(), state(false)), (wi(5).key(), state(true))].into();
        assert_eq!(
            unfiled(&inbox, &[done], &states),
            [pr(3), wi(1), wi(5)],
            "PRs first; #2 is in a done project; PR 4 is closed"
        );
    }
}
