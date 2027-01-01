use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::model::{
    Details, Diagnosis, Discussion, DiscussionNote, Feed, Item, Resolution, Review, Severity,
    Source, Status, ThreadStatus,
};

/// The feeds a board shows before its config is read: one of each forge configured once.
pub fn default_feeds() -> Vec<Feed> {
    vec![Feed::single(Source::Ado), Feed::single(Source::GitLab)]
}
/// How many items have their comment threads fetched at once.
const DISCUSSION_PARALLEL: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Board,
    Detail,
}

/// What the detail pane shows for the open item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Details,
    Findings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Queued,
    Running(String),
    Failed(String),
}

/// The state of an approval vote, kept until the next key press once it has finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Running,
    Done,
    Failed(String),
}

/// The list of an item's unresolved threads, open for picking the ones to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvePick {
    /// The key of the item whose threads are listed.
    pub item: String,
    pub cursor: usize,
    /// The IDs of the threads to resolve.
    pub checked: BTreeSet<String>,
}

/// How resolving threads went, kept until the next key press once it has finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolving {
    Running(usize),
    /// How many threads were resolved, and the first error when some were not.
    Done(usize, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Spacer,
    /// Heads reviews moved to the top of the board because they wait for your approval.
    Approvals {
        count: usize,
        folded: bool,
    },
    /// Heads the open threads that wait for your reply.
    Needs {
        count: usize,
        folded: bool,
    },
    Thread {
        item: usize,
        discussion: String,
    },
    Section(Feed),
    Group {
        feed: Feed,
        name: String,
        count: usize,
        folded: bool,
    },
    Item(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Selection {
    Approvals,
    Needs,
    Thread(String, String),
    Group(Feed, String),
    Item(String),
}

/// A foldable heading on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fold {
    Approvals,
    Needs,
    Group(Feed, String),
}

impl Fold {
    fn selection(self) -> Selection {
        match self {
            Fold::Approvals => Selection::Approvals,
            Fold::Needs => Selection::Needs,
            Fold::Group(feed, name) => Selection::Group(feed, name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DetailState {
    Loading,
    Loaded(Details),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Refresh,
    LoadDetails(Box<Item>),
    LoadDiscussions(Box<Item>),
    OpenUrl(String),
    RunReview(Box<Item>),
    SaveReview(Box<Review>),
    Diagnose(Box<Item>),
    /// Posts the findings at `picks` from `review` to the item's PR.
    PostFindings {
        item: Box<Item>,
        review: Box<Review>,
        picks: Vec<usize>,
    },
    Approve(Box<Item>),
    /// Resolves the threads with these IDs on the item's PR.
    ResolveThreads {
        item: Box<Item>,
        threads: Vec<String>,
        resolution: Resolution,
    },
}

pub struct App {
    pub items: Vec<Item>,
    pub rows: Vec<Row>,
    pub cursor: usize,
    pub mode: Mode,
    pub filter: String,
    pub mine_only: bool,
    pub review_only: bool,
    pub unresolved_only: bool,
    pub me: HashMap<Feed, String>,
    pub focus: Pane,
    pub open: Option<String>,
    pub details: HashMap<String, DetailState>,
    pub detail_scroll: u16,
    pub detail_cache: crate::ui::DetailCache,
    pub view: View,
    pub reviews: HashMap<String, Review>,
    pub jobs: HashMap<String, Job>,
    pub diagnoses: HashMap<String, Diagnosis>,
    pub diagnosing: HashMap<String, Job>,
    /// ADO PRs whose failed build was seen when their details opened. ADO lists PRs without
    /// builds, so this survives board refreshes until the details load again.
    ado_ci_failed: HashSet<String>,
    pub posting: HashMap<String, Job>,
    pub discussions: HashMap<String, Vec<Discussion>>,
    discussion_queue: VecDeque<Item>,
    discussions_loading: HashSet<String>,
    needs_folded: bool,
    approvals_folded: bool,
    /// The item whose checked findings wait for `y` before they are posted.
    pub confirm_post: Option<String>,
    /// The item that waits for `y` before it is approved.
    pub confirm_approve: Option<String>,
    pub approval: Option<(String, Approval)>,
    /// The thread list that is open for resolving threads.
    pub resolve_pick: Option<ResolvePick>,
    pub resolving: Option<(String, Resolving)>,
    /// The head commit of each item approved here that its forge does not list as approved yet.
    my_approvals: HashMap<String, Option<String>>,
    /// How many notes you had on each item when you posted findings to it, until someone answers.
    my_posts: HashMap<String, usize>,
    pub finding_cursor: usize,
    pub max_parallel: usize,
    /// The feeds the config names, in board order. Refreshes and the header cover only these.
    pub feeds: Vec<Feed>,
    pub loading: HashSet<Feed>,
    pub errors: HashMap<Feed, String>,
    pub refreshed: Option<DateTime<Utc>>,
    /// How often the board refreshes on its own. `None` turns the timed refresh off.
    pub refresh_interval: Option<Duration>,
    refresh_started: Option<Instant>,
    pub show_help: bool,
    /// The release newer than this build, once a check has found one.
    pub newer: Option<String>,
    pub quit: bool,
    pub page: usize,
    pub board_offset: usize,
    folded: HashSet<(Feed, String)>,
    pending: Option<char>,
    queue: VecDeque<Item>,
}

impl Default for App {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl App {
    pub fn new(items: Vec<Item>) -> Self {
        let mut app = App {
            items,
            rows: Vec::new(),
            cursor: 0,
            mode: Mode::Normal,
            filter: String::new(),
            mine_only: false,
            review_only: false,
            unresolved_only: true,
            me: HashMap::new(),
            focus: Pane::Board,
            open: None,
            details: HashMap::new(),
            detail_scroll: 0,
            detail_cache: crate::ui::DetailCache::default(),
            view: View::Details,
            reviews: HashMap::new(),
            jobs: HashMap::new(),
            diagnoses: HashMap::new(),
            diagnosing: HashMap::new(),
            ado_ci_failed: HashSet::new(),
            posting: HashMap::new(),
            discussions: HashMap::new(),
            discussion_queue: VecDeque::new(),
            discussions_loading: HashSet::new(),
            needs_folded: false,
            approvals_folded: false,
            confirm_post: None,
            confirm_approve: None,
            approval: None,
            resolve_pick: None,
            resolving: None,
            my_approvals: HashMap::new(),
            my_posts: HashMap::new(),
            finding_cursor: 0,
            max_parallel: 2,
            feeds: default_feeds(),
            loading: HashSet::new(),
            errors: HashMap::new(),
            refreshed: None,
            refresh_interval: None,
            refresh_started: None,
            show_help: false,
            newer: None,
            quit: false,
            page: 10,
            board_offset: 0,
            folded: HashSet::new(),
            pending: None,
            queue: VecDeque::new(),
        };
        app.rebuild();
        app
    }

    pub fn set_items(&mut self, feed: &Feed, items: Vec<Item>) {
        let at_top = self.first_selectable() == Some(self.cursor);
        let selection = if at_top {
            (None, None)
        } else {
            self.selection_with_group()
        };
        self.items.retain(|i| i.feed() != *feed);
        self.items.extend(items);
        self.settle_approvals();
        self.apply_ado_ci();
        self.errors.remove(feed);
        self.loading.remove(feed);
        if self.loading.is_empty() {
            self.refreshed = Some(Utc::now());
        }
        self.rebuild_keeping(selection);
        if at_top {
            self.move_to_end(false);
        }
    }

    /// Keeps each approval made here only while its item is listed at the same commit without it. A
    /// list that began before the vote leaves it out, so its absence alone settles nothing.
    fn settle_approvals(&mut self) {
        let (items, me) = (&self.items, &self.me);
        self.my_approvals.retain(|key, head_sha| {
            items.iter().find(|i| i.key() == *key).is_some_and(|item| {
                item.head_sha == *head_sha
                    && !me
                        .get(&item.feed())
                        .is_some_and(|me| item.is_approved_by(me))
            })
        });
    }

    /// Ends the wait on an item you posted findings to once its threads hold the new notes and
    /// someone answered them. Threads fetched before the post lack the notes, so they settle
    /// nothing.
    fn settle_post(&mut self, key: &str) {
        let Some(&notes_before) = self.my_posts.get(key) else {
            return;
        };
        let answered = self
            .items
            .iter()
            .find(|i| i.key() == key)
            .is_some_and(|item| {
                self.my_note_count(item) > notes_before
                    && (self.threads_cleared(item) || self.answered_since_my_last_note(item))
            });
        if answered {
            self.my_posts.remove(key);
        }
    }

    fn notes(&self, item: &Item) -> impl Iterator<Item = &DiscussionNote> {
        self.discussions
            .get(&item.key())
            .into_iter()
            .flatten()
            .flat_map(|d| &d.notes)
    }

    fn my_note_count(&self, item: &Item) -> usize {
        self.me.get(&item.feed()).map_or(0, |me| {
            self.notes(item)
                .filter(|n| n.login.eq_ignore_ascii_case(me))
                .count()
        })
    }

    fn answered_since_my_last_note(&self, item: &Item) -> bool {
        self.me.get(&item.feed()).is_some_and(|me| {
            let (mine, others): (Vec<_>, Vec<_>) = self
                .notes(item)
                .partition(|n| n.login.eq_ignore_ascii_case(me));
            let latest = |notes: Vec<&DiscussionNote>| notes.iter().map(|n| n.date).max();
            latest(others) > latest(mine)
        })
    }

    /// Approved or commented on here, with nothing from anyone else to act on since.
    fn handled_here(&self, item: &Item) -> bool {
        let key = item.key();
        self.my_approvals.contains_key(&key) || self.my_posts.contains_key(&key)
    }

    /// Items whose threads are worth watching: ones you wrote or review, ones open for review,
    /// whose threads say whether you already commented, and ones you posted findings to.
    fn watches(&self, item: &Item) -> bool {
        self.is_mine(item)
            || (self.me.contains_key(&item.feed()) && item.status.awaits_review())
            || self
                .reviews
                .get(&item.key())
                .is_some_and(Review::any_posted)
    }

    /// Queues a thread fetch for every watched item not already queued or loading.
    pub fn load_discussions(&mut self) -> Vec<Command> {
        let queued: HashSet<String> = self.discussion_queue.iter().map(Item::key).collect();
        let wanted: Vec<Item> = self
            .items
            .iter()
            .filter(|i| self.watches(i))
            .filter(|i| {
                let key = i.key();
                !queued.contains(&key) && !self.discussions_loading.contains(&key)
            })
            .cloned()
            .collect();
        self.discussion_queue.extend(wanted);
        self.dispatch_discussions()
    }

    fn dispatch_discussions(&mut self) -> Vec<Command> {
        let mut cmds = Vec::new();
        while self.discussions_loading.len() < DISCUSSION_PARALLEL {
            let Some(item) = self.discussion_queue.pop_front() else {
                break;
            };
            self.discussions_loading.insert(item.key());
            cmds.push(Command::LoadDiscussions(Box::new(item)));
        }
        cmds
    }

    /// Stores fetched threads. A failed fetch keeps whatever was there before.
    pub fn discussions_loaded(
        &mut self,
        key: String,
        result: Result<Vec<Discussion>, String>,
    ) -> Vec<Command> {
        self.discussions_loading.remove(&key);
        match result {
            Ok(discussions) => {
                self.discussions.insert(key.clone(), discussions);
                self.settle_post(&key);
                self.rebuild();
            }
            // A thread list that waits for these threads would wait for ever.
            Err(e) => {
                let waits = |p: &ResolvePick| p.item == key;
                if self.resolve_pick.as_ref().is_some_and(waits)
                    && !self.discussions.contains_key(&key)
                {
                    self.resolve_pick = None;
                    self.resolving = Some((key, Resolving::Done(0, Some(e))));
                }
            }
        }
        self.dispatch_discussions()
    }

    /// Open threads on `item` where someone else spoke last: on your own PR, any of them; on
    /// someone else's, those you took part in. Newest answer first.
    pub fn needs_me(&self, item: &Item) -> Vec<&Discussion> {
        let Some(me) = self.me.get(&item.feed()) else {
            return Vec::new();
        };
        let mut threads: Vec<&Discussion> = self
            .discussions
            .get(&item.key())
            .into_iter()
            .flatten()
            .filter(|d| d.waits_for_reply(me, &item.author))
            .collect();
        threads.sort_by_key(|d| std::cmp::Reverse(d.last().map(|n| n.date)));
        threads
    }

    /// Whether `item` moves to the top of the board to wait for your approval, once its threads
    /// have loaded.
    fn awaits_my_approval(&self, item: &Item) -> bool {
        !self.handled_here(item) && self.threads_cleared(item)
    }

    /// Whether the threads on `item` leave it ready for your approval.
    fn threads_cleared(&self, item: &Item) -> bool {
        match (self.me.get(&item.feed()), self.discussions.get(&item.key())) {
            (Some(me), Some(discussions)) => item.awaits_my_approval(me, discussions),
            _ => false,
        }
    }

    fn latest_note(&self, item: &Item) -> Option<DateTime<Utc>> {
        self.discussions
            .get(&item.key())?
            .iter()
            .filter_map(|d| d.last().map(|n| n.date))
            .max()
    }

    pub fn discussion(&self, item: usize, id: &str) -> Option<&Discussion> {
        let item = self.items.get(item)?;
        self.discussions
            .get(&item.key())?
            .iter()
            .find(|d| d.id == id)
    }

    pub fn set_error(&mut self, feed: Feed, error: String) {
        self.loading.remove(&feed);
        self.errors.insert(feed, error);
        self.rebuild();
    }

    pub fn set_details(&mut self, key: String, state: DetailState) {
        self.details.insert(key, state);
    }

    /// Records whether an ADO PR's build failed. A failure shows as CI failed unless the PR is a
    /// draft or has conflicts, as GitLab does. A passing build leaves the status for the next
    /// refresh to restore.
    pub fn ci_loaded(&mut self, key: String, failed: bool) {
        if failed {
            self.ado_ci_failed.insert(key);
            self.apply_ado_ci();
            self.rebuild_keeping(self.selection_with_group());
        } else {
            self.ado_ci_failed.remove(&key);
        }
    }

    fn apply_ado_ci(&mut self) {
        for item in &mut self.items {
            if !item.source.lists_ci()
                && !matches!(item.status, Status::Draft | Status::Conflicts)
                && self.ado_ci_failed.contains(&item.key())
            {
                item.status = Status::CiFailed;
            }
        }
    }

    /// Queues a review of `item` and starts it if a slot is free. A review already queued or
    /// running is left alone.
    pub fn start_review(&mut self, item: Item) -> Vec<Command> {
        let key = item.key();
        if matches!(self.jobs.get(&key), Some(Job::Queued | Job::Running(_))) {
            return Vec::new();
        }
        self.jobs.insert(key, Job::Queued);
        self.queue.push_back(item);
        self.dispatch()
    }

    fn dispatch(&mut self) -> Vec<Command> {
        let mut cmds = Vec::new();
        let running = |jobs: &HashMap<String, Job>| {
            jobs.values()
                .filter(|j| matches!(j, Job::Running(_)))
                .count()
        };
        while running(&self.jobs) < self.max_parallel.max(1) {
            let Some(item) = self.queue.pop_front() else {
                break;
            };
            self.jobs
                .insert(item.key(), Job::Running("starting".into()));
            cmds.push(Command::RunReview(Box::new(item)));
        }
        cmds
    }

    pub fn review_progress(&mut self, key: &str, stage: &str) {
        if let Some(Job::Running(current)) = self.jobs.get_mut(key) {
            *current = stage.to_string();
        }
    }

    pub fn review_finished(&mut self, key: String, result: Result<Review, String>) -> Vec<Command> {
        match result {
            Ok(review) => {
                self.jobs.remove(&key);
                if self.open.as_ref() == Some(&key) {
                    self.finding_cursor = 0;
                }
                self.reviews.insert(key, review);
            }
            Err(e) => {
                self.jobs.insert(key, Job::Failed(e));
            }
        }
        self.dispatch()
    }

    /// Starts a CI diagnosis of `item` unless one is already running.
    pub fn start_diagnosis(&mut self, item: Item) -> Vec<Command> {
        let key = item.key();
        if matches!(self.diagnosing.get(&key), Some(Job::Running(_))) {
            return Vec::new();
        }
        self.diagnosing.insert(key, Job::Running("starting".into()));
        vec![Command::Diagnose(Box::new(item))]
    }

    pub fn diagnosis_progress(&mut self, key: &str, stage: &str) {
        if let Some(Job::Running(current)) = self.diagnosing.get_mut(key) {
            *current = stage.to_string();
        }
    }

    pub fn diagnosis_finished(&mut self, key: String, result: Result<Diagnosis, String>) {
        match result {
            Ok(diagnosis) => {
                self.diagnosing.remove(&key);
                self.diagnoses.insert(key, diagnosis);
            }
            Err(e) => {
                self.diagnosing.insert(key, Job::Failed(e));
            }
        }
    }

    /// Indices of the findings that are checked and not yet posted.
    pub fn post_picks(&self, key: &str) -> Vec<usize> {
        self.reviews.get(key).map_or_else(Vec::new, |review| {
            review
                .findings
                .iter()
                .enumerate()
                .filter(|(_, f)| f.selected && !f.posted)
                .map(|(i, _)| i)
                .collect()
        })
    }

    /// Asks for confirmation before posting the open item's checked findings. A stale review is
    /// refused, because its lines may no longer match the change.
    fn request_post(&mut self) {
        let Some(item) = self.open_item().cloned() else {
            return;
        };
        let key = item.key();
        if matches!(self.posting.get(&key), Some(Job::Running(_))) {
            return;
        }
        let Some(review) = self.reviews.get(&key) else {
            return;
        };
        if review.is_stale(&item) {
            self.posting.insert(
                key,
                Job::Failed("The review is stale, so nothing was posted. Press r to review the change again.".into()),
            );
            return;
        }
        if !self.post_picks(&key).is_empty() {
            self.confirm_post = Some(key);
        }
    }

    /// Posts, and takes the item out of the review queue without waiting for the forge.
    fn start_post(&mut self, key: String) -> Vec<Command> {
        let item = self.items.iter().find(|i| i.key() == key).cloned();
        let review = self.reviews.get(&key).cloned();
        let picks = self.post_picks(&key);
        let (Some(item), Some(review)) = (item, review) else {
            return Vec::new();
        };
        if picks.is_empty() {
            return Vec::new();
        }
        self.my_posts.insert(key.clone(), self.my_note_count(&item));
        self.posting.insert(key, Job::Running("starting".into()));
        self.rebuild();
        vec![Command::PostFindings {
            item: Box::new(item),
            review: Box::new(review),
            picks,
        }]
    }

    pub fn post_progress(&mut self, key: &str, stage: &str) {
        if let Some(Job::Running(current)) = self.posting.get_mut(key) {
            *current = stage.to_string();
        }
    }

    /// Marks the findings that were posted. When none were, the item goes back in the review
    /// queue. Results for a review that has since been replaced
    /// are dropped, since their indices point into the old findings.
    pub fn post_finished(
        &mut self,
        key: String,
        created: DateTime<Utc>,
        outcome: Vec<(usize, Result<(), String>)>,
    ) -> Vec<Command> {
        let errors: Vec<String> = outcome
            .iter()
            .filter_map(|(_, r)| r.as_ref().err().cloned())
            .collect();
        if errors.is_empty() {
            self.posting.remove(&key);
        } else {
            let failed = if errors.len() == outcome.len() {
                self.my_posts.remove(&key);
                self.rebuild();
                "Nothing was posted".to_string()
            } else {
                format!(
                    "{} of {} findings were not posted",
                    errors.len(),
                    outcome.len()
                )
            };
            self.posting
                .insert(key.clone(), Job::Failed(format!("{failed}: {}", errors[0])));
        }
        let Some(review) = self.reviews.get_mut(&key).filter(|r| r.created == created) else {
            return Vec::new();
        };
        for (index, result) in &outcome {
            if let (Ok(()), Some(finding)) = (result, review.findings.get_mut(*index)) {
                finding.posted = true;
            }
        }
        vec![Command::SaveReview(Box::new(review.clone()))]
    }

    /// Asks for confirmation before approving the open item, or the selected one on the board.
    fn request_approve(&mut self) {
        if matches!(self.approval, Some((_, Approval::Running))) {
            return;
        }
        let item = match self.focus {
            Pane::Detail => self.open_item(),
            Pane::Board => self.selected_item(),
        };
        self.confirm_approve = item.map(Item::key);
    }

    /// Votes, and takes the item out of the review queue without waiting for the forge.
    fn start_approve(&mut self, key: String) -> Vec<Command> {
        let Some(item) = self.items.iter().find(|i| i.key() == key).cloned() else {
            return Vec::new();
        };
        self.my_approvals.insert(key.clone(), item.head_sha.clone());
        self.approval = Some((key, Approval::Running));
        self.rebuild();
        vec![Command::Approve(Box::new(item))]
    }

    /// Records the vote and refreshes the board, so the item shows its new status. A failed vote
    /// puts the item back in the review queue.
    pub fn approve_finished(&mut self, key: String, result: Result<(), String>) -> Vec<Command> {
        match result {
            Ok(()) => {
                self.approval = Some((key, Approval::Done));
                self.refresh()
            }
            Err(e) => {
                self.my_approvals.remove(&key);
                self.approval = Some((key, Approval::Failed(e)));
                self.rebuild();
                Vec::new()
            }
        }
    }

    /// The threads on the item with `key` that can be resolved: the open ones, oldest first.
    /// `None` until the item's threads have loaded. A plain comment is not a thread.
    pub fn unresolved(&self, key: &str) -> Option<Vec<&Discussion>> {
        let open = |d: &&Discussion| !d.is_resolved() && d.status != ThreadStatus::Plain;
        Some(self.discussions.get(key)?.iter().filter(open).collect())
    }

    /// Opens the list of unresolved threads of the open item, or of the selected one on the
    /// board. On a thread that waits for your reply, that thread starts checked. The threads are
    /// fetched first when the board does not watch the item.
    fn request_resolve(&mut self) -> Vec<Command> {
        if matches!(self.resolving, Some((_, Resolving::Running(_)))) {
            return Vec::new();
        }
        let item = match self.focus {
            Pane::Detail => self.open_item(),
            Pane::Board => self.selected_item(),
        };
        let Some(item) = item.cloned() else {
            return Vec::new();
        };
        let key = item.key();
        if item.source == Source::Forgejo {
            // Saying so now is kinder than after the threads were picked.
            let why = "Forgejo's API cannot resolve a conversation. Resolve it on the PR's page.";
            self.resolving = Some((key, Resolving::Done(0, Some(why.into()))));
            return Vec::new();
        }
        let on_thread = match (self.focus, self.rows.get(self.cursor)) {
            (Pane::Board, Some(Row::Thread { discussion, .. })) => Some(discussion.clone()),
            _ => None,
        };
        let cursor = on_thread
            .as_ref()
            .and_then(|id| self.unresolved(&key)?.iter().position(|d| d.id == *id))
            .unwrap_or(0);
        self.resolve_pick = Some(ResolvePick {
            item: key.clone(),
            cursor,
            checked: on_thread.into_iter().collect(),
        });
        if self.discussions.contains_key(&key) || !self.discussions_loading.insert(key) {
            return Vec::new();
        }
        vec![Command::LoadDiscussions(Box::new(item))]
    }

    /// Takes a key for the open thread list. Returns `None` when no list is open.
    fn handle_resolve_key(&mut self, code: KeyCode) -> Option<Vec<Command>> {
        let mut pick = self.resolve_pick.take()?;
        let ids: Vec<String> = self
            .unresolved(&pick.item)
            .unwrap_or_default()
            .iter()
            .map(|d| d.id.clone())
            .collect();
        pick.cursor = pick.cursor.min(ids.len().saturating_sub(1));
        let ado = self
            .items
            .iter()
            .any(|i| i.key() == pick.item && i.source == Source::Ado);
        let resolution = match code {
            KeyCode::Enter | KeyCode::Char('y') => Some(Resolution::Fixed),
            // Only Azure DevOps tells a thread that will not be fixed from a fixed one.
            KeyCode::Char('w') if ado => Some(Resolution::WontFix),
            _ => None,
        };
        if resolution.is_some() && !self.discussions.contains_key(&pick.item) {
            // The threads are still loading, so there is nothing to resolve yet.
            self.resolve_pick = Some(pick);
            return Some(Vec::new());
        }
        if let Some(resolution) = resolution {
            // With nothing checked, the thread under the cursor is the one meant.
            let chosen: Vec<String> = match pick.checked.is_empty() {
                true => ids.get(pick.cursor).cloned().into_iter().collect(),
                false => ids
                    .into_iter()
                    .filter(|id| pick.checked.contains(id))
                    .collect(),
            };
            return Some(self.start_resolve(pick.item, chosen, resolution));
        }
        match code {
            KeyCode::Esc | KeyCode::Char('q' | 'x') => return Some(Vec::new()),
            KeyCode::Char('j') | KeyCode::Down => {
                pick.cursor = (pick.cursor + 1).min(ids.len().saturating_sub(1));
            }
            KeyCode::Char('k') | KeyCode::Up => pick.cursor = pick.cursor.saturating_sub(1),
            KeyCode::Char(' ') => {
                if let Some(id) = ids.get(pick.cursor)
                    && !pick.checked.remove(id)
                {
                    pick.checked.insert(id.clone());
                }
            }
            KeyCode::Char('a') => {
                let all = ids.iter().all(|id| pick.checked.contains(id));
                pick.checked = match all {
                    true => BTreeSet::new(),
                    false => ids.into_iter().collect(),
                };
            }
            _ => {}
        }
        self.resolve_pick = Some(pick);
        Some(Vec::new())
    }

    fn start_resolve(
        &mut self,
        key: String,
        threads: Vec<String>,
        resolution: Resolution,
    ) -> Vec<Command> {
        let item = self.items.iter().find(|i| i.key() == key).cloned();
        let (Some(item), false) = (item, threads.is_empty()) else {
            return Vec::new();
        };
        self.resolving = Some((key, Resolving::Running(threads.len())));
        vec![Command::ResolveThreads {
            item: Box::new(item),
            threads,
            resolution,
        }]
    }

    /// Marks the threads that were resolved, so the board and the list show them at once, and
    /// loads the item's threads and details again to show what the forge now has.
    pub fn resolve_finished(
        &mut self,
        key: String,
        resolution: Resolution,
        results: Vec<(String, Result<(), String>)>,
    ) -> Vec<Command> {
        let status = match resolution {
            Resolution::Fixed => ThreadStatus::Resolved,
            Resolution::WontFix => ThreadStatus::WontFix,
        };
        let done: HashSet<&str> = results
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(id, _)| id.as_str())
            .collect();
        for d in self.discussions.get_mut(&key).into_iter().flatten() {
            if done.contains(d.id.as_str()) {
                d.status = status;
            }
        }
        let error = results.iter().find_map(|(_, r)| r.clone().err());
        self.resolving = Some((key.clone(), Resolving::Done(done.len(), error)));
        self.rebuild();
        let Some(item) = self.items.iter().find(|i| i.key() == key).cloned() else {
            return Vec::new();
        };
        if done.is_empty() {
            return Vec::new();
        }
        let mut cmds = Vec::new();
        if self.discussions_loading.insert(key.clone()) {
            cmds.push(Command::LoadDiscussions(Box::new(item.clone())));
        }
        if self.details.contains_key(&key) {
            cmds.push(Command::LoadDetails(Box::new(item)));
        }
        cmds
    }

    pub fn selected_item(&self) -> Option<&Item> {
        match self.rows.get(self.cursor) {
            Some(Row::Item(i) | Row::Thread { item: i, .. }) => self.items.get(*i),
            _ => None,
        }
    }

    pub fn open_item(&self) -> Option<&Item> {
        let key = self.open.as_ref()?;
        self.items.iter().find(|i| &i.key() == key)
    }

    /// Whether a spinner is on screen: a source is loading, or a review or post runs.
    pub fn animating(&self) -> bool {
        let running =
            |jobs: &HashMap<String, Job>| jobs.values().any(|j| matches!(j, Job::Running(_)));
        !self.loading.is_empty()
            || running(&self.jobs)
            || running(&self.posting)
            || matches!(self.approval, Some((_, Approval::Running)))
    }

    pub fn count(&self, feed: &Feed) -> usize {
        self.items.iter().filter(|i| i.feed() == *feed).count()
    }

    pub fn mine_count(&self) -> usize {
        self.items.iter().filter(|i| self.is_mine(i)).count()
    }

    pub fn review_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| self.awaits_my_review(i))
            .count()
    }

    /// Unknown threads keep an item in the review queue.
    fn awaits_my_review(&self, item: &Item) -> bool {
        if self.handled_here(item) {
            return false;
        }
        let discussions = self
            .discussions
            .get(&item.key())
            .map_or(&[][..], Vec::as_slice);
        match self.me.get(&item.feed()) {
            Some(me) => item.awaits_my_review(me, discussions),
            None => item.status.awaits_review(),
        }
    }

    fn is_mine(&self, item: &Item) -> bool {
        self.me
            .get(&item.feed())
            .is_some_and(|me| item.involves(me))
    }

    fn matches(&self, item: &Item) -> bool {
        if self.mine_only && !self.is_mine(item) {
            return false;
        }
        if self.review_only && !self.awaits_my_review(item) {
            return false;
        }
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.to_lowercase();
        [
            &item.title,
            &item.author,
            &item.author_name,
            &item.repo,
            &item.group,
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&needle))
            || id_query(&needle).is_some_and(|digits| item.id.to_string().contains(digits))
    }

    fn selection(&self) -> Option<Selection> {
        self.row_selection(self.rows.get(self.cursor)?)
    }

    /// The selected row, plus the heading to fall back to if that row disappears.
    fn selection_with_group(&self) -> (Option<Selection>, Option<Selection>) {
        (self.selection(), self.fold_target().map(Fold::selection))
    }

    pub fn rebuild(&mut self) {
        let selection = self.selection_with_group();
        self.rebuild_keeping(selection);
    }

    fn rebuild_keeping(
        &mut self,
        (selection, selected_group): (Option<Selection>, Option<Selection>),
    ) {
        let mut groups: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
        let mut approvals: Vec<usize> = Vec::new();
        for (idx, item) in self.items.iter().enumerate() {
            if !self.matches(item) {
                continue;
            }
            if self.awaits_my_approval(item) {
                approvals.push(idx);
                continue;
            }
            let feed = item.feed();
            let Some(order) = self.feeds.iter().position(|f| *f == feed) else {
                continue;
            };
            groups
                .entry((order, item.group.clone()))
                .or_default()
                .push(idx);
        }

        let mut rows = Vec::new();
        if !approvals.is_empty() {
            rows.push(Row::Approvals {
                count: approvals.len(),
                folded: self.approvals_folded,
            });
            if !self.approvals_folded {
                approvals.sort_by_key(|i| std::cmp::Reverse(self.latest_note(&self.items[*i])));
                rows.extend(approvals.into_iter().map(Row::Item));
            }
        }
        let mut threads: Vec<(usize, &Discussion)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.matches(item))
            .flat_map(|(idx, item)| self.needs_me(item).into_iter().map(move |d| (idx, d)))
            .collect();
        threads.sort_by_key(|(_, d)| std::cmp::Reverse(d.last().map(|n| n.date)));
        if !threads.is_empty() {
            if !rows.is_empty() {
                rows.push(Row::Spacer);
            }
            rows.push(Row::Needs {
                count: threads.len(),
                folded: self.needs_folded,
            });
            if !self.needs_folded {
                rows.extend(threads.iter().map(|(idx, d)| Row::Thread {
                    item: *idx,
                    discussion: d.id.clone(),
                }));
            }
        }
        for (order, feed) in self.feeds.iter().enumerate() {
            let mut feed_groups = groups
                .range((order, String::new())..(order + 1, String::new()))
                .peekable();
            let show = feed_groups.peek().is_some()
                || self.loading.contains(feed)
                || self.errors.contains_key(feed);
            if !show {
                continue;
            }
            if !rows.is_empty() {
                rows.push(Row::Spacer);
            }
            rows.push(Row::Section(feed.clone()));
            for (n, ((_, name), members)) in feed_groups.enumerate() {
                if n > 0 {
                    rows.push(Row::Spacer);
                }
                let folded = self.folded.contains(&(feed.clone(), name.clone()));
                rows.push(Row::Group {
                    feed: feed.clone(),
                    name: name.clone(),
                    count: members.len(),
                    folded,
                });
                if !folded {
                    let mut members = members.clone();
                    members.sort_by(|a, b| self.items[*b].created.cmp(&self.items[*a].created));
                    rows.extend(members.into_iter().map(Row::Item));
                }
            }
        }
        self.rows = rows;

        let find = |sel: &Selection| {
            self.rows
                .iter()
                .position(|r| self.row_selection(r).as_ref() == Some(sel))
        };
        self.cursor = selection
            .as_ref()
            .and_then(find)
            .or_else(|| selected_group.as_ref().and_then(find))
            .unwrap_or_else(|| self.cursor.min(self.rows.len().saturating_sub(1)));
        if !self.selectable(self.cursor) {
            self.cursor = self.next_selectable(self.cursor, 1).unwrap_or(self.cursor);
        }
    }

    fn row_selection(&self, row: &Row) -> Option<Selection> {
        match row {
            Row::Approvals { .. } => Some(Selection::Approvals),
            Row::Needs { .. } => Some(Selection::Needs),
            Row::Thread { item, discussion } => Some(Selection::Thread(
                self.items[*item].key(),
                discussion.clone(),
            )),
            Row::Group { feed, name, .. } => Some(Selection::Group(feed.clone(), name.clone())),
            Row::Item(i) => Some(Selection::Item(self.items[*i].key())),
            Row::Section(_) | Row::Spacer => None,
        }
    }

    fn selectable(&self, idx: usize) -> bool {
        matches!(
            self.rows.get(idx),
            Some(
                Row::Approvals { .. }
                    | Row::Needs { .. }
                    | Row::Thread { .. }
                    | Row::Group { .. }
                    | Row::Item(_)
            )
        )
    }

    fn next_selectable(&self, from: usize, step: isize) -> Option<usize> {
        let mut idx = from as isize + step;
        while idx >= 0 && (idx as usize) < self.rows.len() {
            if self.selectable(idx as usize) {
                return Some(idx as usize);
            }
            idx += step;
        }
        None
    }

    fn move_by(&mut self, delta: isize) {
        let step = delta.signum();
        for _ in 0..delta.unsigned_abs() {
            match self.next_selectable(self.cursor, step) {
                Some(next) => self.cursor = next,
                None => break,
            }
        }
    }

    fn first_selectable(&self) -> Option<usize> {
        (0..self.rows.len()).find(|i| self.selectable(*i))
    }

    fn move_to_end(&mut self, end: bool) {
        let found = if end {
            (0..self.rows.len()).rev().find(|i| self.selectable(*i))
        } else {
            self.first_selectable()
        };
        if let Some(i) = found {
            self.cursor = i;
        }
    }

    /// The heading that folds the row under the cursor. An item moved up to wait for your
    /// approval folds that heading, not the group it was taken from.
    fn fold_target(&self) -> Option<Fold> {
        match self.rows.get(self.cursor)? {
            Row::Approvals { .. } => Some(Fold::Approvals),
            Row::Needs { .. } => Some(Fold::Needs),
            Row::Group { feed, name, .. } => Some(Fold::Group(feed.clone(), name.clone())),
            Row::Item(i) => {
                let item = self.items.get(*i)?;
                Some(if self.awaits_my_approval(item) {
                    Fold::Approvals
                } else {
                    Fold::Group(item.feed(), item.group.clone())
                })
            }
            Row::Thread { .. } | Row::Section(_) | Row::Spacer => None,
        }
    }

    /// Folds `target`, opens it, or toggles it when `fold` is `None`.
    fn set_fold(&mut self, target: Fold, fold: Option<bool>) {
        fn apply<T: Eq + std::hash::Hash>(set: &mut HashSet<T>, key: T, fold: Option<bool>) {
            if fold.unwrap_or(!set.contains(&key)) {
                set.insert(key);
            } else {
                set.remove(&key);
            }
        }
        match target {
            Fold::Approvals => self.approvals_folded = fold.unwrap_or(!self.approvals_folded),
            Fold::Needs => self.needs_folded = fold.unwrap_or(!self.needs_folded),
            Fold::Group(feed, name) => apply(&mut self.folded, (feed, name), fold),
        }
        self.rebuild();
    }

    fn on_heading(&self) -> bool {
        matches!(
            self.rows.get(self.cursor),
            Some(Row::Approvals { .. } | Row::Needs { .. } | Row::Group { .. })
        )
    }

    fn fold_current(&mut self, fold: Option<bool>) {
        if let Some(target) = self.fold_target() {
            self.set_fold(target, fold);
        }
    }

    fn fold_all(&mut self, fold: bool) {
        self.needs_folded = fold;
        self.approvals_folded = fold;
        self.folded = if fold {
            self.items
                .iter()
                .map(|i| (i.feed(), i.group.clone()))
                .collect()
        } else {
            HashSet::new()
        };
        self.rebuild();
    }

    fn scroll_detail(&mut self, delta: i32) {
        self.detail_scroll = (i32::from(self.detail_scroll) + delta).max(0) as u16;
    }

    fn open_selected(&mut self, view: View) -> Vec<Command> {
        let Some(item) = self.selected_item().cloned() else {
            return Vec::new();
        };
        let key = item.key();
        if self.open.as_ref() != Some(&key) {
            self.finding_cursor = 0;
            self.unresolved_only = true;
        }
        self.open = Some(key.clone());
        self.view = view;
        self.detail_scroll = 0;
        match self.details.get(&key) {
            Some(DetailState::Loaded(_) | DetailState::Loading) => Vec::new(),
            _ => {
                self.details.insert(key, DetailState::Loading);
                vec![Command::LoadDetails(Box::new(item))]
            }
        }
    }

    pub fn refresh(&mut self) -> Vec<Command> {
        self.start_refresh(Instant::now(), false)
    }

    /// When the next timed refresh is due. `None` while a refresh runs or when timed refresh is
    /// off, so the caller never waits on a deadline that has already passed.
    pub fn refresh_due_at(&self) -> Option<Instant> {
        if !self.loading.is_empty() {
            return None;
        }
        Some(self.refresh_started? + self.refresh_interval?)
    }

    /// Starts a timed refresh once it is due. The open item's details stay on screen until the
    /// new ones arrive, so the pane does not blank while you read it.
    pub fn refresh_if_due(&mut self, now: Instant) -> Vec<Command> {
        match self.refresh_due_at() {
            Some(due) if due <= now => self.start_refresh(now, true),
            _ => Vec::new(),
        }
    }

    fn start_refresh(&mut self, now: Instant, keep_open: bool) -> Vec<Command> {
        self.refresh_started = Some(now);
        self.loading = self.feeds.iter().cloned().collect();
        self.rebuild();
        let open = self.open.clone();
        self.details.retain(|key, state| {
            matches!(state, DetailState::Loading)
                || (keep_open
                    && open.as_ref() == Some(key)
                    && matches!(state, DetailState::Loaded(_)))
        });
        let mut cmds = vec![Command::Refresh];
        if let Some(item) = self.open_item().cloned() {
            self.details
                .entry(item.key())
                .or_insert(DetailState::Loading);
            cmds.push(Command::LoadDetails(Box::new(item)));
        }
        cmds
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<Command> {
        if self.show_help {
            self.show_help = false;
            return Vec::new();
        }
        let mut cmds = match self.mode {
            Mode::Filter => {
                self.handle_filter_key(key);
                Vec::new()
            }
            Mode::Normal => self.handle_normal_key(key),
        };
        cmds.extend(self.follow_cursor());
        cmds
    }

    /// Shows the item under the board cursor in the detail pane.
    fn follow_cursor(&mut self) -> Vec<Command> {
        if self.focus != Pane::Board
            || self.confirm_approve.is_some()
            || self.confirm_post.is_some()
            || self.resolve_pick.is_some()
        {
            return Vec::new();
        }
        match self.selected_item() {
            Some(item) if self.open.as_ref() != Some(&item.key()) => {
                self.open_selected(View::Details)
            }
            _ => Vec::new(),
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::Backspace => {
                self.filter.pop();
            }
            KeyCode::Char(c) => self.filter.push(c),
            _ => return,
        }
        self.rebuild();
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Vec<Command> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if !matches!(self.approval, Some((_, Approval::Running))) {
            self.approval = None;
        }
        if !matches!(self.resolving, Some((_, Resolving::Running(_)))) {
            self.resolving = None;
        }
        if let Some(cmds) = self.handle_resolve_key(key.code) {
            return cmds;
        }
        if let Some(approve_key) = self.confirm_approve.take() {
            return match key.code {
                KeyCode::Char('y') => self.start_approve(approve_key),
                _ => Vec::new(),
            };
        }
        if let Some(post_key) = self.confirm_post.take() {
            return match key.code {
                KeyCode::Char('y') => self.start_post(post_key),
                _ => Vec::new(),
            };
        }
        if let Some(prefix) = self.pending.take() {
            match (prefix, key.code) {
                ('g', KeyCode::Char('g')) => match self.focus {
                    Pane::Board => self.move_to_end(false),
                    Pane::Detail => {
                        self.finding_cursor = 0;
                        self.detail_scroll = 0;
                    }
                },
                ('z', KeyCode::Char('a')) => self.fold_current(None),
                ('z', KeyCode::Char('c')) => self.fold_current(Some(true)),
                ('z', KeyCode::Char('o')) => self.fold_current(Some(false)),
                ('z', KeyCode::Char('M')) => self.fold_all(true),
                ('z', KeyCode::Char('R')) => self.fold_all(false),
                _ => {}
            }
            return Vec::new();
        }

        if self.focus == Pane::Detail && self.view == View::Findings {
            if let Some(cmds) = self.handle_findings_key(key.code) {
                return cmds;
            }
        }

        let half = (self.page / 2).max(1) as isize;
        match key.code {
            KeyCode::Char('d') if ctrl => self.motion(half),
            KeyCode::Char('u') if ctrl => self.motion(-half),
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.show_help = true,
            KeyCode::Char('j') | KeyCode::Down => self.motion(1),
            KeyCode::Char('k') | KeyCode::Up => self.motion(-1),
            KeyCode::Char('J') => self.scroll_detail(1),
            KeyCode::Char('K') => self.scroll_detail(-1),
            KeyCode::Char('G') => match self.focus {
                Pane::Board => self.move_to_end(true),
                Pane::Detail => self.detail_scroll = u16::MAX / 2,
            },
            KeyCode::Char(c @ ('g' | 'z')) => self.pending = Some(c),
            KeyCode::Char(' ') | KeyCode::Enter if self.on_heading() => self.fold_current(None),
            KeyCode::Enter => {
                let cmds = self.open_selected(View::Details);
                if self.open.is_some() {
                    self.focus = Pane::Detail;
                }
                return cmds;
            }
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Pane::Board if self.open.is_some() => Pane::Detail,
                    _ => Pane::Board,
                }
            }
            KeyCode::Char('h') | KeyCode::Left => self.focus = Pane::Board,
            KeyCode::Char('l') | KeyCode::Right if self.open.is_some() => self.focus = Pane::Detail,
            KeyCode::Char('/') => {
                self.mode = Mode::Filter;
                self.focus = Pane::Board;
            }
            KeyCode::Esc => {
                if self.focus == Pane::Detail {
                    self.focus = Pane::Board;
                } else if !self.filter.is_empty() {
                    self.filter.clear();
                    self.rebuild();
                }
            }
            KeyCode::Char('m') => {
                self.mine_only = !self.mine_only;
                self.rebuild();
            }
            KeyCode::Char('w') => {
                self.review_only = !self.review_only;
                self.rebuild();
            }
            KeyCode::Char('u') => {
                self.unresolved_only = !self.unresolved_only;
                self.detail_scroll = 0;
            }
            KeyCode::Char('o') => {
                let url = match self.focus {
                    Pane::Detail => self.open_item(),
                    Pane::Board => self.selected_item(),
                }
                .map(|i| i.web_url.clone());
                return url.map(Command::OpenUrl).into_iter().collect();
            }
            KeyCode::Char('R') => return self.refresh(),
            KeyCode::Char('A') => self.request_approve(),
            KeyCode::Char('x') => return self.request_resolve(),
            KeyCode::Char('r') => {
                let mut cmds = Vec::new();
                if self.focus == Pane::Board {
                    if self.selected_item().is_none() {
                        return cmds;
                    }
                    cmds = self.open_selected(View::Findings);
                }
                self.view = View::Findings;
                if let Some(item) = self.open_item().cloned() {
                    cmds.extend(self.start_review(item));
                }
                return cmds;
            }
            KeyCode::Char('d') => {
                let mut cmds = Vec::new();
                if self.focus == Pane::Board {
                    if self.selected_item().is_none() {
                        return cmds;
                    }
                    cmds = self.open_selected(View::Details);
                }
                self.view = View::Details;
                if let Some(item) = self.open_item().cloned() {
                    if item.status == Status::CiFailed {
                        cmds.extend(self.start_diagnosis(item));
                    }
                }
                return cmds;
            }
            KeyCode::Char('f') => match self.focus {
                Pane::Board => {
                    let cmds = self.open_selected(View::Findings);
                    if self.open.is_some() {
                        self.focus = Pane::Detail;
                    }
                    return cmds;
                }
                Pane::Detail => {
                    self.view = match self.view {
                        View::Details => View::Findings,
                        View::Findings => View::Details,
                    };
                    self.detail_scroll = 0;
                }
            },
            _ => {}
        }
        Vec::new()
    }

    /// Keys that act on the findings list. Returns `None` for keys the normal handler owns.
    fn handle_findings_key(&mut self, code: KeyCode) -> Option<Vec<Command>> {
        let key = self.open.clone()?;
        let count = self.reviews.get(&key).map_or(0, |r| r.findings.len());
        let review = self.reviews.get_mut(&key);
        match code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.finding_cursor = (self.finding_cursor + 1).min(count.saturating_sub(1));
                self.detail_scroll = 0;
                Some(Vec::new())
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.finding_cursor = self.finding_cursor.saturating_sub(1);
                self.detail_scroll = 0;
                Some(Vec::new())
            }
            KeyCode::Char('G') => {
                self.finding_cursor = count.saturating_sub(1);
                self.detail_scroll = 0;
                Some(Vec::new())
            }
            KeyCode::Char(' ') => {
                let review = review?;
                let finding = review.findings.get_mut(self.finding_cursor)?;
                finding.selected = !finding.selected;
                Some(vec![Command::SaveReview(Box::new(review.clone()))])
            }
            KeyCode::Char('a') => {
                let review = review?;
                let all = review.findings.iter().all(|f| f.selected);
                review.findings.iter_mut().for_each(|f| f.selected = !all);
                Some(vec![Command::SaveReview(Box::new(review.clone()))])
            }
            KeyCode::Char(c @ '1'..='3') => {
                let review = review?;
                let severity = Severity::ALL[usize::from(c as u8 - b'1')];
                let all = review
                    .findings
                    .iter()
                    .filter(|f| f.severity == severity)
                    .all(|f| f.selected);
                review
                    .findings
                    .iter_mut()
                    .filter(|f| f.severity == severity)
                    .for_each(|f| f.selected = !all);
                Some(vec![Command::SaveReview(Box::new(review.clone()))])
            }
            KeyCode::Char('p') => {
                self.request_post();
                Some(Vec::new())
            }
            _ => None,
        }
    }

    fn motion(&mut self, delta: isize) {
        match self.focus {
            Pane::Board => self.move_by(delta),
            Pane::Detail => self.scroll_detail(delta as i32),
        }
    }
}

/// The digits of a lowercased filter that names an ID, as in `183267`, `!1405`, `#12` or `PR 12`.
fn id_query(needle: &str) -> Option<&str> {
    let trimmed = needle.trim();
    let digits = trimmed
        .strip_prefix(['!', '#'])
        .or_else(|| trimmed.strip_prefix("pr"))
        .unwrap_or(trimmed)
        .trim_start();
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Finding, Status};
    use chrono::TimeZone;

    fn item(source: Source, group: &str, id: u64, author: &str, day: u32) -> Item {
        Item {
            source,
            instance: None,
            id,
            project_id: None,
            repo: "repo".into(),
            group: group.into(),
            title: format!("Change {id}"),
            author: author.into(),
            author_name: author.into(),
            reviewers: Vec::new(),
            approved_by: Vec::new(),
            status: Status::Active,
            source_branch: "b".into(),
            target_branch: "master".into(),
            description: String::new(),
            web_url: format!("https://example/{id}"),
            head_sha: None,
            created: Utc.with_ymd_and_hms(2026, 10, day, 0, 0, 0).unwrap(),
        }
    }

    fn sample() -> App {
        App::new(vec![
            item(Source::GitLab, "parser", 1405, "pat", 30),
            item(Source::Ado, "Core Library", 10, "jdoe", 1),
            item(Source::Ado, "API", 11, "pat", 2),
            item(Source::Ado, "Core Library", 12, "asmith", 3),
        ])
    }

    fn press(app: &mut App, keys: &str) -> Vec<Command> {
        keys.chars()
            .flat_map(|c| {
                let code = match c {
                    '\n' => KeyCode::Enter,
                    '\x1b' => KeyCode::Esc,
                    '\t' => KeyCode::Tab,
                    c => KeyCode::Char(c),
                };
                app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
            })
            .collect()
    }

    fn describe(app: &App) -> Vec<String> {
        app.rows
            .iter()
            .map(|r| match r {
                Row::Spacer => String::new(),
                Row::Approvals { count, folded } => {
                    format!("{} to approve {count}", if *folded { "+" } else { "-" })
                }
                Row::Section(s) => format!("# {}", s.label()),
                Row::Group {
                    name,
                    count,
                    folded,
                    ..
                } => {
                    format!("{} {name} {count}", if *folded { "+" } else { "-" })
                }
                Row::Item(i) => format!("  {}", app.items[*i].id),
                Row::Needs { count, folded } => {
                    format!("{} needs me {count}", if *folded { "+" } else { "-" })
                }
                Row::Thread { item, discussion } => {
                    format!("  {} {discussion}", app.items[*item].id)
                }
            })
            .collect()
    }

    fn review_of(key: &str, severities: &[Severity]) -> Review {
        Review {
            key: key.into(),
            head_sha: "h".into(),
            base_sha: "b".into(),
            created: Utc::now(),
            findings: severities
                .iter()
                .map(|s| Finding {
                    severity: *s,
                    file: None,
                    line: None,
                    title: String::new(),
                    body: String::new(),
                    inline: false,
                    selected: *s != Severity::Low,
                    posted: false,
                })
                .collect(),
        }
    }

    fn reviewed_ids(cmds: &[Command]) -> Vec<u64> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::RunReview(i) => Some(i.id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reviews_run_at_most_max_parallel_and_queue_the_rest() {
        let mut app = sample();
        app.max_parallel = 2;
        let items: Vec<Item> = app.items.clone();
        let mut started = Vec::new();
        for item in &items[..3] {
            started.extend(reviewed_ids(&app.start_review(item.clone())));
        }
        assert_eq!(started, [1405, 10]);
        assert!(
            app.start_review(items[0].clone()).is_empty(),
            "already running"
        );
        assert_eq!(app.jobs[&items[2].key()], Job::Queued);

        let next = app.review_finished(items[0].key(), Err("boom".into()));
        assert_eq!(reviewed_ids(&next), [11]);
        assert_eq!(app.jobs[&items[0].key()], Job::Failed("boom".into()));

        let done = review_of(&items[1].key(), &[Severity::High]);
        assert!(app.review_finished(items[1].key(), Ok(done)).is_empty());
        assert!(!app.jobs.contains_key(&items[1].key()));
        assert_eq!(app.reviews[&items[1].key()].findings.len(), 1);
        assert_eq!(
            reviewed_ids(&app.start_review(items[0].clone())),
            [1405],
            "a failed review can be retried"
        );
    }

    #[test]
    fn r_on_the_board_opens_findings_and_starts_a_review() {
        let mut app = sample();
        assert!(press(&mut app, "r").is_empty(), "a group row has no item");
        let cmds = press(&mut app, "jr");
        assert_eq!(reviewed_ids(&cmds), [11]);
        assert!(cmds.iter().any(|c| matches!(c, Command::LoadDetails(_))));
        assert_eq!(app.open.as_deref(), Some("ado-repo-11"));
        assert_eq!(app.view, View::Findings);
        assert_eq!(app.focus, Pane::Board);
        press(&mut app, "\n");
        assert_eq!(app.view, View::Details);

        let mut app = sample();
        press(&mut app, "j\nhk");
        assert!(
            press(&mut app, "r").is_empty(),
            "a group row does not review the open item"
        );
    }

    fn failed(id: u64) -> Item {
        Item {
            status: Status::CiFailed,
            ..item(Source::GitLab, "parser", id, "pat", 30)
        }
    }

    fn diagnosed_ids(cmds: &[Command]) -> Vec<u64> {
        cmds.iter()
            .filter_map(|c| match c {
                Command::Diagnose(i) => Some(i.id),
                _ => None,
            })
            .collect()
    }

    fn select(app: &mut App, id: u64) {
        press(app, "gg");
        for _ in 0..10 {
            if app.selected_item().is_some_and(|i| i.id == id) {
                return;
            }
            press(app, "j");
        }
        panic!("item {id} is not on the board");
    }

    #[test]
    fn d_diagnoses_only_failed_ci_and_only_once_at_a_time() {
        let mut app = App::new(vec![
            failed(1405),
            item(Source::GitLab, "parser", 1406, "pat", 29),
        ]);
        select(&mut app, 1406);
        assert!(
            diagnosed_ids(&press(&mut app, "d")).is_empty(),
            "an item whose CI did not fail is not diagnosed"
        );
        select(&mut app, 1405);
        assert_eq!(diagnosed_ids(&press(&mut app, "d")), [1405]);
        assert!(
            diagnosed_ids(&press(&mut app, "d")).is_empty(),
            "a second press while the diagnosis runs starts nothing"
        );
        assert_eq!(app.view, View::Details);
    }

    #[test]
    fn a_failed_ado_build_seen_in_details_enables_d_and_survives_a_refresh() {
        let ado = |id| item(Source::Ado, "Core Library", id, "jdoe", 1);
        let draft = Item {
            status: Status::Draft,
            ..ado(21)
        };
        let mut app = App::new(vec![ado(20), draft.clone()]);
        select(&mut app, 20);
        assert!(diagnosed_ids(&press(&mut app, "d")).is_empty());

        app.ci_loaded(ado(20).key(), true);
        app.ci_loaded(draft.key(), true);
        let status = |app: &App, id| app.items.iter().find(|i| i.id == id).unwrap().status;
        assert_eq!(status(&app, 20), Status::CiFailed);
        assert_eq!(status(&app, 21), Status::Draft, "a draft stays a draft");
        assert_eq!(diagnosed_ids(&press(&mut app, "d")), [20]);

        app.set_items(&Feed::single(Source::Ado), vec![ado(20), draft.clone()]);
        assert_eq!(
            status(&app, 20),
            Status::CiFailed,
            "a refresh keeps the failure"
        );

        app.ci_loaded(ado(20).key(), false);
        app.set_items(&Feed::single(Source::Ado), vec![ado(20), draft]);
        assert_eq!(
            status(&app, 20),
            Status::Active,
            "a passing build clears it"
        );
    }

    #[test]
    fn a_failed_diagnosis_can_be_retried_and_a_finished_one_is_kept() {
        use crate::model::{Cause, Diagnosis};

        let item = failed(1405);
        let key = item.key();
        let mut app = App::new(vec![item]);
        select(&mut app, 1405);
        press(&mut app, "d");

        app.diagnosis_finished(key.clone(), Err("glab failed".into()));
        assert!(
            matches!(app.diagnosing.get(&key), Some(Job::Failed(e)) if e == "glab failed"),
            "the error is kept for the detail pane"
        );
        assert_eq!(
            diagnosed_ids(&press(&mut app, "d")),
            [1405],
            "a failed diagnosis can run again"
        );

        let diagnosis = Diagnosis {
            key: key.clone(),
            head_sha: "abc".into(),
            created: Utc::now(),
            jobs: vec!["unit".into()],
            cause: Cause::Trivial {
                summary: "Lint failed.".into(),
            },
        };
        app.diagnosis_finished(key.clone(), Ok(diagnosis.clone()));
        assert_eq!(app.diagnoses.get(&key), Some(&diagnosis));
        assert!(!app.diagnosing.contains_key(&key));
    }

    #[test]
    fn findings_keys_move_and_toggle_selection() {
        let mut app = sample();
        let key = "ado-repo-11".to_string();
        app.reviews.insert(
            key.clone(),
            review_of(
                &key,
                &[
                    Severity::High,
                    Severity::Medium,
                    Severity::Low,
                    Severity::Low,
                ],
            ),
        );
        press(&mut app, "jf");
        assert_eq!((app.focus, app.view), (Pane::Detail, View::Findings));
        let selected = |app: &App| -> Vec<bool> {
            app.reviews[&key]
                .findings
                .iter()
                .map(|f| f.selected)
                .collect()
        };

        let cmds = press(&mut app, "j ");
        assert!(matches!(cmds.as_slice(), [Command::SaveReview(r)] if !r.findings[1].selected));
        assert_eq!(selected(&app), [true, false, false, false]);
        press(&mut app, "3");
        assert_eq!(selected(&app), [true, false, true, true]);
        press(&mut app, "3");
        assert_eq!(selected(&app), [true, false, false, false]);
        press(&mut app, "a");
        assert_eq!(selected(&app), [true; 4]);
        press(&mut app, "a");
        assert_eq!(selected(&app), [false; 4]);

        press(&mut app, "jjjjj");
        assert_eq!(app.finding_cursor, 3);
        press(&mut app, "gg");
        assert_eq!(app.finding_cursor, 0);
        press(&mut app, "f");
        assert_eq!(app.view, View::Details);
        assert_eq!(
            app.reviews[&key].findings.len(),
            4,
            "toggling views keeps findings"
        );
    }

    fn post_picks_of(cmds: &[Command]) -> Option<Vec<usize>> {
        match cmds {
            [Command::PostFindings { picks, .. }] => Some(picks.clone()),
            _ => None,
        }
    }

    fn app_with_findings() -> (App, String) {
        let mut app = sample();
        let key = "ado-repo-11".to_string();
        let mut review = review_of(&key, &[Severity::High, Severity::Medium, Severity::Low]);
        review.findings[1].posted = true;
        app.reviews.insert(key.clone(), review);
        press(&mut app, "jf");
        (app, key)
    }

    #[test]
    fn p_asks_first_and_y_posts_only_checked_unposted_findings() {
        let (mut app, key) = app_with_findings();
        assert!(
            press(&mut app, "p").is_empty(),
            "nothing is posted before y"
        );
        assert_eq!(app.confirm_post.as_deref(), Some(key.as_str()));
        let cmds = press(&mut app, "y");
        assert_eq!(post_picks_of(&cmds), Some(vec![0]));
        assert_eq!(app.confirm_post, None);
        assert!(matches!(app.posting.get(&key), Some(Job::Running(_))));
        assert!(
            press(&mut app, "py").is_empty(),
            "a post already running is left alone"
        );
    }

    fn approved_key(cmds: &[Command]) -> Option<String> {
        cmds.iter().find_map(|c| match c {
            Command::Approve(item) => Some(item.key()),
            _ => None,
        })
    }

    #[test]
    fn shift_a_asks_first_and_only_y_approves_the_selected_item() {
        let mut app = sample();
        press(&mut app, "j");
        let key = app.selected_item().unwrap().key();
        assert!(
            press(&mut app, "A").is_empty(),
            "nothing is approved before y"
        );
        assert_eq!(app.confirm_approve.as_deref(), Some(key.as_str()));
        let cursor = app.cursor;
        assert_eq!(approved_key(&press(&mut app, "j")), None);
        assert_eq!(app.confirm_approve, None);
        assert_eq!(app.cursor, cursor, "the cancelling key does nothing else");
        assert_eq!(approved_key(&press(&mut app, "Aa")), None);
        assert_eq!(approved_key(&press(&mut app, "Ay")), Some(key.clone()));
        assert_eq!(app.approval, Some((key, Approval::Running)));
        assert!(
            press(&mut app, "A").is_empty() && app.confirm_approve.is_none(),
            "an approval already running is left alone"
        );
    }

    /// An app with `open` open threads on the first Azure DevOps PR, which the cursor is on.
    fn app_with_threads(open: &[&str]) -> (App, String) {
        let mut app = sample();
        select(&mut app, 10);
        let key = app.selected_item().unwrap().key();
        let mut threads: Vec<Discussion> = open
            .iter()
            .enumerate()
            .map(|(hour, id)| discussion(id, &["pat"], hour as u32))
            .collect();
        let mut resolved = discussion("done", &["pat"], 9);
        resolved.status = ThreadStatus::Resolved;
        let mut plain = discussion("plain", &["pat"], 10);
        plain.status = ThreadStatus::Plain;
        threads.extend([resolved, plain]);
        app.discussions.insert(key.clone(), threads);
        (app, key)
    }

    fn resolved_threads(cmds: &[Command]) -> Option<(Vec<String>, Resolution)> {
        cmds.iter().find_map(|c| match c {
            Command::ResolveThreads {
                threads,
                resolution,
                ..
            } => Some((threads.clone(), *resolution)),
            _ => None,
        })
    }

    #[test]
    fn x_lists_only_the_unresolved_threads_and_enter_resolves_the_checked_ones() {
        let (mut app, key) = app_with_threads(&["t1", "t2", "t3"]);
        assert!(press(&mut app, "x").is_empty(), "the threads are loaded");
        let listed: Vec<&str> = app
            .unresolved(&key)
            .unwrap()
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(
            listed,
            ["t1", "t2", "t3"],
            "no resolved thread or plain comment"
        );

        // Check the second and third, then uncheck the third.
        press(&mut app, "j j  ");
        let cmds = press(&mut app, "\n");
        assert_eq!(
            resolved_threads(&cmds),
            Some((vec!["t2".to_string()], Resolution::Fixed))
        );
        assert!(app.resolve_pick.is_none());
        assert_eq!(app.resolving, Some((key, Resolving::Running(1))));
    }

    #[test]
    fn with_nothing_checked_enter_resolves_the_thread_under_the_cursor_and_a_checks_all() {
        let (mut app, _) = app_with_threads(&["t1", "t2"]);
        let cmds = press(&mut app, "xj\n");
        assert_eq!(resolved_threads(&cmds).unwrap().0, ["t2"]);

        let (mut app, _) = app_with_threads(&["t1", "t2"]);
        let cmds = press(&mut app, "xaw");
        assert_eq!(
            resolved_threads(&cmds),
            Some((
                vec!["t1".to_string(), "t2".to_string()],
                Resolution::WontFix
            )),
            "w closes an Azure DevOps thread as won't fix"
        );

        let (mut app, _) = app_with_threads(&["t1", "t2"]);
        assert!(
            press(&mut app, "xaa\x1b").is_empty(),
            "a twice unchecks, and esc closes"
        );
        assert!(app.resolve_pick.is_none() && app.resolving.is_none());
        assert!(press(&mut app, "xq").is_empty());
        assert!(!app.quit, "q closes the list and does not quit");
    }

    #[test]
    fn w_resolves_nothing_where_the_forge_has_no_wont_fix() {
        let mut app = sample();
        select(&mut app, 1405);
        let key = app.selected_item().unwrap().key();
        app.discussions
            .insert(key, vec![discussion("t1", &["pat"], 1)]);
        assert!(press(&mut app, "xw").is_empty());
        assert!(app.resolve_pick.is_some(), "the list stays open");
        assert!(
            resolved_threads(&press(&mut app, "y")).is_some(),
            "y resolves as Enter does"
        );
    }

    #[test]
    fn x_fetches_the_threads_of_an_item_the_board_does_not_watch() {
        let mut app = sample();
        select(&mut app, 10);
        let key = app.selected_item().unwrap().key();
        let cmds = press(&mut app, "x");
        assert!(matches!(cmds.as_slice(), [Command::LoadDiscussions(i)] if i.key() == key));
        assert_eq!(app.unresolved(&key), None, "the list says it is loading");
        assert!(press(&mut app, "\n").is_empty());
        assert!(app.resolve_pick.is_some(), "Enter waits for the threads");

        app.discussions_loaded(key.clone(), Err("no network".into()));
        assert!(app.resolve_pick.is_none());
        assert_eq!(
            app.resolving,
            Some((key, Resolving::Done(0, Some("no network".into()))))
        );
    }

    #[test]
    fn resolved_threads_leave_the_list_at_once_and_the_item_is_loaded_again() {
        let (mut app, key) = app_with_threads(&["t1", "t2", "t3"]);
        press(&mut app, "\n");
        press(&mut app, "xa\n");
        let results = vec![
            ("t1".to_string(), Ok(())),
            ("t2".to_string(), Err("denied".to_string())),
            ("t3".to_string(), Ok(())),
        ];
        let cmds = app.resolve_finished(key.clone(), Resolution::Fixed, results);
        let left: Vec<&str> = app
            .unresolved(&key)
            .unwrap()
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(left, ["t2"]);
        assert_eq!(
            app.resolving,
            Some((key.clone(), Resolving::Done(2, Some("denied".into()))))
        );
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::LoadDiscussions(_)))
        );
        assert!(cmds.iter().any(|c| matches!(c, Command::LoadDetails(_))));
        press(&mut app, "j");
        assert_eq!(app.resolving, None, "the result clears on the next key");

        let failed = vec![("t2".to_string(), Err("denied".to_string()))];
        assert!(
            app.resolve_finished(key, Resolution::Fixed, failed)
                .is_empty()
        );
    }

    #[test]
    fn x_on_a_forgejo_pr_says_its_threads_cannot_be_resolved() {
        let mut app = App::new(vec![item(Source::Forgejo, "repo", 7, "pat", 1)]);
        app.open = Some(app.items[0].key());
        app.focus = Pane::Detail;
        assert!(press(&mut app, "x").is_empty());
        assert!(app.resolve_pick.is_none());
        let said = format!("{:?}", app.resolving);
        assert!(said.contains("cannot resolve a conversation"), "{said}");
    }

    #[test]
    fn shift_a_on_a_group_row_asks_nothing() {
        let mut app = sample();
        assert!(app.selected_item().is_none());
        press(&mut app, "A");
        assert_eq!(app.confirm_approve, None);
    }

    fn finish_loading(app: &mut App) {
        for feed in default_feeds() {
            let items = app
                .items
                .iter()
                .filter(|i| i.feed() == feed)
                .cloned()
                .collect();
            app.set_items(&feed, items);
        }
    }

    #[test]
    fn a_timed_refresh_waits_for_the_interval_and_for_the_last_refresh_to_finish() {
        let mut app = sample();
        app.refresh_interval = Some(Duration::from_secs(300));
        let start = Instant::now();
        app.start_refresh(start, false);
        assert_eq!(app.refresh_due_at(), None, "a refresh is still loading");
        assert!(
            app.refresh_if_due(start + Duration::from_secs(600))
                .is_empty()
        );

        finish_loading(&mut app);
        let due = start + Duration::from_secs(300);
        assert_eq!(app.refresh_due_at(), Some(due));
        assert!(app.refresh_if_due(due - Duration::from_secs(1)).is_empty());
        assert_eq!(app.refresh_if_due(due), vec![Command::Refresh]);
        assert_eq!(app.loading.len(), default_feeds().len());

        finish_loading(&mut app);
        assert_eq!(app.refresh_due_at(), Some(due + Duration::from_secs(300)));
    }

    #[test]
    fn a_manual_refresh_restarts_the_timer() {
        let mut app = sample();
        app.refresh_interval = Some(Duration::from_secs(300));
        let before = Instant::now();
        press(&mut app, "R");
        finish_loading(&mut app);
        assert!(app.refresh_due_at().unwrap() >= before + Duration::from_secs(300));
    }

    #[test]
    fn timed_refresh_is_off_without_an_interval() {
        let mut app = sample();
        app.start_refresh(Instant::now(), false);
        finish_loading(&mut app);
        assert_eq!(app.refresh_due_at(), None);
        assert!(
            app.refresh_if_due(Instant::now() + Duration::from_secs(86_400))
                .is_empty()
        );
    }

    #[test]
    fn a_timed_refresh_keeps_the_open_details_on_screen_while_they_reload() {
        let mut app = sample();
        app.refresh_interval = Some(Duration::from_secs(300));
        press(&mut app, "j\n");
        let key = app.open.clone().unwrap();
        app.set_details(
            key.clone(),
            DetailState::Loaded(Details {
                description: String::new(),
                comments: Vec::new(),
            }),
        );
        let start = Instant::now();
        app.start_refresh(start, false);
        finish_loading(&mut app);
        app.set_details(
            key.clone(),
            DetailState::Loaded(Details {
                description: String::new(),
                comments: Vec::new(),
            }),
        );

        let cmds = app.refresh_if_due(start + Duration::from_secs(300));
        assert!(matches!(
            app.details.get(&key),
            Some(DetailState::Loaded(_))
        ));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::LoadDetails(i) if i.key() == key))
        );

        let cmds = app.refresh();
        assert!(matches!(app.details.get(&key), Some(DetailState::Loading)));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::LoadDetails(i) if i.key() == key))
        );
    }

    #[test]
    fn a_finished_approval_refreshes_and_clears_on_the_next_key() {
        let mut app = sample();
        press(&mut app, "j");
        let key = app.selected_item().unwrap().key();
        press(&mut app, "Ay");
        let cmds = app.approve_finished(key.clone(), Ok(()));
        assert!(cmds.contains(&Command::Refresh));
        assert_eq!(app.approval, Some((key.clone(), Approval::Done)));
        press(&mut app, "j");
        assert_eq!(app.approval, None);
        press(&mut app, "kAy");
        let cmds = app.approve_finished(key.clone(), Err("denied".into()));
        assert!(cmds.is_empty());
        assert_eq!(app.approval, Some((key, Approval::Failed("denied".into()))));
    }

    /// The review queue with item 12, at commit `one`, selected and approved.
    fn app_approving_in_the_queue() -> App {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        for item in &mut app.items {
            item.head_sha = Some("one".into());
        }
        press(&mut app, "w");
        select(&mut app, 12);
        assert_eq!(approved_key(&press(&mut app, "A")), None);
        assert!(item_ids(&app).contains(&12), "it stays until y");
        press(&mut app, "y");
        app
    }

    fn relisted(app: &mut App, change: impl Fn(&mut Item)) {
        let mut items: Vec<Item> = app
            .items
            .iter()
            .filter(|i| i.source == Source::Ado)
            .cloned()
            .collect();
        items.iter_mut().filter(|i| i.id == 12).for_each(change);
        app.set_items(&Feed::single(Source::Ado), items);
    }

    #[test]
    fn an_approved_item_leaves_the_review_queue_at_once_and_stays_out() {
        let mut app = app_approving_in_the_queue();
        assert!(!item_ids(&app).contains(&12));
        assert_eq!(app.review_count(), 3);
        assert_ne!(app.selected_item().map(|i| i.id), Some(12));

        relisted(&mut app, |_| {});
        assert!(
            !item_ids(&app).contains(&12),
            "a list begun before the vote does not bring it back"
        );
        app.approve_finished("ado-repo-12".into(), Ok(()));
        relisted(&mut app, |i| i.approved_by = vec!["pat".into()]);
        assert!(!item_ids(&app).contains(&12));
        relisted(&mut app, |i| i.approved_by.clear());
        assert!(
            item_ids(&app).contains(&12),
            "a vote the forge listed and then reset needs me again"
        );
    }

    #[test]
    fn new_commits_after_my_approval_put_the_item_back_in_the_queue() {
        let mut app = app_approving_in_the_queue();
        relisted(&mut app, |i| i.head_sha = Some("two".into()));
        assert!(item_ids(&app).contains(&12));
    }

    #[test]
    fn a_failed_approval_puts_the_item_back_in_the_queue() {
        let mut app = app_approving_in_the_queue();
        app.approve_finished("ado-repo-12".into(), Err("denied".into()));
        assert!(item_ids(&app).contains(&12));
    }

    #[test]
    fn approving_takes_an_item_out_of_to_approve_at_once() {
        let mut app = app_with_categories();
        select(&mut app, 12);
        press(&mut app, "Ay");
        assert!(!describe(&app).contains(&"- to approve 1".to_string()));
        assert!(item_ids(&app).contains(&12), "it returns to its group");
    }

    #[test]
    fn any_key_but_y_cancels_a_post() {
        let (mut app, _) = app_with_findings();
        let cmds = press(&mut app, "pn");
        assert_eq!(post_picks_of(&cmds), None);
        assert_eq!(app.confirm_post, None);
        assert_eq!(
            app.finding_cursor, 0,
            "the cancelling key does nothing else"
        );
        press(&mut app, "aa");
        assert!(press(&mut app, "p").is_empty());
        assert_eq!(
            app.confirm_post, None,
            "nothing checked, nothing to confirm"
        );
    }

    #[test]
    fn a_stale_review_is_not_posted() {
        let (mut app, key) = app_with_findings();
        app.items[2].head_sha = Some("newer".into());
        assert!(press(&mut app, "py").is_empty());
        assert!(matches!(app.posting.get(&key), Some(Job::Failed(e)) if e.contains("stale")));
    }

    /// The review queue with item 12, which has an answered thread of mine, once I post to it.
    fn app_posting_in_the_queue() -> App {
        let mut app = app_with_categories();
        app.discussions_loaded(
            "ado-repo-12".into(),
            Ok(vec![
                discussion("a", &["pat", "asmith"], 1),
                discussion("b", &["pat", "ann"], 2),
            ]),
        );
        app.reviews.insert(
            "ado-repo-12".into(),
            review_of("ado-repo-12", &[Severity::High, Severity::Medium]),
        );
        press(&mut app, "w");
        select(&mut app, 12);
        press(&mut app, "fp");
        assert!(item_ids(&app).contains(&12), "it stays until y");
        assert!(post_picks_of(&press(&mut app, "y")).is_some());
        app
    }

    fn threads_after_post(last: &[&str]) -> Vec<Discussion> {
        vec![
            discussion("a", &["pat", "asmith"], 1),
            discussion("b", &["pat", "ann"], 2),
            discussion("c", last, 5),
        ]
    }

    #[test]
    fn posting_findings_takes_the_item_out_of_the_queue_until_someone_answers() {
        let mut app = app_posting_in_the_queue();
        let key = "ado-repo-12".to_string();
        assert!(!item_ids(&app).contains(&12));

        let before = app.discussions[&key].clone();
        app.discussions_loaded(key.clone(), Ok(before));
        assert!(
            !item_ids(&app).contains(&12),
            "threads fetched before the post do not bring it back"
        );
        let created = app.reviews[&key].created;
        app.post_finished(key.clone(), created, vec![(0, Ok(())), (1, Ok(()))]);
        app.discussions_loaded(key.clone(), Ok(threads_after_post(&["pat"])));
        assert!(
            !item_ids(&app).contains(&12),
            "an older answer does not bring it back"
        );
        app.discussions_loaded(key, Ok(threads_after_post(&["pat", "asmith"])));
        assert!(item_ids(&app).contains(&12));
    }

    #[test]
    fn resolving_every_posted_thread_puts_the_item_up_for_approval() {
        let mut app = app_posting_in_the_queue();
        let mut threads = threads_after_post(&["pat"]);
        for thread in &mut threads {
            thread.status = crate::model::ThreadStatus::Resolved;
        }
        app.discussions_loaded("ado-repo-12".into(), Ok(threads));
        assert!(describe(&app).contains(&"- to approve 1".to_string()));
    }

    #[test]
    fn posting_takes_an_item_out_of_to_approve_at_once() {
        let mut app = app_with_categories();
        let review = review_of("ado-repo-12", &[Severity::High]);
        app.reviews.insert("ado-repo-12".into(), review);
        select(&mut app, 12);
        press(&mut app, "fpy");
        assert!(!describe(&app).contains(&"- to approve 1".to_string()));
        assert!(item_ids(&app).contains(&12), "it returns to its group");
    }

    #[test]
    fn only_a_post_that_failed_entirely_puts_the_item_back_in_the_queue() {
        let key = || "ado-repo-12".to_string();
        let denied = || Err("denied".to_string());
        let mut app = app_posting_in_the_queue();
        let created = app.reviews[&key()].created;
        app.post_finished(key(), created, vec![(0, Ok(())), (1, denied())]);
        assert!(!item_ids(&app).contains(&12));

        let mut app = app_posting_in_the_queue();
        let created = app.reviews[&key()].created;
        app.post_finished(key(), created, vec![(0, denied()), (1, denied())]);
        assert!(item_ids(&app).contains(&12));
    }

    #[test]
    fn finished_posts_mark_findings_and_keep_the_first_error() {
        let (mut app, key) = app_with_findings();
        let created = app.reviews[&key].created;
        let outcome = vec![(0, Ok(())), (2, Err("az failed: 403".to_string()))];
        let cmds = app.post_finished(key.clone(), created, outcome);
        assert!(matches!(cmds.as_slice(), [Command::SaveReview(r)] if r.findings[0].posted));
        let posted: Vec<bool> = app.reviews[&key]
            .findings
            .iter()
            .map(|f| f.posted)
            .collect();
        assert_eq!(posted, [true, true, false]);
        assert_eq!(
            app.posting.get(&key),
            Some(&Job::Failed(
                "1 of 2 findings were not posted: az failed: 403".into()
            ))
        );

        let outcome = vec![(2, Ok(()))];
        let replaced = created + chrono::Duration::seconds(1);
        assert!(app.post_finished(key.clone(), replaced, outcome).is_empty());
        assert!(
            !app.reviews[&key].findings[2].posted,
            "a newer review is not touched"
        );
        assert!(!app.posting.contains_key(&key));
    }

    #[test]
    fn u_toggles_unresolved_comments_and_scrolls_to_top() {
        let mut app = sample();
        assert!(app.unresolved_only);
        app.detail_scroll = 7;
        press(&mut app, "u");
        assert!(!app.unresolved_only);
        assert_eq!(app.detail_scroll, 0);
        press(&mut app, "u");
        assert!(app.unresolved_only);
    }

    #[test]
    fn opening_another_item_hides_resolved_comments_again() {
        let mut app = sample();
        press(&mut app, "ggj\nu");
        assert!(!app.unresolved_only);
        press(&mut app, "\n");
        assert!(
            !app.unresolved_only,
            "reopening the same item keeps the choice"
        );
        press(&mut app, "hjj\n");
        assert_eq!(app.open.as_deref(), Some("ado-repo-12"));
        assert!(app.unresolved_only);
    }

    #[test]
    fn groups_ado_areas_first_then_gitlab_projects_newest_first() {
        let app = sample();
        assert_eq!(
            describe(&app),
            [
                "# Azure DevOps",
                "- API 1",
                "  11",
                "",
                "- Core Library 2",
                "  12",
                "  10",
                "",
                "# GitLab",
                "- parser 1",
                "  1405",
            ]
        );
        assert_eq!(app.cursor, 1, "cursor skips the section header");
    }

    #[test]
    fn j_and_k_skip_section_rows() {
        let mut app = sample();
        press(&mut app, "jjjjj");
        assert_eq!(
            app.rows[app.cursor],
            Row::Group {
                feed: Feed::single(Source::GitLab),
                name: "parser".into(),
                count: 1,
                folded: false
            }
        );
        press(&mut app, "k");
        assert_eq!(app.selected_item().map(|i| i.id), Some(10));
        press(&mut app, "G");
        assert_eq!(app.selected_item().map(|i| i.id), Some(1405));
        press(&mut app, "gg");
        assert_eq!(app.cursor, 1);
    }

    #[test]
    fn za_folds_the_group_of_the_current_item_and_keeps_the_cursor_on_it() {
        let mut app = sample();
        press(&mut app, "jjj");
        assert_eq!(app.selected_item().map(|i| i.id), Some(12));
        press(&mut app, "za");
        assert_eq!(
            app.rows[app.cursor],
            Row::Group {
                feed: Feed::single(Source::Ado),
                name: "Core Library".into(),
                count: 2,
                folded: true
            }
        );
        press(&mut app, "za");
        assert_eq!(describe(&app).len(), 11);
        press(&mut app, "zM");
        assert_eq!(
            describe(&app),
            [
                "# Azure DevOps",
                "+ API 1",
                "",
                "+ Core Library 2",
                "",
                "# GitLab",
                "+ parser 1"
            ]
        );
        press(&mut app, "zR");
        assert_eq!(describe(&app).len(), 11);
    }

    #[test]
    fn filter_narrows_rows_and_esc_clears_it() {
        let mut app = sample();
        press(&mut app, "/asmith\n");
        assert_eq!(
            describe(&app),
            ["# Azure DevOps", "- Core Library 1", "  12"]
        );
        assert_eq!(app.mode, Mode::Normal);
        press(&mut app, "\x1b");
        assert_eq!(describe(&app).len(), 11);
    }

    #[test]
    fn filter_matches_partial_and_prefixed_ids() {
        let filtered_ids = |query: &str| {
            let mut app = sample();
            for item in &mut app.items {
                item.title = "Untitled".into();
            }
            press(&mut app, &format!("/{query}\n"));
            let mut ids: Vec<u64> = app
                .rows
                .iter()
                .filter_map(|r| match r {
                    Row::Item(i) => Some(app.items[*i].id),
                    _ => None,
                })
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(filtered_ids("140"), [1405]);
        assert_eq!(filtered_ids("!1405"), [1405]);
        assert_eq!(filtered_ids("#12"), [12]);
        assert_eq!(filtered_ids("PR 11"), [11]);
        assert_eq!(filtered_ids("pr1"), [10, 11, 12, 1405]);
    }

    #[test]
    fn mine_shows_items_i_wrote_or_review() {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        app.me.insert(Feed::single(Source::GitLab), "pat".into());
        app.items[1].reviewers.push("Pat".into());
        press(&mut app, "m");
        let ids: Vec<u64> = app
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Item(i) => Some(app.items[*i].id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [11, 10, 1405]);
        assert_eq!(app.mine_count(), 3);
    }

    #[test]
    fn w_shows_only_items_awaiting_review() {
        let mut app = sample();
        let statuses = [
            Status::Draft,
            Status::Approved,
            Status::CiRunning,
            Status::Conflicts,
        ];
        for (item, status) in app.items.iter_mut().zip(statuses) {
            item.status = status;
        }
        app.items.push(item(Source::Ado, "API", 13, "x", 4));
        app.rebuild();
        press(&mut app, "w");
        assert_eq!(item_ids(&app), [13, 11]);
        assert_eq!(app.review_count(), 2);
        assert_eq!(
            describe(&app),
            ["# Azure DevOps", "- API 2", "  13", "  11"]
        );
        press(&mut app, "w");
        assert_eq!(item_ids(&app).len(), 5);
    }

    #[test]
    fn w_hides_a_review_i_commented_on_until_it_needs_me_again() {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        app.rebuild();
        press(&mut app, "w");
        assert!(item_ids(&app).contains(&12));
        app.discussions_loaded("ado-repo-12".into(), Ok(vec![discussion("a", &["pat"], 1)]));
        assert!(!item_ids(&app).contains(&12));
        assert_eq!(app.review_count(), 3);
        app.discussions_loaded(
            "ado-repo-12".into(),
            Ok(vec![discussion("a", &["pat", "asmith"], 1)]),
        );
        assert!(item_ids(&app).contains(&12));
        assert_eq!(app.review_count(), 4);
    }

    fn item_ids(app: &App) -> Vec<u64> {
        app.rows
            .iter()
            .filter_map(|r| match r {
                Row::Item(i) => Some(app.items[*i].id),
                _ => None,
            })
            .collect()
    }

    fn discussion(id: &str, logins: &[&str], hour: u32) -> Discussion {
        Discussion {
            id: id.into(),
            location: None,
            status: crate::model::ThreadStatus::Open,
            notes: logins
                .iter()
                .enumerate()
                .map(|(n, login)| crate::model::DiscussionNote {
                    login: login.to_string(),
                    author: login.to_string(),
                    date: Utc
                        .with_ymd_and_hms(2026, 11, 1, hour, n as u32, 0)
                        .unwrap(),
                    body: "text".into(),
                })
                .collect(),
        }
    }

    #[test]
    fn threads_are_fetched_for_items_i_am_part_of_or_could_review() {
        let mut app = sample();
        for (id, status) in [(10, Status::Draft), (12, Status::Approved)] {
            app.items.iter_mut().find(|i| i.id == id).unwrap().status = status;
        }
        assert!(
            app.load_discussions().is_empty(),
            "nothing is mine until me is known"
        );
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        let cmds = app.load_discussions();
        assert!(matches!(cmds.as_slice(), [Command::LoadDiscussions(i)] if i.id == 11));
        assert!(app.load_discussions().is_empty(), "already loading");
        app.items.iter_mut().find(|i| i.id == 10).unwrap().status = Status::Active;
        let cmds = app.load_discussions();
        assert!(
            matches!(cmds.as_slice(), [Command::LoadDiscussions(i)] if i.id == 10),
            "an item open for review may hold a comment of mine"
        );
        let mut posted = review_of("ado-repo-12", &[Severity::Low]);
        posted.findings[0].posted = true;
        app.reviews.insert("ado-repo-12".into(), posted);
        let cmds = app.load_discussions();
        assert!(matches!(cmds.as_slice(), [Command::LoadDiscussions(i)] if i.id == 12));
    }

    #[test]
    fn needs_me_lists_threads_answered_by_others_newest_first() {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        app.discussions_loaded(
            "ado-repo-11".into(),
            Ok(vec![
                discussion("a", &["pat", "bob"], 1),
                discussion("b", &["bob", "pat"], 2),
                discussion("d", &["bob"], 4),
            ]),
        );
        app.discussions_loaded(
            "ado-repo-12".into(),
            Ok(vec![
                discussion("c", &["pat", "ann"], 3),
                discussion("e", &["ann"], 5),
            ]),
        );
        assert_eq!(
            describe(&app)[..5],
            ["- needs me 3", "  11 d", "  12 c", "  11 a", ""],
            "a new thread on my PR needs me; one on a review I never joined does not"
        );
        let cmds = press(&mut app, "ggjj\n");
        assert!(matches!(cmds.last(), Some(Command::LoadDetails(i)) if i.id == 12));
        assert_eq!(app.focus, Pane::Detail);
        press(&mut app, "hgg ");
        assert_eq!(describe(&app)[..2], ["+ needs me 3", ""]);
        app.discussions_loaded("ado-repo-12".into(), Err("offline".into()));
        assert_eq!(
            describe(&app)[0],
            "+ needs me 3",
            "a failed fetch keeps the old threads"
        );
    }

    /// 12 by asmith, which I reviewed and asmith answered; 11 by me, which bob commented on.
    fn app_with_categories() -> App {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        app.discussions_loaded(
            "ado-repo-12".into(),
            Ok(vec![discussion("a", &["pat", "asmith"], 1)]),
        );
        app.discussions_loaded("ado-repo-11".into(), Ok(vec![discussion("b", &["bob"], 2)]));
        app
    }

    #[test]
    fn categories_head_the_board_and_take_their_items_out_of_the_groups() {
        let app = app_with_categories();
        assert_eq!(
            describe(&app),
            [
                "- to approve 1",
                "  12",
                "",
                "- needs me 2",
                "  11 b",
                "  12 a",
                "",
                "# Azure DevOps",
                "- API 1",
                "  11",
                "",
                "- Core Library 1",
                "  10",
                "",
                "# GitLab",
                "- parser 1",
                "  1405",
            ]
        );
    }

    #[test]
    fn an_approved_review_returns_to_its_group() {
        let mut app = app_with_categories();
        app.items.iter_mut().find(|i| i.id == 12).unwrap().status = Status::Approved;
        app.rebuild();
        let rows = describe(&app);
        assert!(!rows.contains(&"- to approve 1".to_string()));
        assert!(rows.contains(&"- Core Library 2".to_string()));
    }

    #[test]
    fn categories_fold_from_their_heading_or_an_item_and_follow_the_mine_filter() {
        let mut app = app_with_categories();
        press(&mut app, "ggj");
        assert_eq!(app.selected_item().map(|i| i.id), Some(12));
        press(&mut app, "za");
        assert_eq!(describe(&app)[..2], ["+ to approve 1", ""]);
        assert_eq!(
            app.rows[app.cursor],
            Row::Approvals {
                count: 1,
                folded: true
            },
            "the cursor moves to the folded heading"
        );
        press(&mut app, " ");
        assert_eq!(describe(&app)[..2], ["- to approve 1", "  12"]);
        press(&mut app, "zM");
        assert_eq!(describe(&app)[2], "+ needs me 2");
        press(&mut app, "zRm");
        assert_eq!(
            describe(&app)[..3],
            ["- needs me 1", "  11 b", ""],
            "12 is neither mine nor reviewed by me as a listed reviewer"
        );
    }

    #[test]
    fn the_cursor_follows_an_item_into_a_category() {
        let mut app = sample();
        app.me.insert(Feed::single(Source::Ado), "pat".into());
        app.cursor = app
            .rows
            .iter()
            .position(|r| matches!(r, Row::Item(i) if app.items[*i].id == 12))
            .unwrap();
        app.discussions_loaded(
            "ado-repo-12".into(),
            Ok(vec![discussion("a", &["pat", "asmith"], 1)]),
        );
        assert_eq!(app.cursor, 1);
        assert_eq!(app.selected_item().map(|i| i.id), Some(12));
    }

    #[test]
    fn enter_loads_details_once() {
        let mut app = sample();
        let cmds = press(&mut app, "j\n");
        assert!(matches!(cmds.as_slice(), [Command::LoadDetails(i)] if i.id == 11));
        assert_eq!(app.open.as_deref(), Some("ado-repo-11"));
        assert!(press(&mut app, "\n").is_empty(), "already loading");
        let loaded = Details {
            description: String::new(),
            comments: Vec::new(),
        };
        app.set_details("ado-repo-11".into(), DetailState::Loaded(loaded));
        assert!(press(&mut app, "\n").is_empty(), "already loaded");
        app.set_details("ado-repo-11".into(), DetailState::Failed("x".into()));
        assert_eq!(press(&mut app, "\n").len(), 1, "a failed load is retried");
    }

    #[test]
    fn replacing_one_source_keeps_the_other_and_the_selection() {
        let mut app = sample();
        press(&mut app, "jjj");
        app.set_items(
            &Feed::single(Source::GitLab),
            vec![item(Source::GitLab, "idl", 7, "x", 5)],
        );
        assert_eq!(app.selected_item().map(|i| i.id), Some(12));
        assert_eq!(app.count(&Feed::single(Source::Ado)), 3);
        assert_eq!(app.count(&Feed::single(Source::GitLab)), 1);
    }

    fn instance(name: &str) -> Feed {
        Feed {
            source: Source::GitLab,
            instance: Some(name.into()),
        }
    }

    fn on(feed: &Feed, group: &str, id: u64, author: &str) -> Item {
        Item {
            instance: feed.instance.clone(),
            ..item(feed.source, group, id, author, 5)
        }
    }

    #[test]
    fn two_instances_of_one_forge_keep_their_own_items_errors_and_login() {
        let (north, south) = (instance("North"), instance("South"));
        let mut app = App::default();
        app.feeds = vec![south.clone(), north.clone()];
        app.loading = app.feeds.iter().cloned().collect();
        app.set_items(&north, vec![on(&north, "core", 1, "ann")]);
        app.set_items(&south, vec![on(&south, "core", 1, "bob")]);
        assert_eq!(app.count(&north), 1);
        assert_eq!(app.count(&south), 1);
        assert_eq!(
            describe(&app),
            [
                "# South", "- core 1", "  1", "", "# North", "- core 1", "  1"
            ],
            "sections follow the configured order"
        );

        app.set_items(&north, vec![on(&north, "core", 2, "ann")]);
        assert_eq!(app.count(&south), 1, "a refresh of one leaves the other");

        app.set_error(north.clone(), "unreachable".into());
        assert!(app.errors.contains_key(&north));
        assert!(!app.errors.contains_key(&south));

        app.me.insert(south.clone(), "bob".into());
        let mine: Vec<_> = app.items.iter().filter(|i| app.is_mine(i)).collect();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].instance.as_deref(), Some("South"));
    }

    #[test]
    fn items_of_a_feed_the_board_does_not_show_are_left_out() {
        let mut app = App::new(vec![on(&instance("Gone"), "core", 1, "ann")]);
        app.rebuild();
        assert!(describe(&app).is_empty(), "{:?}", describe(&app));
    }

    #[test]
    fn first_load_starts_at_the_top_whichever_source_arrives_first() {
        let mut app = App::default();
        app.set_items(
            &Feed::single(Source::GitLab),
            vec![item(Source::GitLab, "idl", 7, "x", 5)],
        );
        app.set_items(
            &Feed::single(Source::Ado),
            vec![item(Source::Ado, "API", 11, "pat", 2)],
        );
        assert_eq!(app.cursor, 1);
    }

    #[test]
    fn selection_survives_rows_shifting_above_it() {
        let mut app = sample();
        app.items
            .push(item(Source::GitLab, "parser", 1400, "x", 20));
        app.rebuild();
        press(&mut app, "Gk");
        assert_eq!(app.selected_item().map(|i| i.id), Some(1405));
        app.set_items(
            &Feed::single(Source::Ado),
            vec![item(Source::Ado, "API", 11, "pat", 2)],
        );
        assert_eq!(app.selected_item().map(|i| i.id), Some(1405));
    }

    #[test]
    fn details_follow_the_board_cursor_and_enter_moves_into_them() {
        let mut app = sample();
        let cmds = press(&mut app, "j");
        assert!(matches!(cmds.as_slice(), [Command::LoadDetails(i)] if i.id == 11));
        assert_eq!(app.open.as_deref(), Some("ado-repo-11"));
        assert_eq!(app.focus, Pane::Board);
        assert!(
            press(&mut app, "j").is_empty(),
            "a heading keeps the open item"
        );
        assert_eq!(app.open.as_deref(), Some("ado-repo-11"));
        press(&mut app, "j");
        assert_eq!(app.open.as_deref(), Some("ado-repo-12"));
        press(&mut app, "\n");
        assert_eq!(app.focus, Pane::Detail);
        press(&mut app, "j");
        assert_eq!(
            app.open.as_deref(),
            Some("ado-repo-12"),
            "detail keys scroll"
        );
    }

    #[test]
    fn detail_focus_scrolls_instead_of_moving() {
        let mut app = sample();
        press(&mut app, "j\njj");
        assert_eq!(app.focus, Pane::Detail);
        assert_eq!(app.detail_scroll, 2);
        assert_eq!(app.selected_item().map(|i| i.id), Some(11));
        press(&mut app, "\x1b");
        assert_eq!(app.focus, Pane::Board);
    }

    #[test]
    fn animates_only_while_a_spinner_shows() {
        let mut app = sample();
        assert!(!app.animating());
        for job in [Job::Queued, Job::Failed("x".into())] {
            app.jobs.insert("k".into(), job.clone());
            app.posting.insert("k".into(), job);
            assert!(!app.animating());
        }
        app.diagnosing
            .insert("k".into(), Job::Running("logs".into()));
        assert!(!app.animating(), "the CI block shows no spinner");

        app.jobs.insert("k".into(), Job::Running("cloning".into()));
        assert!(app.animating());
        app.jobs.clear();
        app.posting
            .insert("k".into(), Job::Running("posting".into()));
        assert!(app.animating());
        app.posting.clear();
        app.loading.insert(Feed::single(Source::Ado));
        assert!(app.animating());
    }
}
