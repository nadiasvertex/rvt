//! Plans on disk: `projects/<project>/plans/<plan>/plan.toml` and a `log.jsonl` of every change
//! beside it. Changes are made under a lock per plan, so two Claude sessions that change different
//! steps of the same plan at once both keep their change.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{Change, Plan, Stamp};
use crate::store;

/// One line of a plan's log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    #[serde(flatten)]
    pub stamp: Stamp,
    #[serde(flatten)]
    pub change: Change,
}

pub fn plans_dir(project: &str) -> PathBuf {
    store::project_dir(project).join("plans")
}

fn plan_dir(project: &str, plan: &str) -> PathBuf {
    plans_dir(project).join(plan)
}

fn plan_path(project: &str, plan: &str) -> PathBuf {
    plan_dir(project, plan).join("plan.toml")
}

fn log_path(project: &str, plan: &str) -> PathBuf {
    plan_dir(project, plan).join("log.jsonl")
}

/// Kept outside `projects/`, so that the store's git history does not carry lock files.
fn lock_path(project: &str, plan: &str) -> PathBuf {
    store::home()
        .join("locks")
        .join(project)
        .join(format!("{plan}.lock"))
}

/// Holds a plan's lock until dropped.
struct Lock {
    _file: File,
}

fn lock(project: &str, plan: &str) -> Result<Lock> {
    let path = lock_path(project, plan);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("could not open {}", path.display()))?;
    file.lock()
        .with_context(|| format!("could not lock {}", path.display()))?;
    Ok(Lock { _file: file })
}

pub fn load(project: &str, plan: &str) -> Result<Plan> {
    let path = plan_path(project, plan);
    let text = fs::read_to_string(&path)
        .with_context(|| format!("project {project} has no plan {plan}"))?;
    let mut loaded: Plan =
        toml::from_str(&text).with_context(|| format!("could not read {}", path.display()))?;
    loaded.slug = plan.to_string();
    Ok(loaded)
}

fn save(project: &str, plan: &Plan) -> Result<()> {
    let text = toml::to_string_pretty(plan)
        .with_context(|| format!("could not write plan {}", plan.slug))?;
    store::write_atomic(&plan_path(project, &plan.slug), text.as_bytes())
}

fn append_log(project: &str, plan: &str, stamp: &Stamp, changes: &[Change]) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let path = log_path(project, plan);
    let mut lines = String::new();
    for change in changes {
        let entry = LogEntry {
            stamp: stamp.clone(),
            change: change.clone(),
        };
        lines.push_str(&serde_json::to_string(&entry)?);
        lines.push('\n');
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(lines.as_bytes()))
        .with_context(|| format!("could not write {}", path.display()))
}

/// The project's plans, in order of their slugs. A plan that cannot be read is reported in the
/// errors rather than dropped.
pub fn list(project: &str) -> (Vec<Plan>, Vec<anyhow::Error>) {
    let mut slugs: Vec<String> = fs::read_dir(plans_dir(project))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("plan.toml").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    slugs.sort();
    let mut plans = Vec::new();
    let mut errors = Vec::new();
    for slug in slugs {
        match load(project, &slug) {
            Ok(plan) => plans.push(plan),
            Err(e) => errors.push(e),
        }
    }
    (plans, errors)
}

/// Stores a new plan in the project under a slug made from its title, and returns it with the
/// slug set.
pub fn create(project: &str, mut plan: Plan, stamp: &Stamp) -> Result<Plan> {
    if !store::project_dir(project).join("project.toml").is_file() {
        bail!("there is no project {project}");
    }
    let base = store::slugify(&plan.title);
    let dir = plans_dir(project);
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let slug = (1..)
        .map(|n| {
            if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|s| fs::create_dir(dir.join(s)).is_ok())
        .context("could not choose a directory for the plan")?;
    plan.slug = slug;
    save(project, &plan)?;
    append_log(project, &plan.slug, stamp, &[Change::Created])?;
    Ok(plan)
}

/// Changes a plan under its lock and logs what the change reports. Nothing is written when the
/// change fails or reports nothing.
pub fn update<T>(
    project: &str,
    plan: &str,
    stamp: &Stamp,
    change: impl FnOnce(&mut Plan) -> Result<(T, Vec<Change>)>,
) -> Result<(Plan, T)> {
    let _lock = lock(project, plan)?;
    let mut current = load(project, plan)?;
    let (value, changes) = change(&mut current)?;
    if !changes.is_empty() {
        save(project, &current)?;
        append_log(project, plan, stamp, &changes)?;
    }
    Ok((current, value))
}

/// The plan's log, oldest first. Lines that cannot be read, such as one cut short by a crash, are
/// skipped.
pub fn log(project: &str, plan: &str) -> Vec<LogEntry> {
    fs::read_to_string(log_path(project, plan))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::plan::{Author, PlanStatus, Position, StepStatus};
    use crate::store::testing::TempHome;
    use crate::wait::Condition;

    fn stamp() -> Stamp {
        Stamp {
            time: Utc::now(),
            author: Author::Claude {
                session: Some("s-1".into()),
            },
        }
    }

    fn sample() -> Plan {
        let mut plan = Plan::new("Give ctx plans", PlanStatus::Active);
        plan.add("Model", "- [ ] round trip", Position::Last)
            .unwrap();
        plan.add("Commands", "", Position::Last).unwrap();
        plan
    }

    #[test]
    fn plans_round_trip_through_toml_with_unique_slugs() {
        let _home = TempHome::new("plan-round-trip");
        store::create("Work", None).unwrap();
        let first = create("work", sample(), &stamp()).unwrap();
        let second = create("work", sample(), &stamp()).unwrap();
        assert_eq!(first.slug, "give-ctx-plans");
        assert_eq!(second.slug, "give-ctx-plans-2");
        let (_, _) = update("work", &first.slug, &stamp(), |p| {
            let s2 = p.find_step("s2")?;
            Ok(((), p.block(&s2, Condition::Manual { text: "CI".into() })?))
        })
        .unwrap();
        let loaded = load("work", &first.slug).unwrap();
        assert!(matches!(loaded.steps[1].status, StepStatus::Blocked { .. }));
        assert_eq!(loaded.steps[0].checks.len(), 1);
        let (plans, errors) = list("work");
        assert_eq!(plans.len(), 2);
        assert!(errors.is_empty());
    }

    #[test]
    fn changes_are_logged_and_failed_changes_write_nothing() {
        let _home = TempHome::new("plan-log");
        store::create("Work", None).unwrap();
        let plan = create("work", sample(), &stamp()).unwrap();
        update("work", &plan.slug, &stamp(), |p| {
            let s1 = p.find_step("model")?;
            let mut changes = p.start(&s1)?;
            changes.extend(p.done(&s1, "Model in place.")?);
            Ok(((), changes))
        })
        .unwrap();
        let failed = update("work", &plan.slug, &stamp(), |p| {
            let s2 = p.find_step("s2")?;
            p.start(&s2)?;
            let s9 = p.find_step("s9")?;
            Ok(((), p.start(&s9)?))
        });
        assert!(failed.is_err());
        let loaded = load("work", &plan.slug).unwrap();
        assert_eq!(loaded.steps[1].status, StepStatus::Todo);
        let kinds: Vec<String> = log("work", &plan.slug)
            .into_iter()
            .map(|e| serde_json::to_value(&e.change).unwrap()["change"].to_string())
            .collect();
        assert_eq!(kinds, ["\"created\"", "\"step-started\"", "\"step-done\""]);
    }

    #[test]
    fn concurrent_changes_to_different_steps_both_stay() {
        let _home = TempHome::new("plan-concurrent");
        store::create("Work", None).unwrap();
        let mut plan = Plan::new("Many", PlanStatus::Active);
        for n in 0..8 {
            plan.add(&format!("step {n}"), "", Position::Last).unwrap();
        }
        let plan = create("work", plan, &stamp()).unwrap();
        std::thread::scope(|scope| {
            for n in 1..=8 {
                let slug = plan.slug.clone();
                scope.spawn(move || {
                    update("work", &slug, &stamp(), |p| {
                        let id = p.find_step(&format!("s{n}"))?;
                        Ok(((), p.note(&id, "worked on it", &stamp())?))
                    })
                    .unwrap();
                });
            }
        });
        let loaded = load("work", &plan.slug).unwrap();
        assert!(loaded.steps.iter().all(|s| s.notes.len() == 1));
    }

    #[test]
    fn a_plan_needs_an_existing_project() {
        let _home = TempHome::new("plan-no-project");
        assert!(create("nowhere", sample(), &stamp()).is_err());
    }
}
