//! A project's plan in a tab: the goal, the progress, each step with its status, checks and notes,
//! the decisions and the questions for the user. The tab reads the plan again when it changes, so
//! it follows Claude's progress. Answering a question is the only change it makes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use ctx_core::item::Tone;
use ctx_core::plan::storage;
use ctx_core::plan::{Author, Plan, QuestionId, Stamp, Step, StepId, StepStatus};
use ctx_core::planning;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::theme::*;

/// How often the tab checks whether the plan changed.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// What Claude is asked when the user continues the plan from the app.
pub const CONTINUE_PROMPT: &str = "Continue the active plan from its current step.";

/// What a plan tab asks of the workspace.
pub enum PlanEvent {
    /// Show the plan's Markdown file in a tab.
    OpenFile(PathBuf),
    /// Start Claude on the plan's current step.
    Continue,
}

pub struct PlanView {
    project: String,
    /// The plan the tab shows: the project's active plan when it was first found.
    slug: Option<String>,
    plan: Option<Plan>,
    stamp: Option<SystemTime>,
    /// Steps the user opened or closed. The current step starts open and the others closed.
    toggled: HashSet<StepId>,
    answers: HashMap<QuestionId, Entity<InputState>>,
    busy: bool,
    error: Option<String>,
    _events: Vec<Subscription>,
    _watch: Task<()>,
}

impl EventEmitter<PlanEvent> for PlanView {}

impl PlanView {
    pub fn new(project: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let watch = cx.spawn_in(window, async move |this, cx| {
            loop {
                if this
                    .update_in(cx, |view, window, cx| view.reload(window, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        });
        PlanView {
            project,
            slug: None,
            plan: None,
            stamp: None,
            toggled: HashSet::new(),
            answers: HashMap::new(),
            busy: false,
            error: None,
            _events: Vec::new(),
            _watch: watch,
        }
    }

    pub fn title(&self) -> String {
        match &self.plan {
            Some(plan) => format!("Plan: {}", plan.title),
            None => "Plan".into(),
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.slug.is_none() {
            self.slug = planning::active_slug(&self.project);
        }
        let Some(slug) = self.slug.clone() else {
            return;
        };
        let path = storage::plans_dir(&self.project)
            .join(&slug)
            .join("plan.toml");
        let stamp = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if stamp == self.stamp && self.plan.is_some() {
            return;
        }
        self.stamp = stamp;
        match storage::load(&self.project, &slug) {
            Ok(plan) => {
                self.keep_answer_boxes(&plan, window, cx);
                self.plan = Some(plan);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("The plan could not be read: {e:#}")),
        }
        cx.notify();
    }

    /// Gives each open question a box for its answer, keeping what was typed in the boxes of
    /// questions that are still open.
    fn keep_answer_boxes(&mut self, plan: &Plan, window: &mut Window, cx: &mut Context<Self>) {
        let open: HashSet<QuestionId> = plan.open_questions().map(|q| q.id.clone()).collect();
        self.answers.retain(|id, _| open.contains(id));
        for id in open {
            if self.answers.contains_key(&id) {
                continue;
            }
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Your answer"));
            let answering = id.clone();
            self._events.push(
                cx.subscribe_in(&input, window, move |view, _, event, _, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        view.answer(answering.clone(), cx);
                    }
                }),
            );
            self.answers.insert(id, input);
        }
    }

    /// Saves the typed answer to a question. Claude receives it with its next prompt.
    fn answer(&mut self, id: QuestionId, cx: &mut Context<Self>) {
        let (Some(slug), Some(input)) = (self.slug.clone(), self.answers.get(&id)) else {
            return;
        };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        let project = self.project.clone();
        let task = cx.background_spawn(async move {
            let stamp = Stamp {
                time: Utc::now(),
                author: Author::User,
            };
            planning::change(&project, &slug, &stamp, |p| {
                Ok(((), p.answer(&id, &text, &stamp)?))
            })
            .map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.stamp = None;
                view.error = result
                    .err()
                    .map(|e| format!("The answer could not be saved: {e:#}"));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn toggle(&mut self, id: StepId, cx: &mut Context<Self>) {
        if !self.toggled.remove(&id) {
            self.toggled.insert(id);
        }
        cx.notify();
    }

    fn header(&self, plan: &Plan, cx: &mut Context<Self>) -> Div {
        let (finished, total) = plan.progress();
        let fraction = if total == 0 {
            0.0
        } else {
            finished as f32 / total as f32
        };
        let mut actions = div().flex().items_center().gap(px(8.0));
        if let Some(file) = plan.file.clone() {
            actions = actions.child(button("plan-file", "Open the Markdown").on_click(
                cx.listener(move |_, _, _, cx| cx.emit(PlanEvent::OpenFile(file.clone()))),
            ));
        }
        if !plan.status.is_closed() {
            actions = actions.child(
                primary("plan-continue", "Continue in Claude")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PlanEvent::Continue))),
            );
        }
        let status_tone = match plan.status {
            ctx_core::plan::PlanStatus::Active => Tone::Busy,
            ctx_core::plan::PlanStatus::Done => Tone::Good,
            ctx_core::plan::PlanStatus::Draft | ctx_core::plan::PlanStatus::Abandoned => {
                Tone::Muted
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(SIZE_PAGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(plan.title.clone()),
                    )
                    .child(pill(plan.status.label(), chip(status_tone)))
                    .child(actions),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(rgb(BORDER))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(3.0))
                                    .bg(rgb(LIVE)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(SIZE_SM))
                            .text_color(rgb(SECONDARY))
                            .child(format!("{finished} of {total} steps finished")),
                    ),
            )
    }

    fn step(&self, plan: &Plan, step: &Step, cx: &mut Context<Self>) -> Div {
        let current = plan.current().map(|s| &s.id) == Some(&step.id);
        let open = current != self.toggled.contains(&step.id);
        let (label, tone) = step_chip(&step.status);
        let id = step.id.clone();
        let row = div()
            .id(SharedString::from(format!("plan-step-{}", step.id)))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(RAISED)))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle(id.clone(), cx)))
            .child(disclosure(open))
            .child(
                div()
                    .flex_none()
                    .w(px(26.0))
                    .text_size(px(SIZE_SM))
                    .text_color(rgb(MUTED))
                    .child(step.id.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(rgb(if step.status.is_finished() {
                        SECONDARY
                    } else {
                        TEXT
                    }))
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(step.title.clone()),
            )
            .child(pill(label, chip(tone)));
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .when(current, |d| {
                d.bg(rgb(CARD)).border_1().border_color(rgb(BORDER))
            })
            .child(row);
        if open {
            card = card.child(self.step_detail(plan, step));
        }
        card
    }

    fn step_detail(&self, plan: &Plan, step: &Step) -> Div {
        let mut detail = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pl(px(58.0))
            .pr(px(16.0))
            .pb(px(12.0));
        if let StepStatus::Blocked { on } = &step.status {
            detail = detail.child(
                div()
                    .text_color(rgb(WAIT))
                    .child(format!("Blocked on {}", on.describe())),
            );
        }
        if !step.body.trim().is_empty() {
            detail = detail.child(TextView::markdown(
                SharedString::from(format!("plan-{}-{}", plan.slug, step.id)),
                step.body.clone(),
            ));
        }
        for check in &step.checks {
            detail = detail.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(div().pt(px(2.0)).child(checkbox(check.done)))
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(if check.done { SECONDARY } else { TEXT }))
                            .child(check.text.clone()),
                    ),
            );
        }
        for item in &step.items {
            detail = detail.child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(rgb(SECONDARY))
                    .child(format!("Item: {}", item.label())),
            );
        }
        for note in &step.notes {
            detail = detail.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgb(RAISED))
                    .child(
                        div()
                            .text_size(px(SIZE_XS))
                            .text_color(rgb(MUTED))
                            .child(format!(
                                "{} · {}",
                                note.stamp.author,
                                note.stamp
                                    .time
                                    .with_timezone(&chrono::Local)
                                    .format("%Y-%m-%d %H:%M")
                            )),
                    )
                    .child(div().child(note.text.clone())),
            );
        }
        detail
    }

    fn questions(&self, plan: &Plan, cx: &mut Context<Self>) -> Option<Div> {
        if plan.questions.is_empty() {
            return None;
        }
        let mut list = div().flex().flex_col().gap(px(12.0));
        let (open, answered): (Vec<_>, Vec<_>) =
            plan.questions.iter().partition(|q| q.answer.is_none());
        for question in open {
            let mut entry = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(rgb(CARD))
                .border_1()
                .border_color(rgb(0x5a4527))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(WAIT))
                                .child(question.id.to_string()),
                        )
                        .child(div().flex_1().child(question.text.clone())),
                );
            if let Some(input) = self.answers.get(&question.id) {
                let id = question.id.clone();
                entry = entry.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().flex_1().child(Input::new(input)))
                        .child(
                            primary(
                                SharedString::from(format!("plan-answer-{}", question.id)),
                                if self.busy { "Saving…" } else { "Answer" },
                            )
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.answer(id.clone(), cx)),
                            ),
                        ),
                );
            }
            list = list.child(entry);
        }
        for question in answered {
            let answer = question.answer.as_ref();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(12.0))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(MUTED))
                                    .child(question.id.to_string()),
                            )
                            .child(div().flex_1().child(question.text.clone())),
                    )
                    .child(div().pl(px(28.0)).text_color(rgb(SECONDARY)).child(format!(
                                "{} answered: {}",
                                answer.map(|a| a.stamp.author.to_string()).unwrap_or_default(),
                                answer.map(|a| a.text.as_str()).unwrap_or_default()
                            ))),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(heading("Questions for you"))
                .child(list),
        )
    }

    fn decisions(plan: &Plan) -> Option<Div> {
        if plan.decisions.is_empty() {
            return None;
        }
        let mut list = div().flex().flex_col().gap(px(8.0));
        for decision in &plan.decisions {
            let mut entry = div().flex().flex_col().gap(px(2.0)).child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(decision.text.clone()),
            );
            if !decision.reason.trim().is_empty() {
                entry = entry.child(
                    div()
                        .text_color(rgb(SECONDARY))
                        .child(decision.reason.clone()),
                );
            }
            list = list.child(entry);
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(heading("Decisions"))
                .child(list),
        )
    }
}

/// The chip a step's status shows as.
fn step_chip(status: &StepStatus) -> (&'static str, Tone) {
    match status {
        StepStatus::Todo => ("to do", Tone::Neutral),
        StepStatus::Doing => ("doing", Tone::Busy),
        StepStatus::Done => ("done", Tone::Good),
        StepStatus::Skipped => ("skipped", Tone::Muted),
        StepStatus::Blocked { .. } => ("blocked", Tone::Warn),
    }
}

impl Render for PlanView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div()
            .px(px(28.0))
            .py(px(22.0))
            .max_w(px(1000.0))
            .flex()
            .flex_col()
            .gap(px(22.0));
        if let Some(error) = &self.error {
            page = page.child(div().text_color(rgb(BAD)).child(error.clone()));
        }
        match self.plan.clone() {
            None => {
                page = page.child(div().text_color(rgb(SECONDARY)).child(
                    "This project has no active plan. Approve a plan in Claude Code's plan \
                     mode in one of its terminals, or run ctx plan new --from <file>.",
                ));
            }
            Some(plan) => {
                page = page.child(self.header(&plan, cx));
                if !plan.goal.trim().is_empty() {
                    page = page.child(TextView::markdown(
                        SharedString::from(format!("plan-goal-{}", plan.slug)),
                        plan.goal.clone(),
                    ));
                }
                if let Some(questions) = self.questions(&plan, cx) {
                    page = page.child(questions);
                }
                let mut steps = div().flex().flex_col().gap(px(2.0));
                for step in &plan.steps {
                    steps = steps.child(self.step(&plan, step, cx));
                }
                page = page.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(heading("Steps"))
                        .child(steps),
                );
                if let Some(decisions) = Self::decisions(&plan) {
                    page = page.child(decisions);
                }
            }
        }
        div().size_full().bg(rgb(BACKGROUND)).child(
            div()
                .id("plan-body")
                .size_full()
                .overflow_y_scroll()
                .child(page),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ctx_core::plan::StepStatus;

    use super::step_chip;

    #[test]
    fn every_step_status_has_its_own_chip() {
        let blocked = StepStatus::Blocked {
            on: ctx_core::wait::Condition::Manual { text: "CI".into() },
        };
        let labels: HashSet<&str> = [
            StepStatus::Todo,
            StepStatus::Doing,
            StepStatus::Done,
            StepStatus::Skipped,
            blocked,
        ]
        .iter()
        .map(|s| step_chip(s).0)
        .collect();
        assert_eq!(labels.len(), 5);
    }
}
