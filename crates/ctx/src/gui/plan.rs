//! A project's plan in a tab: the goal, the progress, each step with its status, checks and notes,
//! the decisions and the questions for the user. The tab reads the plan again when it changes, so
//! it follows Claude's progress. Answering a question is the only change it makes.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use ctx_core::item::Tone;
use ctx_core::plan::storage;
use ctx_core::plan::{Author, Plan, QuestionId, Stamp, Step, StepId, StepStatus};
use ctx_core::planning;
use ctx_core::wait::Condition;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::theme::*;

/// How often the tab checks whether the plan changed.
const CHECK_EVERY: Duration = Duration::from_secs(1);
/// The height of a step's row, where the gutter's arcs meet it.
const ROW_HEIGHT: f32 = 36.0;
/// The outline of the current step's card: the accent, dimmed toward the background.
const CURRENT_BORDER: Color = Color::new(0x355a8c, 0x8fb3ea);
/// The space between the gutter's lanes, and the widest the gutter grows.
const LANE_GAP: f32 = 10.0;
const GUTTER_MAX: f32 = 90.0;
/// The column at the gutter's left edge where the marker points at the current step.
const MARKER_WIDTH: f32 = 12.0;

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
    scroll: ScrollHandle,
    /// Whether the view has scrolled to the current step, which it does once when it opens.
    placed: Rc<Cell<bool>>,
    _events: Vec<Subscription>,
    _watch: Task<()>,
}

/// How far below the top of the view the current step sits when the plan opens, so the steps
/// just before it show too.
const CURRENT_STEP_LEAD: f32 = 120.0;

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
            scroll: ScrollHandle::new(),
            placed: Rc::default(),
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
                primary("plan-continue", "Start in Claude")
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
                            .bg(themed(BORDER))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(3.0))
                                    .bg(themed(LIVE)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(SIZE_SM))
                            .text_color(themed(SECONDARY))
                            .child(format!("{finished} of {total} steps finished")),
                    ),
            )
    }

    fn step(&self, plan: &Plan, step: &Step, cx: &mut Context<Self>) -> Div {
        let current = plan.current().map(|s| &s.id) == Some(&step.id);
        let open = current != self.toggled.contains(&step.id);
        let (label, tone) = step_chip(&step.status, !plan.waiting_on(step).is_empty());
        let id = step.id.clone();
        let row = div()
            .id(SharedString::from(format!("plan-step-{}", step.id)))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .h(px(ROW_HEIGHT))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|s| s.bg(themed(RAISED)))
            .on_click(cx.listener(move |view, _, _, cx| view.toggle(id.clone(), cx)))
            .child(disclosure(open))
            .child(
                div()
                    .flex_none()
                    .w(px(26.0))
                    .text_size(px(SIZE_SM))
                    .text_color(themed(if current { ACCENT } else { MUTED }))
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(step.id.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(themed(if step.status.is_finished() {
                        SECONDARY
                    } else {
                        TEXT
                    }))
                    .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(step.title.clone()),
            )
            .when(current, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(SIZE_XS))
                        .text_color(themed(ACCENT))
                        .child("current"),
                )
            })
            .child(pill(label, chip(tone)));
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .when(current, |d| {
                d.bg(themed(CARD))
                    .border_1()
                    .border_color(themed(CURRENT_BORDER))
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
        if let StepStatus::Blocked { on, since } = &step.status {
            let when = since
                .map(|t| format!(", since {}", super::text::ago(t, Utc::now())))
                .unwrap_or_default();
            detail = detail.child(div().text_color(themed(WAIT)).child(match on {
                Condition::Manual { .. } => format!("Blocked on {}{when}.", on.describe()),
                _ => format!(
                    "Blocked on {}{when}. ctx unblocks it when that happens.",
                    on.describe()
                ),
            }));
        }
        if !step.needs.is_empty() {
            let waiting = plan.waiting_on(step);
            let names: Vec<String> = step
                .needs
                .iter()
                .map(|need| match plan.step(need) {
                    Some(s) => format!("{} {}", s.id, s.title),
                    None => need.to_string(),
                })
                .collect();
            detail = detail.child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(if waiting.is_empty() { SECONDARY } else { WAIT }))
                    .child(if waiting.is_empty() {
                        format!("Needed {}, all finished", names.join(", "))
                    } else {
                        format!(
                            "Needs {}; waiting on {}",
                            names.join(", "),
                            planning::join_ids(&waiting)
                        )
                    }),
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
                            .text_color(themed(if check.done { SECONDARY } else { TEXT }))
                            .child(check.text.clone()),
                    ),
            );
        }
        for item in &step.items {
            detail = detail.child(
                div()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(SECONDARY))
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
                    .bg(themed(RAISED))
                    .child(
                        div()
                            .text_size(px(SIZE_XS))
                            .text_color(themed(MUTED))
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
                .bg(themed(CARD))
                .border_1()
                .border_color(themed(Color::new(0x5a4527, 0xe0c48f)))
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_none()
                                .text_color(themed(WAIT))
                                .child(question.id.to_string()),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(question.text.clone())),
                );
            if let Some(input) = self.answers.get(&question.id) {
                let id = question.id.clone();
                entry = entry.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().flex_1().min_w(px(0.0)).child(Input::new(input)))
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
                                    .text_color(themed(MUTED))
                                    .child(question.id.to_string()),
                            )
                            .child(div().flex_1().min_w(px(0.0)).child(question.text.clone())),
                    )
                    .child(
                        div()
                            .pl(px(28.0))
                            .text_color(themed(SECONDARY))
                            .child(format!(
                                "{} answered: {}",
                                answer
                                    .map(|a| a.stamp.author.to_string())
                                    .unwrap_or_default(),
                                answer.map(|a| a.text.as_str()).unwrap_or_default()
                            )),
                    ),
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
                        .text_color(themed(SECONDARY))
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

/// The chip a step's status shows as. A step to do whose needs are not finished is waiting.
fn step_chip(status: &StepStatus, waiting: bool) -> (&'static str, Tone) {
    match status {
        StepStatus::Todo if waiting => ("waiting", Tone::Muted),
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
            page = page.child(div().text_color(themed(BAD)).child(error.clone()));
        }
        match self.plan.clone() {
            None => {
                page = page.child(div().text_color(themed(SECONDARY)).child(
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
                let mut list = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(2.0));
                for step in &plan.steps {
                    list = list.child(self.step(&plan, step, cx));
                }
                let graph = Graph::of(&plan);
                let rows: Rc<RefCell<Vec<Bounds<Pixels>>>> = Rc::default();
                let seen = rows.clone();
                let current = plan
                    .current()
                    .and_then(|c| plan.steps.iter().position(|s| s.id == c.id));
                let (scroll, placed) = (self.scroll.clone(), self.placed.clone());
                let list = list.on_children_prepainted(move |bounds, window, _| {
                    // A long plan opens on the step to work on, not on its finished ones.
                    let view = scroll.bounds();
                    if !placed.get()
                        && view.size.height > px(0.0)
                        && let Some(row) = current.and_then(|i| bounds.get(i))
                    {
                        placed.set(true);
                        let down = row.origin.y - view.origin.y - px(CURRENT_STEP_LEAD);
                        if down > px(0.0) {
                            let mut offset = scroll.offset();
                            offset.y -= down;
                            scroll.set_offset(offset);
                            window.refresh();
                        }
                    }
                    *seen.borrow_mut() = bounds;
                });
                let steps = if graph.lanes.is_empty() && graph.current.is_none() {
                    list
                } else {
                    let width = graph.width();
                    div()
                        .flex()
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, (), window, _| {
                                    graph.paint(bounds, &rows.borrow(), window)
                                },
                            )
                            .flex_none()
                            .w(px(width)),
                        )
                        .child(list)
                };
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
        div().size_full().bg(themed(BACKGROUND)).child(
            div()
                .id("plan-body")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(page),
        )
    }
}

/// How an arc into a step is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edge {
    /// The step it enters is finished.
    Spent,
    /// The needed step is finished and the step it enters is not.
    Ready,
    /// Neither is finished.
    Pending,
}

/// One needed step's lane in the gutter: the row of the needed step and the rows of the steps
/// that need it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Lane {
    column: usize,
    from: usize,
    to: Vec<(usize, Edge)>,
}

impl Lane {
    fn span(&self) -> (usize, usize) {
        self.to
            .iter()
            .fold((self.from, self.from), |(lo, hi), (row, _)| {
                (lo.min(*row), hi.max(*row))
            })
    }
}

/// The arcs of a plan's step list, one lane per needed step. A need that another need already
/// implies gets no arc. Lanes whose rows do not overlap share a column, so the gutter stays
/// narrow. A marker left of the lanes points at the current step's row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Graph {
    lanes: Vec<Lane>,
    columns: usize,
    current: Option<usize>,
}

impl Graph {
    fn of(plan: &Plan) -> Graph {
        let row = |id: &StepId| plan.steps.iter().position(|s| &s.id == id);
        let mut lanes: Vec<Lane> = Vec::new();
        for (from, needed) in plan.steps.iter().enumerate() {
            let to: Vec<(usize, Edge)> = plan
                .needed_by(&needed.id)
                .filter(|s| plan.direct_needs(s).contains(&&needed.id))
                .filter_map(|s| {
                    let edge = if s.status.is_finished() {
                        Edge::Spent
                    } else if needed.status.is_finished() {
                        Edge::Ready
                    } else {
                        Edge::Pending
                    };
                    row(&s.id).map(|r| (r, edge))
                })
                .collect();
            if !to.is_empty() {
                lanes.push(Lane {
                    column: 0,
                    from,
                    to,
                });
            }
        }
        lanes.sort_by_key(|l| l.span());
        let mut ends: Vec<usize> = Vec::new();
        for lane in &mut lanes {
            let (lo, hi) = lane.span();
            match ends.iter().position(|end| *end < lo) {
                Some(column) => {
                    lane.column = column;
                    ends[column] = hi;
                }
                None => {
                    lane.column = ends.len();
                    ends.push(hi);
                }
            }
        }
        Graph {
            lanes,
            columns: ends.len(),
            current: plan.current().and_then(|s| row(&s.id)),
        }
    }

    fn gap(&self) -> f32 {
        LANE_GAP.min((GUTTER_MAX - LANE_GAP) / self.columns.max(1) as f32)
    }

    fn width(&self) -> f32 {
        let lanes = if self.lanes.is_empty() {
            0.0
        } else {
            self.columns as f32 * self.gap() + LANE_GAP
        };
        let marker = if self.current.is_some() {
            MARKER_WIDTH
        } else {
            0.0
        };
        lanes + marker
    }

    /// Draws the lanes beside rows whose bounds the step list reported; nothing before it has.
    fn paint(&self, bounds: Bounds<Pixels>, rows: &[Bounds<Pixels>], window: &mut Window) {
        let right = bounds.right() - px(2.0);
        let gap = self.gap();
        let y = |row: usize| rows.get(row).map(|b| b.top() + px(ROW_HEIGHT / 2.0));
        if let Some(at) = self.current.and_then(y) {
            let tip = bounds.left() + px(MARKER_WIDTH - 2.0);
            let mut marker = PathBuilder::fill();
            marker.move_to(point(tip, at));
            marker.line_to(point(tip - px(7.0), at - px(5.0)));
            marker.line_to(point(tip - px(7.0), at + px(5.0)));
            marker.close();
            if let Ok(path) = marker.build() {
                window.paint_path(path, themed(ACCENT));
            }
        }
        let colour = |edge: Edge| match edge {
            Edge::Spent => FAINT,
            Edge::Pending => MUTED,
            Edge::Ready => LIVE,
        };
        let radius = px(4.0);
        for pass in [Edge::Spent, Edge::Pending, Edge::Ready] {
            for lane in &self.lanes {
                let x = right - px(6.0 + lane.column as f32 * gap);
                let Some(start) = y(lane.from) else {
                    continue;
                };
                for (row, edge) in lane.to.iter().filter(|(_, e)| *e == pass) {
                    let Some(end) = y(*row) else {
                        continue;
                    };
                    let down: f32 = if end > start { 1.0 } else { -1.0 };
                    let mut line = PathBuilder::stroke(px(1.5));
                    line.move_to(point(right, start));
                    line.line_to(point(x + radius, start));
                    line.curve_to(point(x, start + radius * down), point(x, start));
                    line.line_to(point(x, end - radius * down));
                    line.curve_to(point(x + radius, end), point(x, end));
                    line.line_to(point(right - px(4.0), end));
                    if let Ok(path) = line.build() {
                        window.paint_path(path, themed(colour(*edge)));
                    }
                    let mut head = PathBuilder::fill();
                    head.move_to(point(right, end));
                    head.line_to(point(right - px(5.0), end - px(3.5)));
                    head.line_to(point(right - px(5.0), end + px(3.5)));
                    head.close();
                    if let Ok(path) = head.build() {
                        window.paint_path(path, themed(colour(*edge)));
                    }
                }
                let mut dot = PathBuilder::fill();
                let r = px(2.5);
                dot.move_to(point(right - r * 2.0, start));
                dot.arc_to(point(r, r), px(0.0), false, true, point(right, start));
                dot.arc_to(
                    point(r, r),
                    px(0.0),
                    false,
                    true,
                    point(right - r * 2.0, start),
                );
                dot.close();
                if pass == Edge::Ready
                    && let Ok(path) = dot.build()
                {
                    window.paint_path(path, themed(SECONDARY));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ctx_core::plan::{Plan, PlanStatus, Position, StepId, StepStatus};

    use super::{Edge, Graph, step_chip};

    #[test]
    fn every_step_status_has_its_own_chip() {
        let blocked = StepStatus::Blocked {
            on: ctx_core::wait::Condition::Manual { text: "CI".into() },
            since: None,
        };
        let labels: HashSet<&str> = [
            StepStatus::Todo,
            StepStatus::Doing,
            StepStatus::Done,
            StepStatus::Skipped,
            blocked,
        ]
        .iter()
        .map(|s| step_chip(s, false).0)
        .chain([step_chip(&StepStatus::Todo, true).0])
        .collect();
        assert_eq!(labels.len(), 6);
    }

    fn plan(needs: &[(&str, &[&str])], done: &[&str]) -> Plan {
        let mut plan = Plan::new("P", PlanStatus::Active);
        for title in ["A", "B", "C", "D", "E"] {
            plan.add(title, "", Position::Last).unwrap();
        }
        let id = |s: &str| plan.find_step(s).unwrap();
        let set: Vec<(StepId, Vec<StepId>)> = needs
            .iter()
            .map(|(step, on)| (id(step), on.iter().map(|n| id(n)).collect()))
            .collect();
        let done: Vec<StepId> = done.iter().map(|s| id(s)).collect();
        for (step, on) in set {
            plan.set_needs(&step, on).unwrap();
        }
        for step in done {
            plan.done(&step, "").unwrap();
        }
        plan
    }

    #[test]
    fn lanes_that_do_not_overlap_share_a_column() {
        let graph = Graph::of(&plan(
            &[("s2", &["s1"]), ("s4", &["s3"]), ("s5", &["s1"])],
            &[],
        ));
        let column = |from: usize| graph.lanes.iter().find(|l| l.from == from).unwrap().column;
        assert_eq!(graph.columns, 2, "{graph:?}");
        assert_ne!(column(0), column(2), "s1's lane spans s3's");
        let graph = Graph::of(&plan(&[("s2", &["s1"]), ("s4", &["s3"])], &[]));
        assert_eq!(graph.columns, 1, "{graph:?}");
        let graph = Graph::of(&plan(&[("s3", &["s1"]), ("s4", &["s3"])], &[]));
        assert_eq!(graph.columns, 2, "lanes meeting at s3's row: {graph:?}");
    }

    #[test]
    fn the_marker_points_at_the_current_step_and_leaves_a_finished_plan() {
        assert_eq!(Graph::of(&plan(&[], &[])).current, Some(0));
        let graph = Graph::of(&plan(&[("s2", &["s3"])], &["s1"]));
        assert_eq!(graph.current, Some(2), "s2 waits on s3, so s3 is current");
        let finished = Graph::of(&plan(&[], &["s1", "s2", "s3", "s4", "s5"]));
        assert_eq!(finished.current, None);
        assert_eq!(finished.width(), 0.0);
    }

    #[test]
    fn an_arc_is_ready_once_its_need_is_finished_and_spent_once_its_step_is() {
        let graph = Graph::of(&plan(
            &[("s2", &["s1"]), ("s3", &["s1"]), ("s4", &["s2"])],
            &["s1", "s2"],
        ));
        let edges: Vec<(usize, usize, Edge)> = graph
            .lanes
            .iter()
            .flat_map(|l| l.to.iter().map(move |(row, e)| (l.from, *row, *e)))
            .collect();
        assert!(edges.contains(&(0, 1, Edge::Spent)));
        assert!(edges.contains(&(0, 2, Edge::Ready)));
        assert!(edges.contains(&(1, 3, Edge::Ready)));
        assert!(Graph::of(&plan(&[], &[])).lanes.is_empty());
    }

    #[test]
    fn a_need_another_need_implies_gets_no_arc() {
        let graph = Graph::of(&plan(&[("s2", &["s1"]), ("s3", &["s1", "s2"])], &[]));
        let edges: Vec<(usize, usize)> = graph
            .lanes
            .iter()
            .flat_map(|l| l.to.iter().map(move |(row, _)| (l.from, *row)))
            .collect();
        assert_eq!(edges, [(0, 1), (1, 2)]);
    }
}
