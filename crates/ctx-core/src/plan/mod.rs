//! Plans: a goal and ordered steps that Claude and the user work through, with checks, progress
//! notes, decisions and questions. This module holds the model and the changes to it, which are
//! pure. [`markdown`] reads and writes the Markdown form, and [`storage`] keeps plans on disk.

pub mod markdown;
pub mod storage;

use std::fmt;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::item::ItemRef;
use crate::wait::Condition;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    Draft,
    Active,
    Done,
    Abandoned,
}

impl PlanStatus {
    pub fn label(self) -> &'static str {
        match self {
            PlanStatus::Draft => "draft",
            PlanStatus::Active => "active",
            PlanStatus::Done => "done",
            PlanStatus::Abandoned => "abandoned",
        }
    }

    pub fn is_closed(self) -> bool {
        matches!(self, PlanStatus::Done | PlanStatus::Abandoned)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum StepStatus {
    Todo,
    Doing,
    Done,
    Skipped,
    Blocked {
        on: Condition,
        /// When the step was blocked, which a wait on it counts activity from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<DateTime<Utc>>,
    },
}

impl StepStatus {
    pub fn label(&self) -> &'static str {
        match self {
            StepStatus::Todo => "todo",
            StepStatus::Doing => "doing",
            StepStatus::Done => "done",
            StepStatus::Skipped => "skipped",
            StepStatus::Blocked { .. } => "blocked",
        }
    }

    /// Done or skipped: nothing is left to do on the step.
    pub fn is_finished(&self) -> bool {
        matches!(self, StepStatus::Done | StepStatus::Skipped)
    }
}

/// A step's ID, such as `s3`. IDs are never reused within a plan, so they survive reordering.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StepId(String);

impl StepId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StepId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A question's ID, such as `q2`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionId(String);

impl QuestionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for QuestionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Who made a change: the user, or a Claude session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Author {
    User,
    /// ctx itself, such as when a step's wait is met.
    Ctx,
    Claude {
        #[serde(default)]
        session: Option<String>,
    },
}

impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Author::User => f.write_str("you"),
            Author::Ctx => f.write_str("ctx"),
            Author::Claude { session: None } => f.write_str("Claude"),
            Author::Claude {
                session: Some(session),
            } => write!(f, "Claude {}", session.chars().take(8).collect::<String>()),
        }
    }
}

/// When a change was made and by whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub time: DateTime<Utc>,
    pub author: Author,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    #[serde(flatten)]
    pub stamp: Stamp,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: StepId,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub status: StepStatus,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub items: Vec<ItemRef>,
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Steps that must be finished before this one starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<StepId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub text: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    #[serde(flatten)]
    pub stamp: Stamp,
    /// Whether a Claude session has been given the answer.
    #[serde(default)]
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Answer>,
}

/// How the Markdown form numbers step headings, kept so that export writes them back alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepHeading {
    /// `### Step 1: Title`
    #[default]
    Step,
    /// `### 1. Title`
    Number,
    /// `### Title`
    Plain,
}

/// A `##` section of the plan's Markdown form, in document order. The steps, decisions and
/// questions are kept in the plan; their sections only mark where they go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Section {
    Prose {
        heading: String,
        body: String,
    },
    Steps {
        heading: String,
        #[serde(default)]
        intro: String,
        #[serde(default)]
        numbering: StepHeading,
    },
    Decisions {
        heading: String,
    },
    Questions {
        heading: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(skip)]
    pub slug: String,
    pub title: String,
    pub status: PlanStatus,
    #[serde(default)]
    pub goal: String,
    /// The repository file the plan exports to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<std::path::PathBuf>,
    pub sections: Vec<Section>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub questions: Vec<Question>,
    /// The number of the next step ID.
    #[serde(default = "first_id")]
    pub next_step: u32,
    /// The number of the next question ID.
    #[serde(default = "first_id")]
    pub next_question: u32,
}

fn first_id() -> u32 {
    1
}

/// What a change did, as recorded in a plan's log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "kebab-case")]
pub enum Change {
    Created,
    Revised {
        #[serde(default)]
        dropped: Vec<String>,
    },
    Activated,
    StepStarted {
        step: StepId,
    },
    StepNote {
        step: StepId,
        text: String,
    },
    StepChecked {
        step: StepId,
        check: String,
    },
    StepDone {
        step: StepId,
        #[serde(default)]
        message: String,
    },
    StepSkipped {
        step: StepId,
        reason: String,
    },
    StepBlocked {
        step: StepId,
        on: Condition,
    },
    StepUnblocked {
        step: StepId,
    },
    StepAdded {
        step: StepId,
        title: String,
    },
    StepEdited {
        step: StepId,
        before: String,
        after: String,
    },
    StepMoved {
        step: StepId,
    },
    StepLinked {
        step: StepId,
        item: ItemRef,
    },
    StepNeeds {
        step: StepId,
        needs: Vec<StepId>,
    },
    Decided {
        text: String,
    },
    Asked {
        question: QuestionId,
        text: String,
    },
    Answered {
        question: QuestionId,
        text: String,
    },
    AnswersDelivered {
        questions: Vec<QuestionId>,
    },
    FileSet {
        file: std::path::PathBuf,
    },
    Finished,
    Abandoned,
}

/// Where a new or moved step goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Position {
    First,
    Before(StepId),
    After(StepId),
    Last,
}

impl Plan {
    /// An empty plan with only a Steps section.
    pub fn new(title: &str, status: PlanStatus) -> Plan {
        Plan {
            slug: String::new(),
            title: title.trim().to_string(),
            status,
            goal: String::new(),
            file: None,
            sections: vec![Section::Steps {
                heading: "Steps".into(),
                intro: String::new(),
                numbering: StepHeading::Step,
            }],
            steps: Vec::new(),
            decisions: Vec::new(),
            questions: Vec::new(),
            next_step: 1,
            next_question: 1,
        }
    }

    pub(crate) fn new_step_id(&mut self) -> StepId {
        let id = StepId(format!("s{}", self.next_step));
        self.next_step += 1;
        id
    }

    pub(crate) fn new_question_id(&mut self) -> QuestionId {
        let id = QuestionId(format!("q{}", self.next_question));
        self.next_question += 1;
        id
    }

    /// The step a query names: its ID, or else a unique start of its title, or else a unique
    /// start of a word in its title, case ignored.
    pub fn find_step(&self, query: &str) -> Result<StepId> {
        let q = query.trim();
        if let Some(step) = self.steps.iter().find(|s| s.id.as_str() == q) {
            return Ok(step.id.clone());
        }
        let lower = q.to_lowercase();
        let title_starts = |s: &&Step| s.title.to_lowercase().starts_with(&lower);
        let word_starts = |s: &&Step| {
            s.title
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&lower))
        };
        let mut matches: Vec<&Step> = Vec::new();
        if !lower.is_empty() {
            matches = self.steps.iter().filter(title_starts).collect();
            if matches.is_empty() {
                matches = self.steps.iter().filter(word_starts).collect();
            }
        }
        match matches.as_slice() {
            [one] => Ok(one.id.clone()),
            [] => bail!(
                "no step of plan {} is {query}; ctx plan show lists the steps",
                self.title
            ),
            many => bail!(
                "{query} matches steps {}; name one by its ID",
                many.iter()
                    .map(|s| s.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    pub fn find_question(&self, query: &str) -> Result<QuestionId> {
        let q = query.trim();
        match self.questions.iter().find(|x| x.id.as_str() == q) {
            Some(question) => Ok(question.id.clone()),
            None => bail!("plan {} has no question {query}", self.title),
        }
    }

    pub fn step(&self, id: &StepId) -> Option<&Step> {
        self.steps.iter().find(|s| &s.id == id)
    }

    fn step_mut(&mut self, id: &StepId) -> Result<&mut Step> {
        let title = self.title.clone();
        match self.steps.iter_mut().find(|s| &s.id == id) {
            Some(step) => Ok(step),
            None => bail!("plan {title} has no step {id}"),
        }
    }

    /// The step being worked on: the first one in progress, else the first ready one, else the
    /// first one not finished.
    pub fn current(&self) -> Option<&Step> {
        self.steps
            .iter()
            .find(|s| s.status == StepStatus::Doing)
            .or_else(|| self.steps.iter().find(|s| self.is_ready(s)))
            .or_else(|| self.steps.iter().find(|s| !s.status.is_finished()))
    }

    /// Unfinished steps after the current one: the ready ones first, then the ones that are
    /// blocked or wait on their needs, each in plan order.
    pub fn upcoming(&self) -> impl Iterator<Item = &Step> {
        let current = self.current().map(|s| s.id.clone());
        let (ready, waiting): (Vec<&Step>, Vec<&Step>) = self
            .steps
            .iter()
            .filter(|s| !s.status.is_finished() && Some(&s.id) != current.as_ref())
            .partition(|s| self.is_ready(s));
        ready.into_iter().chain(waiting)
    }

    /// A step that can be worked on now: to do or in progress, with its needs finished.
    pub fn is_ready(&self, step: &Step) -> bool {
        matches!(step.status, StepStatus::Todo | StepStatus::Doing)
            && self.waiting_on(step).is_empty()
    }

    /// The blocked step the plan waits on when no step is ready: the first one in plan order.
    pub fn stalled_on(&self) -> Option<&Step> {
        if self.steps.iter().any(|s| self.is_ready(s)) {
            return None;
        }
        self.steps
            .iter()
            .find(|s| matches!(s.status, StepStatus::Blocked { .. }))
    }

    /// Steps blocked on a condition outside the plan.
    pub fn blocked(&self) -> impl Iterator<Item = (&Step, &Condition, Option<DateTime<Utc>>)> {
        self.steps.iter().filter_map(|s| match &s.status {
            StepStatus::Blocked { on, since } => Some((s, on, *since)),
            _ => None,
        })
    }

    /// The step's needs that are not finished yet. A skipped step counts as finished.
    pub fn waiting_on<'a>(&self, step: &'a Step) -> Vec<&'a StepId> {
        step.needs
            .iter()
            .filter(|need| self.step(need).is_some_and(|s| !s.status.is_finished()))
            .collect()
    }

    /// The step's needs that no other need of it already implies: when s3 needs s1 and s2, and
    /// s2 needs s1, only s2 is left.
    pub fn direct_needs<'a>(&self, step: &'a Step) -> Vec<&'a StepId> {
        step.needs
            .iter()
            .filter(|need| {
                !step
                    .needs
                    .iter()
                    .any(|other| other != *need && self.reaches(other, need))
            })
            .collect()
    }

    /// Steps that need the given one, in plan order.
    pub fn needed_by(&self, id: &StepId) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(move |s| s.needs.contains(id))
    }

    /// Finished steps and all steps.
    pub fn progress(&self) -> (usize, usize) {
        let finished = self.steps.iter().filter(|s| s.status.is_finished()).count();
        (finished, self.steps.len())
    }

    pub fn open_questions(&self) -> impl Iterator<Item = &Question> {
        self.questions.iter().filter(|q| q.answer.is_none())
    }

    fn ensure_open(&self) -> Result<()> {
        if self.status.is_closed() {
            bail!(
                "plan {} is {}; it takes no more changes",
                self.title,
                self.status.label()
            );
        }
        Ok(())
    }

    /// Makes a draft plan active. An active plan stays as it is.
    pub fn activate(&mut self) -> Result<Vec<Change>> {
        self.ensure_open()?;
        if self.status == PlanStatus::Active {
            return Ok(Vec::new());
        }
        self.status = PlanStatus::Active;
        Ok(vec![Change::Activated])
    }

    pub fn start(&mut self, id: &StepId) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        if step.status.is_finished() {
            bail!(
                "step {id} is {}; it cannot be started again",
                step.status.label()
            );
        }
        if step.status == StepStatus::Doing {
            return Ok(Vec::new());
        }
        step.status = StepStatus::Doing;
        let mut changes = vec![Change::StepStarted { step: id.clone() }];
        if self.status == PlanStatus::Draft {
            self.status = PlanStatus::Active;
            changes.insert(0, Change::Activated);
        }
        Ok(changes)
    }

    pub fn note(&mut self, id: &StepId, text: &str, stamp: &Stamp) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let text = non_empty(text, "a note")?;
        self.step_mut(id)?.notes.push(Note {
            stamp: stamp.clone(),
            text: text.clone(),
        });
        Ok(vec![Change::StepNote {
            step: id.clone(),
            text,
        }])
    }

    /// Ticks check `number`, counted from 1 as `ctx plan show` lists them.
    pub fn check(&mut self, id: &StepId, number: usize) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        let count = step.checks.len();
        let Some(check) = number.checked_sub(1).and_then(|i| step.checks.get_mut(i)) else {
            bail!("step {id} has {count} checks; there is no check {number}");
        };
        if check.done {
            return Ok(Vec::new());
        }
        check.done = true;
        Ok(vec![Change::StepChecked {
            step: id.clone(),
            check: check.text.clone(),
        }])
    }

    /// Finishes a step. Finishing the last open step finishes the plan.
    pub fn done(&mut self, id: &StepId, message: &str) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        if step.status == StepStatus::Done {
            return Ok(Vec::new());
        }
        step.status = StepStatus::Done;
        let mut changes = vec![Change::StepDone {
            step: id.clone(),
            message: message.trim().to_string(),
        }];
        changes.extend(self.finish_when_complete());
        Ok(changes)
    }

    pub fn skip(&mut self, id: &StepId, reason: &str) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let reason = non_empty(reason, "a reason to skip the step")?;
        let step = self.step_mut(id)?;
        if step.status.is_finished() {
            bail!("step {id} is already {}", step.status.label());
        }
        step.status = StepStatus::Skipped;
        let mut changes = vec![Change::StepSkipped {
            step: id.clone(),
            reason,
        }];
        changes.extend(self.finish_when_complete());
        Ok(changes)
    }

    fn finish_when_complete(&mut self) -> Option<Change> {
        let all_finished = self.steps.iter().all(|s| s.status.is_finished());
        (all_finished && !self.status.is_closed()).then(|| {
            self.status = PlanStatus::Done;
            Change::Finished
        })
    }

    pub fn block(&mut self, id: &StepId, on: Condition) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        if step.status.is_finished() {
            bail!("step {id} is {}; it cannot be blocked", step.status.label());
        }
        step.status = StepStatus::Blocked {
            on: on.clone(),
            since: Some(Utc::now()),
        };
        Ok(vec![Change::StepBlocked {
            step: id.clone(),
            on,
        }])
    }

    /// Puts a blocked step back to do. A step that is not blocked stays as it is.
    pub fn unblock(&mut self, id: &StepId) -> Result<Vec<Change>> {
        let step = self.step_mut(id)?;
        if !matches!(step.status, StepStatus::Blocked { .. }) {
            return Ok(Vec::new());
        }
        step.status = StepStatus::Todo;
        Ok(vec![Change::StepUnblocked { step: id.clone() }])
    }

    pub fn add(&mut self, title: &str, body: &str, at: Position) -> Result<(StepId, Vec<Change>)> {
        self.ensure_open()?;
        let title = non_empty(title, "a step title")?;
        let index = self.index_for(&at)?;
        let id = self.new_step_id();
        let (body, checks) = markdown::split_checks(body);
        self.steps.insert(
            index,
            Step {
                id: id.clone(),
                title: title.clone(),
                body,
                status: StepStatus::Todo,
                checks,
                items: Vec::new(),
                notes: Vec::new(),
                needs: Vec::new(),
            },
        );
        if self.status == PlanStatus::Done {
            self.status = PlanStatus::Active;
        }
        Ok((id.clone(), vec![Change::StepAdded { step: id, title }]))
    }

    /// Adds a step to do next: after the step in progress, or else before the current step.
    pub fn add_next(&mut self, title: &str, body: &str) -> Result<(StepId, Vec<Change>)> {
        let at = match self.steps.iter().find(|s| s.status == StepStatus::Doing) {
            Some(doing) => Position::After(doing.id.clone()),
            None => match self.current() {
                Some(current) => Position::Before(current.id.clone()),
                None => Position::Last,
            },
        };
        self.add(title, body, at)
    }

    fn index_for(&self, at: &Position) -> Result<usize> {
        Ok(match at {
            Position::First => 0,
            Position::Last => self.steps.len(),
            Position::Before(other) => match self.steps.iter().position(|s| &s.id == other) {
                Some(i) => i,
                None => bail!("plan {} has no step {other}", self.title),
            },
            Position::After(other) => match self.steps.iter().position(|s| &s.id == other) {
                Some(i) => i + 1,
                None => bail!("plan {} has no step {other}", self.title),
            },
        })
    }

    /// Replaces a step's body. `- [ ]` lines in it become the step's checks, and a check whose
    /// text stays the same keeps its tick.
    pub fn edit(&mut self, id: &StepId, body: &str) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        let before = markdown::join_checks(&step.body, &step.checks);
        let (new_body, mut checks) = markdown::split_checks(body);
        for check in &mut checks {
            check.done |= step.checks.iter().any(|c| c.done && c.text == check.text);
        }
        step.body = new_body;
        step.checks = checks;
        let after = markdown::join_checks(&step.body, &step.checks);
        if before == after {
            return Ok(Vec::new());
        }
        Ok(vec![Change::StepEdited {
            step: id.clone(),
            before,
            after,
        }])
    }

    pub fn rename(&mut self, id: &StepId, title: &str) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let title = non_empty(title, "a step title")?;
        let step = self.step_mut(id)?;
        if step.title == title {
            return Ok(Vec::new());
        }
        let before = std::mem::replace(&mut step.title, title.clone());
        Ok(vec![Change::StepEdited {
            step: id.clone(),
            before,
            after: title,
        }])
    }

    pub fn move_to(&mut self, id: &StepId, at: Position) -> Result<Vec<Change>> {
        self.ensure_open()?;
        if at == Position::After(id.clone()) {
            return Ok(Vec::new());
        }
        let from = match self.steps.iter().position(|s| &s.id == id) {
            Some(i) => i,
            None => bail!("plan {} has no step {id}", self.title),
        };
        let step = self.steps.remove(from);
        let index = match self.index_for(&at) {
            Ok(i) => i,
            Err(e) => {
                self.steps.insert(from, step);
                return Err(e);
            }
        };
        self.steps.insert(index, step);
        Ok(vec![Change::StepMoved { step: id.clone() }])
    }

    /// Replaces the steps a step needs. A missing step, the step itself and a need that would
    /// make a cycle are refused.
    pub fn set_needs(&mut self, id: &StepId, needs: Vec<StepId>) -> Result<Vec<Change>> {
        self.ensure_open()?;
        if self.step(id).is_none() {
            bail!("plan {} has no step {id}", self.title);
        }
        let mut unique: Vec<StepId> = Vec::new();
        for need in needs {
            if &need == id {
                bail!("step {id} cannot need itself");
            }
            if self.step(&need).is_none() {
                bail!("plan {} has no step {need}", self.title);
            }
            if self.reaches(&need, id) {
                bail!("step {need} already needs {id}, so {id} cannot need {need}");
            }
            if !unique.contains(&need) {
                unique.push(need);
            }
        }
        let step = self.step_mut(id)?;
        if step.needs == unique {
            return Ok(Vec::new());
        }
        step.needs = unique.clone();
        Ok(vec![Change::StepNeeds {
            step: id.clone(),
            needs: unique,
        }])
    }

    /// Adds a need read from a plan's text, leaving out one that is missing, the step itself or
    /// would make a cycle.
    pub(crate) fn add_need(&mut self, id: &StepId, need: StepId) {
        if &need == id || self.step(&need).is_none() || self.reaches(&need, id) {
            return;
        }
        if let Ok(step) = self.step_mut(id)
            && !step.needs.contains(&need)
        {
            step.needs.push(need);
        }
    }

    /// Whether `from` needs `to`, directly or through other steps.
    fn reaches(&self, from: &StepId, to: &StepId) -> bool {
        let mut seen: Vec<&StepId> = Vec::new();
        let mut pending = vec![from];
        while let Some(at) = pending.pop() {
            if at == to {
                return true;
            }
            if seen.contains(&at) {
                continue;
            }
            seen.push(at);
            if let Some(step) = self.step(at) {
                pending.extend(step.needs.iter());
            }
        }
        false
    }

    pub fn link(&mut self, id: &StepId, item: ItemRef) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let step = self.step_mut(id)?;
        if step.items.iter().any(|i| i.key() == item.key()) {
            return Ok(Vec::new());
        }
        step.items.push(item.clone());
        Ok(vec![Change::StepLinked {
            step: id.clone(),
            item,
        }])
    }

    pub fn decide(&mut self, text: &str, reason: &str, stamp: &Stamp) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let text = non_empty(text, "the decision")?;
        self.decisions.push(Decision {
            text: text.clone(),
            reason: reason.trim().to_string(),
            stamp: Some(stamp.clone()),
        });
        Ok(vec![Change::Decided { text }])
    }

    pub fn ask(&mut self, text: &str, stamp: &Stamp) -> Result<(QuestionId, Vec<Change>)> {
        self.ensure_open()?;
        let text = non_empty(text, "the question")?;
        let id = self.new_question_id();
        self.questions.push(Question {
            id: id.clone(),
            text: text.clone(),
            stamp: Some(stamp.clone()),
            answer: None,
        });
        Ok((id.clone(), vec![Change::Asked { question: id, text }]))
    }

    pub fn answer(&mut self, id: &QuestionId, text: &str, stamp: &Stamp) -> Result<Vec<Change>> {
        let text = non_empty(text, "the answer")?;
        let title = self.title.clone();
        let Some(question) = self.questions.iter_mut().find(|q| &q.id == id) else {
            bail!("plan {title} has no question {id}");
        };
        question.answer = Some(Answer {
            text: text.clone(),
            stamp: stamp.clone(),
            delivered: false,
        });
        Ok(vec![Change::Answered {
            question: id.clone(),
            text,
        }])
    }

    /// Answers not yet given to a Claude session, marking them as given.
    pub fn deliver_answers(&mut self) -> (Vec<Question>, Vec<Change>) {
        let mut delivered = Vec::new();
        for question in &mut self.questions {
            if let Some(answer) = question.answer.as_mut().filter(|a| !a.delivered) {
                answer.delivered = true;
                delivered.push(question.clone());
            }
        }
        let changes = if delivered.is_empty() {
            Vec::new()
        } else {
            vec![Change::AnswersDelivered {
                questions: delivered.iter().map(|q| q.id.clone()).collect(),
            }]
        };
        (delivered, changes)
    }

    /// Sets the file the plan exports to. A closed plan takes it too, so it can still be written.
    pub fn set_file(&mut self, file: std::path::PathBuf) -> Vec<Change> {
        if self.file.as_ref() == Some(&file) {
            return Vec::new();
        }
        self.file = Some(file.clone());
        vec![Change::FileSet { file }]
    }

    pub fn finish(&mut self) -> Result<Vec<Change>> {
        self.ensure_open()?;
        self.status = PlanStatus::Done;
        Ok(vec![Change::Finished])
    }

    pub fn abandon(&mut self) -> Result<Vec<Change>> {
        self.ensure_open()?;
        self.status = PlanStatus::Abandoned;
        Ok(vec![Change::Abandoned])
    }

    /// Takes the text of a newer version of the plan, such as one approved again in plan mode
    /// or imported again from its file. Steps are matched by title, case ignored: a matching step
    /// keeps its ID, status, ticks, items and notes, and takes the new body. Unmatched new steps
    /// are added to do. Steps the newer version lacks are dropped, and their titles reported.
    /// Decisions and questions the newer text adds are appended.
    pub fn revise(&mut self, newer: Plan) -> Result<Vec<Change>> {
        self.ensure_open()?;
        let mut old: Vec<Step> = std::mem::take(&mut self.steps);
        let mut steps = Vec::with_capacity(newer.steps.len());
        let text_has_needs = newer.steps.iter().any(|s| !s.needs.is_empty());
        let mut text_needs: Vec<(StepId, Vec<StepId>)> = Vec::new();
        let mut renamed: Vec<(StepId, StepId)> = Vec::new();
        for incoming in newer.steps {
            let incoming_id = incoming.id.clone();
            let incoming_needs = incoming.needs.clone();
            let key = incoming.title.trim().to_lowercase();
            let matched = old
                .iter()
                .position(|s| s.title.trim().to_lowercase() == key)
                .map(|i| old.remove(i));
            steps.push(match matched {
                Some(mut kept) => {
                    let checks = incoming
                        .checks
                        .into_iter()
                        .map(|mut c| {
                            c.done |= kept.checks.iter().any(|k| k.done && k.text == c.text);
                            c
                        })
                        .collect();
                    if incoming.status.is_finished() && !kept.status.is_finished() {
                        kept.status = incoming.status;
                    }
                    kept.title = incoming.title;
                    kept.body = incoming.body;
                    kept.checks = checks;
                    kept
                }
                None => Step {
                    id: self.new_step_id(),
                    needs: Vec::new(),
                    ..incoming
                },
            });
            let id = steps
                .last()
                .map(|s| s.id.clone())
                .unwrap_or(incoming_id.clone());
            renamed.push((incoming_id, id.clone()));
            text_needs.push((id, incoming_needs));
        }
        self.steps = steps;
        if text_has_needs {
            for step in &mut self.steps {
                step.needs.clear();
            }
            for (id, needs) in text_needs {
                let mapped = needs.iter().filter_map(|need| {
                    renamed
                        .iter()
                        .find(|(from, _)| from == need)
                        .map(|(_, to)| to.clone())
                });
                for need in mapped.collect::<Vec<_>>() {
                    self.add_need(&id, need);
                }
            }
        } else {
            let ids: Vec<StepId> = self.steps.iter().map(|s| s.id.clone()).collect();
            for step in &mut self.steps {
                step.needs.retain(|need| ids.contains(need));
            }
        }
        self.title = newer.title;
        self.goal = newer.goal;
        self.sections = newer.sections;
        for decision in newer.decisions {
            if !self.decisions.iter().any(|d| d.text == decision.text) {
                self.decisions.push(decision);
            }
        }
        for question in newer.questions {
            if !self.questions.iter().any(|q| q.text == question.text) {
                let id = self.new_question_id();
                self.questions.push(Question { id, ..question });
            }
        }
        let mut changes = vec![Change::Revised {
            dropped: old.into_iter().map(|s| s.title).collect(),
        }];
        if !self.steps.is_empty() {
            changes.extend(self.finish_when_complete());
        }
        Ok(changes)
    }
}

fn non_empty(text: &str, what: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        bail!("{what} is empty");
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> Stamp {
        Stamp {
            time: DateTime::parse_from_rfc3339("2026-12-03T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            author: Author::Claude {
                session: Some("abc".into()),
            },
        }
    }

    fn plan(titles: &[&str]) -> Plan {
        let mut plan = Plan::new("Plan", PlanStatus::Active);
        for title in titles {
            plan.add(title, "", Position::Last).unwrap();
        }
        plan
    }

    fn ids(plan: &Plan) -> Vec<&str> {
        plan.steps.iter().map(|s| s.id.as_str()).collect()
    }

    fn id(text: &str) -> StepId {
        StepId(text.into())
    }

    #[test]
    fn steps_are_found_by_id_or_unique_title_prefix() {
        let plan = plan(&["Model the plan", "Move steps", "Hooks"]);
        assert_eq!(plan.find_step("s3").unwrap(), id("s3"));
        assert_eq!(plan.find_step("hoo").unwrap(), id("s3"));
        assert_eq!(plan.find_step("plan").unwrap(), id("s1"));
        assert_eq!(plan.find_step("steps").unwrap(), id("s2"));
        let ambiguous = plan.find_step("m").unwrap_err().to_string();
        assert!(ambiguous.contains("s1, s2"), "{ambiguous}");
        assert!(plan.find_step("nothing").is_err());
        assert!(plan.find_step("").is_err());
    }

    #[test]
    fn ids_survive_reordering_and_are_never_reused() {
        let mut plan = plan(&["a", "b", "c"]);
        plan.move_to(&id("s3"), Position::First).unwrap();
        plan.move_to(&id("s1"), Position::After(id("s2"))).unwrap();
        assert_eq!(ids(&plan), ["s3", "s2", "s1"]);
        plan.steps.retain(|s| s.id != id("s2"));
        let (added, _) = plan.add("d", "", Position::Last).unwrap();
        assert_eq!(added, id("s4"));
    }

    #[test]
    fn moving_after_a_missing_step_leaves_the_order_alone() {
        let mut plan = plan(&["a", "b"]);
        assert!(plan.move_to(&id("s1"), Position::After(id("s9"))).is_err());
        assert_eq!(ids(&plan), ["s1", "s2"]);
    }

    #[test]
    fn the_current_step_is_the_one_in_progress_or_the_first_unfinished() {
        let mut plan = plan(&["a", "b", "c"]);
        assert_eq!(plan.current().unwrap().id, id("s1"));
        plan.start(&id("s2")).unwrap();
        assert_eq!(plan.current().unwrap().id, id("s2"));
        let upcoming: Vec<&str> = plan.upcoming().map(|s| s.id.as_str()).collect();
        assert_eq!(upcoming, ["s1", "s3"]);
    }

    #[test]
    fn finishing_the_last_open_step_finishes_the_plan() {
        let mut plan = plan(&["a", "b"]);
        plan.done(&id("s1"), "").unwrap();
        assert_eq!(plan.status, PlanStatus::Active);
        let changes = plan.skip(&id("s2"), "not needed").unwrap();
        assert_eq!(plan.status, PlanStatus::Done);
        assert_eq!(changes.last(), Some(&Change::Finished));
        assert!(
            plan.start(&id("s1")).is_err(),
            "a done plan takes no changes"
        );
    }

    #[test]
    fn starting_a_step_activates_a_draft() {
        let mut plan = Plan::new("Draft", PlanStatus::Draft);
        plan.add("a", "", Position::Last).unwrap();
        let changes = plan.start(&id("s1")).unwrap();
        assert_eq!(plan.status, PlanStatus::Active);
        assert_eq!(changes[0], Change::Activated);
    }

    #[test]
    fn checks_are_numbered_from_one() {
        let mut plan = Plan::new("Plan", PlanStatus::Active);
        plan.add(
            "a",
            "Body.\n\n- [ ] builds\n- [ ] tests pass",
            Position::Last,
        )
        .unwrap();
        assert!(plan.check(&id("s1"), 0).is_err());
        assert!(plan.check(&id("s1"), 3).is_err());
        plan.check(&id("s1"), 2).unwrap();
        let checks = &plan.steps[0].checks;
        assert_eq!((checks[0].done, checks[1].done), (false, true));
        assert_eq!(plan.steps[0].body, "Body.");
    }

    #[test]
    fn editing_a_body_keeps_ticks_on_unchanged_checks() {
        let mut plan = Plan::new("Plan", PlanStatus::Active);
        plan.add("a", "- [ ] builds\n- [ ] tests pass", Position::Last)
            .unwrap();
        plan.check(&id("s1"), 1).unwrap();
        let changes = plan
            .edit(&id("s1"), "New body.\n\n- [ ] builds\n- [ ] lints")
            .unwrap();
        let checks = &plan.steps[0].checks;
        assert!(checks[0].done && !checks[1].done);
        let Change::StepEdited { before, after, .. } = &changes[0] else {
            panic!("{changes:?}");
        };
        assert!(before.contains("- [x] builds") && after.starts_with("New body."));
    }

    #[test]
    fn blocking_and_unblocking_a_step() {
        let mut plan = plan(&["a"]);
        let on = Condition::Manual {
            text: "answer from the reviewer".into(),
        };
        plan.block(&id("s1"), on.clone()).unwrap();
        assert!(
            matches!(&plan.steps[0].status, StepStatus::Blocked { on: o, since: Some(_) } if *o == on)
        );
        plan.unblock(&id("s1")).unwrap();
        assert_eq!(plan.steps[0].status, StepStatus::Todo);
        plan.done(&id("s1"), "").unwrap();
        assert!(plan.unblock(&id("s1")).unwrap().is_empty());
    }

    #[test]
    fn answers_are_delivered_once() {
        let mut plan = plan(&["a"]);
        let (q, _) = plan.ask("Keep the tmux fallback?", &stamp()).unwrap();
        assert_eq!(plan.open_questions().count(), 1);
        plan.answer(&q, "No.", &stamp()).unwrap();
        assert_eq!(plan.open_questions().count(), 0);
        assert_eq!(plan.deliver_answers().0.len(), 1);
        let (none, changes) = plan.deliver_answers();
        assert!(none.is_empty() && changes.is_empty());
    }

    #[test]
    fn revising_keeps_progress_of_steps_whose_titles_match() {
        let mut plan = plan(&["Model", "Commands", "Hooks"]);
        plan.done(&id("s1"), "").unwrap();
        plan.note(&id("s2"), "half done", &stamp()).unwrap();
        plan.start(&id("s2")).unwrap();
        let mut newer = Plan::new("Plan v2", PlanStatus::Active);
        newer.add("commands", "New body", Position::Last).unwrap();
        newer.add("Model", "", Position::Last).unwrap();
        newer.add("Skill", "", Position::Last).unwrap();
        let changes = plan.revise(newer).unwrap();
        assert_eq!(plan.title, "Plan v2");
        assert_eq!(ids(&plan), ["s2", "s1", "s4"]);
        assert_eq!(plan.steps[0].status, StepStatus::Doing);
        assert_eq!(plan.steps[0].notes.len(), 1);
        assert_eq!(plan.steps[0].body, "New body");
        assert_eq!(plan.steps[1].status, StepStatus::Done);
        assert_eq!(plan.steps[2].status, StepStatus::Todo);
        assert_eq!(
            changes,
            vec![Change::Revised {
                dropped: vec!["Hooks".into()]
            }]
        );
    }

    #[test]
    fn needs_refuse_missing_steps_the_step_itself_and_cycles() {
        let mut plan = plan(&["A", "B", "C"]);
        plan.set_needs(&id("s3"), vec![id("s2")]).unwrap();
        plan.set_needs(&id("s2"), vec![id("s1"), id("s1")]).unwrap();
        assert_eq!(plan.steps[1].needs, [id("s1")]);
        assert!(plan.set_needs(&id("s1"), vec![id("s3")]).is_err());
        assert!(plan.set_needs(&id("s1"), vec![id("s1")]).is_err());
        assert!(plan.set_needs(&id("s1"), vec![id("s9")]).is_err());
        assert!(plan.steps[0].needs.is_empty());
    }

    #[test]
    fn the_current_step_skips_steps_waiting_on_their_needs() {
        let mut plan = plan(&["A", "B", "C"]);
        plan.set_needs(&id("s1"), vec![id("s2")]).unwrap();
        assert_eq!(plan.current().unwrap().id, id("s2"));
        let upcoming: Vec<&str> = plan.upcoming().map(|s| s.id.as_str()).collect();
        assert_eq!(upcoming, ["s3", "s1"]);
        plan.skip(&id("s2"), "not needed").unwrap();
        assert_eq!(plan.current().unwrap().id, id("s1"));
        assert!(plan.waiting_on(&plan.steps[0]).is_empty());
    }

    fn manual(text: &str) -> Condition {
        Condition::Manual { text: text.into() }
    }

    #[test]
    fn the_current_step_skips_a_blocked_step_when_a_later_one_is_ready() {
        let mut plan = plan(&["A", "B"]);
        plan.block(&id("s1"), manual("review")).unwrap();
        assert_eq!(plan.current().unwrap().id, id("s2"));
        let upcoming: Vec<&str> = plan.upcoming().map(|s| s.id.as_str()).collect();
        assert_eq!(upcoming, ["s1"]);
        assert!(plan.stalled_on().is_none());
    }

    #[test]
    fn a_plan_with_no_ready_step_is_stalled_on_its_first_blocked_step() {
        let mut plan = plan(&["A", "B", "C"]);
        plan.done(&id("s1"), "").unwrap();
        plan.block(&id("s2"), manual("review")).unwrap();
        plan.set_needs(&id("s3"), vec![id("s2")]).unwrap();
        assert_eq!(plan.stalled_on().unwrap().id, id("s2"));
        plan.block(&id("s3"), manual("CI")).unwrap();
        assert_eq!(plan.stalled_on().unwrap().id, id("s2"));
        plan.unblock(&id("s2")).unwrap();
        assert!(plan.stalled_on().is_none());
    }

    #[test]
    fn a_step_added_next_goes_after_the_step_in_progress_or_before_the_current_step() {
        let mut plan = plan(&["A", "B", "C"]);
        plan.done(&id("s1"), "").unwrap();
        let (detour, _) = plan.add_next("Detour", "").unwrap();
        assert_eq!(ids(&plan), ["s1", "s4", "s2", "s3"]);
        assert_eq!(plan.current().unwrap().id, detour);
        plan.start(&id("s2")).unwrap();
        plan.add_next("Another", "").unwrap();
        assert_eq!(ids(&plan), ["s1", "s4", "s2", "s5", "s3"]);
    }

    #[test]
    fn a_step_saved_without_needs_loads() {
        let step: Step =
            toml::from_str("id = \"s1\"\ntitle = \"A\"\nstatus = { state = \"todo\" }\n").unwrap();
        assert!(step.needs.is_empty());
        let text = toml::to_string(&step).unwrap();
        assert!(!text.contains("needs"));
    }

    #[test]
    fn revising_keeps_needs_unless_the_text_names_some() {
        let mut plan = plan(&["A", "B", "C"]);
        plan.set_needs(&id("s3"), vec![id("s1"), id("s2")]).unwrap();
        let mut newer = Plan::new("P", PlanStatus::Active);
        for title in ["C", "A"] {
            newer.add(title, "", Position::Last).unwrap();
        }
        plan.revise(newer).unwrap();
        assert_eq!(
            plan.steps[0].needs,
            [id("s1")],
            "the need on dropped B goes"
        );
        let mut newer = Plan::new("P", PlanStatus::Active);
        for title in ["C", "A", "D"] {
            newer.add(title, "", Position::Last).unwrap();
        }
        newer.set_needs(&id("s2"), vec![id("s3")]).unwrap();
        plan.revise(newer).unwrap();
        let a = plan.steps.iter().find(|s| s.title == "A").unwrap();
        let d = plan.steps.iter().find(|s| s.title == "D").unwrap();
        assert_eq!(a.needs, std::slice::from_ref(&d.id));
        assert!(
            plan.steps[0].needs.is_empty(),
            "C's need is replaced by the text's"
        );
    }

    #[test]
    fn a_need_implied_through_another_need_is_not_direct() {
        let mut plan = plan(&["A", "B", "C", "D"]);
        plan.set_needs(&id("s2"), vec![id("s1")]).unwrap();
        plan.set_needs(&id("s3"), vec![id("s2")]).unwrap();
        plan.set_needs(&id("s4"), vec![id("s1"), id("s3"), id("s2")])
            .unwrap();
        assert_eq!(plan.direct_needs(&plan.steps[3]), [&id("s3")]);
        assert_eq!(plan.direct_needs(&plan.steps[2]), [&id("s2")]);
    }
}
