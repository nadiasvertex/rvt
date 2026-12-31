//! A PR or MR in a tab: its details, every comment thread, and Claude's assessment of the threads
//! that wait on you, with a plan and a draft reply for each. The user replies by hand, picks the
//! responses to act on, posts them, or has Claude make the fixes and post the replies. Nothing
//! reaches the PR until the user posts it or hands it to Claude.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use ctx_core::config::Config;
use ctx_core::item::{ItemRef, Tone};
use ctx_core::ops;
use ctx_core::respond::{self, Assessment, Discussion, Evaluation, PrView, ThreadStatus};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::text;
use super::theme::*;

/// How often the tab looks for responses saved outside it, as when Claude posts the replies.
const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// What a PR tab asks of its workspace.
pub enum ReviewEvent {
    /// Start Claude in `dir` with `prompt`, to make the fixes and post the replies.
    HandToClaude { dir: PathBuf, prompt: String },
}

/// A reply the user writes by hand on a thread Claude did not answer.
struct ManualReply {
    text: Entity<TextareaState>,
    resolve: bool,
}

pub struct ReviewView {
    slug: String,
    item: ItemRef,
    url: String,
    config: Arc<Option<Config>>,
    /// The PR and its threads as last fetched.
    pr: Option<PrView>,
    fetching: bool,
    fetch_error: Option<String>,
    evaluation: Option<Evaluation>,
    replies: Vec<Entity<TextareaState>>,
    /// Open reply boxes on threads without a response, by thread id.
    manual: HashMap<String, ManualReply>,
    comment: Entity<TextareaState>,
    show_resolved: bool,
    /// Set while the tab fills the replies, so their change events are not the user's.
    filling: bool,
    /// What runs now, such as "posting reply 1 of 2".
    busy: Option<String>,
    message: Option<(String, bool)>,
    _events: Vec<Subscription>,
    _reload: Task<()>,
}

impl EventEmitter<ReviewEvent> for ReviewView {}

impl ReviewView {
    pub fn new(
        slug: String,
        item: ItemRef,
        url: String,
        config: Arc<Option<Config>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let comment = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("Write a comment on the PR")
        });
        let reload = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(RELOAD_EVERY).await;
                let Ok(()) = this.update_in(cx, |v, window, cx| v.reload(window, cx)) else {
                    break;
                };
            }
        });
        let mut view = ReviewView {
            evaluation: respond::load(&slug, &item),
            slug,
            item,
            url,
            config,
            pr: None,
            fetching: false,
            fetch_error: None,
            replies: Vec::new(),
            manual: HashMap::new(),
            comment,
            show_resolved: false,
            filling: false,
            busy: None,
            message: None,
            _events: Vec::new(),
            _reload: reload,
        };
        view.make_replies(window, cx);
        view.fetch(window, cx);
        view
    }

    pub fn item(&self) -> &ItemRef {
        &self.item
    }

    pub fn title(&self) -> String {
        self.item.label()
    }

    /// Loads the PR and its threads in the background.
    fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.config.as_ref().clone() else {
            self.fetch_error = Some("ctx has no config.".into());
            return;
        };
        self.fetching = true;
        let item = self.item.clone();
        let task = cx.background_spawn(async move { respond::fetch(&config, &item) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.fetching = false;
                match result {
                    Ok(pr) => {
                        v.url = pr.pr.web_url.clone();
                        v.pr = Some(pr);
                        v.fetch_error = None;
                    }
                    Err(e) => v.fetch_error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Picks up responses saved outside the tab, and fetches the threads again when replies
    /// were posted.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let saved = respond::load(&self.slug, &self.item);
        if saved == self.evaluation {
            return;
        }
        let posted = |e: &Option<Evaluation>| {
            e.as_ref().map_or(0, |e| {
                e.responses
                    .iter()
                    .filter(|r| r.posted || r.resolved)
                    .count()
            })
        };
        let refetch = posted(&saved) > posted(&self.evaluation);
        self.evaluation = saved;
        self.make_replies(window, cx);
        if refetch {
            self.fetch(window, cx);
        }
        cx.notify();
    }

    /// One editable reply per response.
    fn make_replies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replies.clear();
        self._events.clear();
        let Some(evaluation) = &self.evaluation else {
            return;
        };
        let texts: Vec<String> = evaluation
            .responses
            .iter()
            .map(|r| r.reply.clone())
            .collect();
        self.filling = true;
        for (i, reply) in texts.into_iter().enumerate() {
            let state = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 10)
                    .default_value(reply)
            });
            self._events
                .push(cx.subscribe_in(&state, window, move |v, s, e, _, cx| {
                    if matches!(e, InputEvent::Change) && !v.filling {
                        let text = s.read(cx).value().to_string();
                        v.edit(i, |r| r.reply = text, cx);
                    }
                }));
            self.replies.push(state);
        }
        self.filling = false;
    }

    /// Changes one response and saves the responses.
    fn edit(
        &mut self,
        i: usize,
        change: impl FnOnce(&mut respond::Response),
        cx: &mut Context<Self>,
    ) {
        let Some(evaluation) = self.evaluation.as_mut() else {
            return;
        };
        if let Some(r) = evaluation.responses.get_mut(i) {
            change(r);
        }
        if let Err(e) = respond::save(&self.slug, evaluation) {
            self.message = Some((format!("Could not save: {e:#}"), true));
        }
        cx.notify();
    }

    fn config(&mut self, cx: &mut Context<Self>) -> Option<Config> {
        let config = self.config.as_ref().clone();
        if config.is_none() {
            self.message = Some(("ctx has no config.".into(), true));
            cx.notify();
        }
        config
    }

    /// Runs `job` on a background thread, showing the steps it reports.
    fn job<T: Send + 'static>(
        &mut self,
        first: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        job: impl FnOnce(&dyn Fn(String)) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = Some(first.to_string());
        self.message = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let task = cx.background_spawn(async move {
            let report = move |step: String| {
                let _ = tx.try_send(step);
            };
            job(&report)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            while let Ok(step) = rx.recv().await {
                let _ = this.update(cx, |v, cx| {
                    v.busy = Some(step);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |v, window, cx| {
                v.busy = None;
                done(v, result, window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_web(&mut self, cx: &mut Context<Self>) {
        if self.url.is_empty() {
            self.message = Some(("ctx has no web address for this PR yet.".into(), true));
        } else if let Err(e) = std::process::Command::new("open").arg(&self.url).spawn() {
            self.message = Some((format!("Could not open the PR: {e}"), true));
        }
        cx.notify();
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.config(cx) else {
            return;
        };
        let (slug, item) = (self.slug.clone(), self.item.clone());
        self.job(
            "starting",
            window,
            cx,
            move |progress| respond::run(&config, &slug, &item, progress),
            |v, result: Result<Evaluation>, window, cx| match result {
                Ok(evaluation) => {
                    v.evaluation = Some(evaluation);
                    v.make_replies(window, cx);
                }
                Err(e) => v.message = Some((format!("{e:#}"), true)),
            },
        );
    }

    fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(evaluation) = self.evaluation.clone() else {
            return;
        };
        let picks: Vec<usize> = evaluation
            .responses
            .iter()
            .enumerate()
            .filter(|(_, r)| r.selected && r.needs_post())
            .map(|(i, _)| i)
            .collect();
        if picks.is_empty() {
            return;
        }
        let Some(config) = self.config(cx) else {
            return;
        };
        self.job(
            "posting",
            window,
            cx,
            move |progress| respond::post(&config, &evaluation, &picks, progress),
            |v, outcome: respond::Outcome, window, cx| {
                let Some(evaluation) = v.evaluation.as_mut() else {
                    return;
                };
                let summary = respond::record_posts(evaluation, &outcome);
                let _ = respond::save(&v.slug, evaluation);
                let mut text = format!(
                    "Posted {} and resolved {}.",
                    count(summary.replied, "reply", "replies"),
                    count(summary.resolved, "thread", "threads"),
                );
                if let Some(note) = summary.left_open_note() {
                    text.push_str(&format!(" {note}"));
                }
                if let Some(e) = &summary.error {
                    text.push_str(&format!(" {e}"));
                }
                v.message = Some((text, summary.error.is_some()));
                v.fetch(window, cx);
            },
        );
    }

    /// Saves the checked plans as a note and asks a new Claude tab to make the fixes, push them
    /// and post the checked replies.
    fn fix_and_reply(&mut self, cx: &mut Context<Self>) {
        let Some(evaluation) = self.evaluation.as_mut() else {
            return;
        };
        let picks = evaluation.plans_to_hand();
        if picks.is_empty() {
            return;
        }
        let note = ops::capture(
            &self.slug,
            &format!("Fix plan for {}", self.item.label()),
            "ai",
            &self.url,
            &respond::fix_note(evaluation, &picks),
        );
        match note {
            Ok(note) => {
                for i in &picks {
                    if let Some(r) = evaluation.responses.get_mut(*i) {
                        r.handed = true;
                    }
                }
                let _ = respond::save(&self.slug, evaluation);
                cx.emit(ReviewEvent::HandToClaude {
                    dir: evaluation.dir.clone(),
                    prompt: respond::fix_and_reply_prompt(&note, &self.slug, &self.item),
                });
                self.message = Some((
                    "Claude is making the fixes in a new tab. It posts the checked replies once \
                     the fixes are pushed."
                        .into(),
                    false,
                ));
            }
            Err(e) => self.message = Some((format!("Could not save the plan: {e:#}"), true)),
        }
        cx.notify();
    }

    /// Opens a reply box on a thread Claude did not answer.
    fn start_reply(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Write a reply")
        });
        text.update(cx, |t, cx| t.focus(window, cx));
        self.manual.insert(
            id,
            ManualReply {
                text,
                resolve: false,
            },
        );
        cx.notify();
    }

    fn post_manual(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reply) = self.manual.get(&id) else {
            return;
        };
        let body = reply.text.read(cx).value().to_string();
        let resolve = reply.resolve;
        if body.trim().is_empty() && !resolve {
            return;
        }
        let (Some(config), Some(pr)) = (self.config(cx), self.pr.as_ref().map(|p| p.pr.clone()))
        else {
            return;
        };
        let item = self.item.clone();
        let thread = id.clone();
        self.job(
            if body.trim().is_empty() {
                "resolving the thread"
            } else {
                "posting the reply"
            },
            window,
            cx,
            move |_| respond::reply_to(&config, &item, &pr, &thread, &body, resolve),
            move |v, result: Result<bool>, window, cx| match result {
                Ok(resolved) => {
                    v.manual.remove(&id);
                    let text = if resolve && !resolved {
                        "Posted. Resolve the thread on the PR's page. Forgejo cannot resolve \
                         threads through its API."
                    } else {
                        "Posted."
                    };
                    v.message = Some((text.into(), false));
                    v.fetch(window, cx);
                }
                Err(e) => v.message = Some((format!("Could not post: {e:#}"), true)),
            },
        );
    }

    fn post_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.comment.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }
        let (Some(config), Some(pr)) = (self.config(cx), self.pr.as_ref().map(|p| p.pr.clone()))
        else {
            return;
        };
        let item = self.item.clone();
        self.job(
            "posting the comment",
            window,
            cx,
            move |_| respond::comment(&config, &item, &pr, &body),
            |v, result: Result<()>, window, cx| match result {
                Ok(()) => {
                    v.comment
                        .update(cx, |c, cx| c.set_value(String::new(), window, cx));
                    v.message = Some(("Posted the comment.".into(), false));
                    v.fetch(window, cx);
                }
                Err(e) => v.message = Some((format!("Could not post: {e:#}"), true)),
            },
        );
    }

    /// The PR's title, state, people and description.
    fn details(&self) -> AnyElement {
        let Some(view) = &self.pr else {
            let text = match (&self.fetch_error, self.fetching) {
                (Some(e), _) => format!("Could not load the PR: {e}"),
                (None, true) => "Loading the PR…".into(),
                (None, false) => String::new(),
            };
            return div()
                .text_color(themed(if self.fetch_error.is_some() {
                    BAD
                } else {
                    SECONDARY
                }))
                .child(text)
                .into_any_element();
        };
        let pr = &view.pr;
        let reviewers: Vec<String> = pr
            .reviewers
            .iter()
            .map(|r| {
                let name = reviewer_name(r);
                if pr.approved_by.contains(r) {
                    format!("{name} ✓")
                } else {
                    name.to_string()
                }
            })
            .collect();
        let mut facts = vec![
            format!(
                "{} opened {}",
                if pr.author_name.is_empty() {
                    &pr.author
                } else {
                    &pr.author_name
                },
                text::ago(pr.created, Utc::now())
            ),
            format!("{} → {}", pr.source_branch, pr.target_branch),
        ];
        if !reviewers.is_empty() {
            facts.push(format!("Reviewers: {}", reviewers.join(", ")));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(SIZE_PAGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(pr.title.clone()),
                    )
                    .child(pill(pr.status.label(), chip(status_tone(pr.status)))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(16.0))
                    .text_size(px(SIZE_SM))
                    .text_color(themed(SECONDARY))
                    .children(facts.into_iter().map(|f| div().child(f))),
            )
            .when(!pr.description.trim().is_empty(), |d| {
                d.child(
                    div()
                        .p(px(14.0))
                        .rounded(px(10.0))
                        .bg(themed(CARD))
                        .border_1()
                        .border_color(themed(BORDER))
                        .child(
                            TextView::markdown(
                                SharedString::from(format!("pr-{}", self.item.key())),
                                pr.description.clone(),
                            )
                            .selectable(true),
                        ),
                )
            })
            .into_any_element()
    }

    /// One thread: its comments, and Claude's response or a reply box.
    fn thread(
        &self,
        d: &Discussion,
        response: Option<(usize, &respond::Response)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thread_id = d.id.clone();
        let notes = d.notes.iter().enumerate().map(|(i, n)| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .pl(px(10.0))
                .border_l_2()
                .border_color(themed(CONTROL_BORDER))
                .child(
                    div()
                        .text_size(px(SIZE_SM))
                        .text_color(themed(SECONDARY))
                        .child(format!("{} · {}", n.author, text::ago(n.date, Utc::now()))),
                )
                .child(
                    TextView::markdown(
                        SharedString::from(format!("note-{thread_id}-{i}")),
                        n.body.clone(),
                    )
                    .selectable(true),
                )
        });
        let resolved = d.status.is_resolved();
        let place = d
            .location
            .clone()
            .unwrap_or_else(|| "Comment on the PR".into());
        let selected = response.is_some_and(|(_, r)| r.selected);
        let mut header = div().flex().items_center().gap(px(10.0));
        if let Some((i, r)) = response {
            header = header
                .child(check(("pick", i), r.selected).on_click(
                    cx.listener(move |v, _, _, cx| v.edit(i, |r| r.selected = !r.selected, cx)),
                ))
                .child(pill(
                    r.assessment.label(),
                    chip(assessment_tone(r.assessment)),
                ));
        }
        header = header
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(SECONDARY))
                    .child(place),
            )
            .child(pill(
                d.status.label(),
                chip(if resolved { Tone::Muted } else { Tone::Warn }),
            ));
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            .rounded(px(10.0))
            .bg(themed(CARD))
            .border_1()
            .border_color(themed(if selected {
                Color::new(0x3d6bb0, 0x7da7e8)
            } else {
                BORDER
            }))
            .child(header)
            .children(response.map(|(_, r)| {
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(r.summary.clone())
            }))
            .child(div().flex().flex_col().gap(px(8.0)).children(notes));
        card = match response {
            Some((i, r)) => card.child(self.response(i, r, cx)),
            None if resolved => card,
            None => card.child(self.manual_reply(&d.id, cx)),
        };
        card.into_any_element()
    }

    /// Claude's plan and draft reply for a thread, and what happened to them.
    fn response(&self, i: usize, r: &respond::Response, cx: &mut Context<Self>) -> AnyElement {
        let mut status = Vec::new();
        if r.posted {
            status.push("reply posted");
        }
        if r.resolved {
            status.push("resolved");
        }
        if r.handed {
            status.push("handed to Claude");
        }
        let resolve = r.resolve;
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .when(!r.plan.trim().is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(heading("Claude's plan"))
                        .child(
                            TextView::markdown(
                                SharedString::from(format!("plan-{}", r.thread_id)),
                                r.plan.clone(),
                            )
                            .selectable(true),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(heading(if r.posted {
                        "Reply (posted)"
                    } else {
                        "Draft reply"
                    }))
                    .children(self.replies.get(i).map(Textarea::new)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .text_size(px(SIZE_SM))
                    .child(
                        div()
                            .id(("resolve", i))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.edit(i, |r| r.resolve = !r.resolve, cx)
                            }))
                            .child(check(("resolve-box", i), resolve))
                            .child("Resolve the thread when posting"),
                    )
                    .when(!status.is_empty(), |d| {
                        d.child(div().text_color(themed(LIVE)).child(status.join(" · ")))
                    }),
            )
            .into_any_element()
    }

    /// A "Reply" button, or the open reply box, on a thread Claude did not answer.
    fn manual_reply(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let key = |part: &str| SharedString::from(format!("{part}-{id}"));
        let Some(reply) = self.manual.get(id) else {
            let id = id.to_string();
            return div()
                .flex()
                .child(button(key("reply"), "Reply").on_click(
                    cx.listener(move |v, _, window, cx| v.start_reply(id.clone(), window, cx)),
                ))
                .into_any_element();
        };
        let resolve = reply.resolve;
        let (toggle, post, cancel) = (id.to_string(), id.to_string(), id.to_string());
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(Textarea::new(&reply.text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(SIZE_SM))
                    .child(
                        div()
                            .id(key("manual-resolve"))
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(r) = v.manual.get_mut(&toggle) {
                                    r.resolve = !r.resolve;
                                }
                                cx.notify();
                            }))
                            .child(check(key("manual-resolve-box"), resolve))
                            .child("Resolve the thread"),
                    )
                    .child(button(key("manual-cancel"), "Cancel").on_click(cx.listener(
                        move |v, _, _, cx| {
                            v.manual.remove(&cancel);
                            cx.notify();
                        },
                    )))
                    .when(self.busy.is_none(), |d| {
                        d.child(
                            primary(key("manual-post"), "Post reply").on_click(cx.listener(
                                move |v, _, window, cx| v.post_manual(post.clone(), window, cx),
                            )),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The threads in order: open ones first, then the resolved ones when shown. Before the PR
    /// loads, the threads Claude read stand in.
    fn threads(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let responses: Vec<respond::Response> = self
            .evaluation
            .as_ref()
            .map(|e| e.responses.clone())
            .unwrap_or_default();
        let response_for = |id: &str| {
            responses
                .iter()
                .enumerate()
                .find(|(_, r)| r.thread_id == id)
        };
        let fetched: Vec<Discussion> = match &self.pr {
            Some(view) => view.threads.clone(),
            None => responses.iter().map(stand_in).collect(),
        };
        let (resolved, open): (Vec<&Discussion>, Vec<&Discussion>) =
            fetched.iter().partition(|d| d.status.is_resolved());
        let mut out: Vec<AnyElement> = open
            .iter()
            .map(|d| self.thread(d, response_for(&d.id), cx))
            .collect();
        // Responses to threads the forge no longer lists.
        for (i, r) in responses.iter().enumerate() {
            if !fetched.iter().any(|d| d.id == r.thread_id) {
                out.push(self.thread(&stand_in(r), Some((i, r)), cx));
            }
        }
        if out.is_empty() && self.pr.is_some() {
            out.push(
                div()
                    .text_color(themed(SECONDARY))
                    .child("No open threads.")
                    .into_any_element(),
            );
        }
        if !resolved.is_empty() {
            let label = if self.show_resolved {
                format!(
                    "Hide {}",
                    count(resolved.len(), "resolved thread", "resolved threads")
                )
            } else {
                format!(
                    "Show {}",
                    count(resolved.len(), "resolved thread", "resolved threads")
                )
            };
            out.push(
                div()
                    .flex()
                    .child(
                        button("toggle-resolved", label).on_click(cx.listener(|v, _, _, cx| {
                            v.show_resolved = !v.show_resolved;
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            );
            if self.show_resolved {
                out.extend(
                    resolved
                        .iter()
                        .map(|d| self.thread(d, response_for(&d.id), cx)),
                );
            }
        }
        out
    }
}

impl Render for ReviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy.is_some();
        let (to_post, to_fix) = self
            .evaluation
            .as_ref()
            .map(|e| {
                (
                    e.responses
                        .iter()
                        .filter(|r| r.selected && r.needs_post())
                        .count(),
                    e.plans_to_hand().len(),
                )
            })
            .unwrap_or((0, 0));
        let quiet = self
            .pr
            .as_ref()
            .is_some_and(|view| view.threads.iter().all(|d| d.status.is_resolved()));
        let status = match (&self.busy, &self.evaluation) {
            (Some(step), _) => format!("{}…", capitalize(step)),
            (None, Some(e)) => format!(
                "Claude read {} {} at {}",
                count(e.responses.len(), "thread", "threads"),
                text::ago(e.created, Utc::now()),
                e.local_head.get(..10).unwrap_or(&e.local_head),
            ),
            // With no open thread there is nothing for Claude to read.
            (None, None) if quiet => String::new(),
            (None, None) => "Claude has not read the threads yet.".into(),
        };
        // In a narrow tab the buttons wrap below the status rather than squeezing it away.
        let mut toolbar = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .px(px(20.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(themed(BORDER))
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.0))
                    .truncate()
                    .text_color(themed(SECONDARY))
                    .child(status),
            )
            .child(
                button("review-web", "Open on the web")
                    .on_click(cx.listener(|v, _, _, cx| v.open_web(cx))),
            );
        if !busy {
            toolbar = toolbar
                .when(!self.fetching, |t| {
                    t.child(
                        button("review-refresh", "Refresh")
                            .on_click(cx.listener(|v, _, window, cx| v.fetch(window, cx))),
                    )
                })
                .child(
                    button(
                        "review-ask",
                        if self.evaluation.is_some() {
                            "Ask Claude again"
                        } else {
                            "Ask Claude"
                        },
                    )
                    .on_click(cx.listener(|v, _, window, cx| v.ask(window, cx))),
                );
            if to_post > 0 {
                toolbar = toolbar.child(
                    button("review-post", "Post checked replies")
                        .on_click(cx.listener(|v, _, window, cx| v.post(window, cx))),
                );
            }
            if to_fix > 0 {
                toolbar = toolbar.child(
                    primary("review-fix", "Have Claude fix and reply")
                        .on_click(cx.listener(|v, _, _, cx| v.fix_and_reply(cx))),
                );
            }
        }
        let message = self.message.clone().map(|(m, bad)| {
            div()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(themed(RAISED))
                .text_color(themed(if bad { BAD } else { LIVE }))
                .child(m)
        });
        let intro =
            (self.evaluation.is_none() && !busy && !quiet).then(|| {
                div().text_size(px(SIZE_SM)).text_color(themed(SECONDARY)).child(
                "Ask Claude to read the open threads that wait on you. It judges each comment \
                 against the code in a checkout of the branch, plans a fix and drafts a reply. \
                 Check the ones to act on, then post the replies, or have Claude make the fixes, \
                 push them and post the replies.",
            )
            });
        let comment = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(heading("Comment on the PR"))
            .child(Textarea::new(&self.comment))
            .when(!busy && self.pr.is_some(), |d| {
                d.child(
                    div().flex().justify_end().child(
                        primary("review-comment", "Post comment")
                            .on_click(cx.listener(|v, _, window, cx| v.post_comment(window, cx))),
                    ),
                )
            });
        let threads = self.threads(cx);
        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .px(px(24.0))
            .py(px(18.0))
            .max_w(px(900.0))
            .children(message)
            .child(self.details())
            .child(div().pt(px(6.0)).child(heading("Threads")))
            .children(intro)
            .children(threads)
            .child(div().pt(px(6.0)).child(comment));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(themed(BACKGROUND))
            .child(toolbar)
            .child(
                div()
                    .id("review-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

/// A thread built from what Claude read, for when the forge's copy is not loaded.
fn stand_in(r: &respond::Response) -> Discussion {
    Discussion {
        id: r.thread_id.clone(),
        location: r.location.clone(),
        status: if r.resolved {
            ThreadStatus::Resolved
        } else {
            ThreadStatus::Open
        },
        notes: r
            .thread
            .iter()
            .map(|c| respond::DiscussionNote {
                login: c.login.clone(),
                author: c.author.clone(),
                date: c.date,
                body: c.body.clone(),
            })
            .collect(),
    }
}

/// A reviewer as people read it. ADO names a group reviewer by a `vstfs:` address that ends in
/// the group's name after a backslash.
fn reviewer_name(reviewer: &str) -> &str {
    if reviewer.starts_with("vstfs:") {
        reviewer.rsplit('\\').next().unwrap_or(reviewer)
    } else {
        reviewer
    }
}

fn assessment_tone(a: Assessment) -> Tone {
    match a {
        Assessment::Agree => Tone::Good,
        Assessment::Partly => Tone::Warn,
        Assessment::Disagree => Tone::Bad,
        Assessment::Answer => Tone::Busy,
    }
}

fn status_tone(s: respond::Status) -> Tone {
    use respond::Status;
    match s {
        Status::Approved | Status::Ready => Tone::Good,
        Status::Active | Status::CiRunning => Tone::Busy,
        Status::Waiting | Status::Draft => Tone::Warn,
        Status::Rejected | Status::CiFailed | Status::Conflicts => Tone::Bad,
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A checkbox.
fn check(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    checkbox(on).id(id.into()).cursor_pointer()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::reviewer_name;

    #[test]
    fn group_reviewers_show_by_name() {
        assert_eq!(
            reviewer_name(r"vstfs:///classification/teamproject/3c9f\core-foundation"),
            "core-foundation"
        );
        assert_eq!(reviewer_name("dpryden"), "dpryden");
    }
}
