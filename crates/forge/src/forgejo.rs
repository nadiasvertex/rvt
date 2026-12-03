//! Forgejo pull requests, on Codeberg or a self-hosted instance, over the instance's REST API.
//! No Forgejo CLI offers a general API command, so requests go over HTTPS. The access token stays
//! in memory and goes only to the configured host.

use std::collections::HashMap;
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::ForgejoConfig;
pub use crate::diff::FileDiff;
use crate::diff::{line_kind, split_files};
use crate::exec;
use crate::github::display_repo;
use crate::model::{
    Details, Discussion, DiscussionNote, FailedJob, Item, NewComment, Source, Status, ThreadStatus,
    comments_of,
};

/// Forgejo's largest page by default.
const PAGE_SIZE: usize = 50;
const DETAIL_THREADS: usize = 8;
/// An unreachable instance shows as a load error instead of holding up the refresh.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Job logs can run to many megabytes.
const MAX_BODY: u64 = 64 * 1024 * 1024;
const WIP_PREFIXES: [&str; 2] = ["WIP:", "[WIP]"];

/// Discussion ids carry their kind, because only review conversations take replies on a line.
const THREAD: &str = "thread:";
const COMMENT: &str = "comment:";
const REVIEW: &str = "review:";

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(default)]
    pub full_name: String,
}

#[derive(Debug, Deserialize)]
struct SearchHit {
    number: u64,
    repository: SearchRepo,
}

#[derive(Debug, Deserialize)]
struct SearchRepo {
    full_name: String,
}

#[derive(Debug, Deserialize)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    /// `open` or `closed`. A merged PR is closed and has `merged` set.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub draft: bool,
    /// False when the PR has conflicts. Missing while Forgejo has not checked yet.
    #[serde(default)]
    pub mergeable: Option<bool>,
    pub html_url: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub requested_reviewers: Option<Vec<User>>,
    pub head: Branch,
    pub base: Branch,
}

#[derive(Debug, Deserialize)]
pub struct Branch {
    #[serde(rename = "ref")]
    pub name: String,
    pub sha: String,
    #[serde(default)]
    pub repo: Option<Repo>,
}

#[derive(Debug, Deserialize)]
pub struct Repo {
    pub full_name: String,
    #[serde(default)]
    pub ssh_url: String,
    #[serde(default)]
    pub clone_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Review {
    pub id: u64,
    /// `APPROVED`, `REQUEST_CHANGES`, `COMMENT`, `REQUEST_REVIEW` or `PENDING`.
    pub state: String,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub submitted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub comments_count: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewComment {
    pub id: u64,
    pub pull_request_review_id: u64,
    pub body: String,
    pub path: String,
    /// The new-side line, or 0 for a comment on the old side.
    #[serde(default)]
    pub position: u32,
    /// The old-side line, or 0 for a comment on the new side.
    #[serde(default)]
    pub original_position: u32,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub user: Option<User>,
    /// Who resolved the conversation, on its first comment.
    #[serde(default)]
    pub resolver: Option<User>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueComment {
    pub id: u64,
    pub body: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub user: Option<User>,
}

#[derive(Debug, Deserialize)]
struct CombinedStatus {
    /// `pending`, `success`, `error`, `failure` or `warning`.
    state: String,
    #[serde(default)]
    total_count: u64,
}

#[derive(Debug, Deserialize)]
struct Runs {
    #[serde(default)]
    workflow_runs: Vec<Run>,
}

#[derive(Debug, Deserialize)]
struct Run {
    id: u64,
    status: String,
}

#[derive(Debug, Deserialize)]
struct Job {
    id: u64,
    name: String,
    status: String,
}

/// Requests to one instance, with its token read once.
struct Client {
    base: String,
    token: Option<String>,
    agent: ureq::Agent,
}

impl Client {
    fn new(cfg: &ForgejoConfig) -> Result<Self> {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        Ok(Client {
            base: api_base(&cfg.host),
            token: token(cfg)?,
            agent,
        })
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let text = self.get_text(path)?;
        serde_json::from_str(&text).with_context(|| format!("unexpected JSON from {path}"))
    }

    fn get_text(&self, path: &str) -> Result<String> {
        let mut request = self.agent.get(format!("{}/{path}", self.base));
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("token {token}"));
        }
        answer(path, request.call())
    }

    fn post(&self, path: &str, body: &Value) -> Result<String> {
        let mut request = self
            .agent
            .post(format!("{}/{path}", self.base))
            .header("Content-Type", "application/json");
        if let Some(token) = &self.token {
            request = request.header("Authorization", format!("token {token}"));
        }
        answer(path, request.send(serde_json::to_vec(body)?))
    }

    /// Every item of a paged list.
    fn pages<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut all = Vec::new();
        for page in 1.. {
            let batch: Vec<T> =
                self.get(&format!("{path}{separator}limit={PAGE_SIZE}&page={page}"))?;
            let done = batch.len() < PAGE_SIZE;
            all.extend(batch);
            if done {
                break;
            }
        }
        Ok(all)
    }
}

/// The body of a successful answer, or an error with the status and Forgejo's message.
fn answer(
    path: &str,
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<String> {
    let mut response = response.with_context(|| format!("could not reach Forgejo for {path}"))?;
    let status = response.status();
    let text = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_string()
        .with_context(|| format!("could not read Forgejo's answer to {path}"))?;
    if !status.is_success() {
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or_else(|| text.lines().next().unwrap_or_default().to_string());
        bail!(
            "Forgejo answered HTTP {} to {path}: {message}",
            status.as_u16()
        );
    }
    Ok(text)
}

/// `codeberg.org` or `https://forge.example.org/git/` becomes the API root on that host.
pub fn api_base(host: &str) -> String {
    let host = host
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    format!("https://{host}/api/v1")
}

/// The token from the configured environment variable or command. An empty token counts as none.
fn token(cfg: &ForgejoConfig) -> Result<Option<String>> {
    let text = if let Some(var) = &cfg.token_env {
        std::env::var(var).with_context(|| {
            format!(
                "{var} is not set, and [[forgejo]] {} reads its token from it",
                cfg.name
            )
        })?
    } else if let Some(command) = &cfg.token_command {
        exec::run_with(Command::new("sh").arg("-c").arg(command), None)
            .with_context(|| format!("the token command of [[forgejo]] {} failed", cfg.name))?
    } else {
        return Ok(None);
    };
    let text = text.trim();
    Ok((!text.is_empty()).then(|| text.to_string()))
}

/// The `owner/name` of an item's repository, from its web URL. An instance served under a path
/// has that path before the owner, so the last two parts are taken.
pub fn repo_path(item: &Item) -> Result<(String, String)> {
    let parts: Vec<&str> = item
        .web_url
        .split("/pulls/")
        .next()
        .and_then(|u| u.split_once("://"))
        .map(|(_, rest)| rest.split('/').skip(1).collect())
        .unwrap_or_default();
    match parts[..] {
        [.., owner, name] if !owner.is_empty() && !name.is_empty() => {
            Ok((owner.to_string(), name.to_string()))
        }
        _ => bail!("no repository in {}", item.web_url),
    }
}

fn repo_api(item: &Item) -> Result<String> {
    let (owner, name) = repo_path(item)?;
    Ok(format!("repos/{owner}/{name}"))
}

pub fn head_ref(item: &Item) -> String {
    format!("refs/pull/{}/head", item.id)
}

/// The repository's SSH URL, which on a self-hosted instance can name another host or port than
/// its web pages. The HTTPS URL stands in when the instance has SSH turned off.
pub fn clone_url(cfg: &ForgejoConfig, item: &Item) -> Result<String> {
    let repo: Repo = Client::new(cfg)?.get(&repo_api(item)?)?;
    match (repo.ssh_url.is_empty(), repo.clone_url.is_empty()) {
        (false, _) => Ok(repo.ssh_url),
        (true, false) => Ok(repo.clone_url),
        (true, true) => bail!("Forgejo gave no clone URL for {}", repo.full_name),
    }
}

pub fn current_user(cfg: &ForgejoConfig) -> Result<String> {
    let client = Client::new(cfg)?;
    if client.token.is_none() {
        bail!(
            "[[forgejo]] {} has no token, so rvt cannot tell which PRs are yours",
            cfg.name
        );
    }
    let user: User = client.get("user")?;
    Ok(user.login)
}

/// Open PRs in the configured owners' repositories. The search finds the repositories with open
/// PRs, each repository's list gives the PRs, and each PR's reviews and commit status are read
/// alongside.
pub fn list(cfg: &ForgejoConfig) -> Result<Vec<Item>> {
    let client = Client::new(cfg)?;
    let mut repos: Vec<String> = Vec::new();
    for owner in &cfg.owners {
        let hits: Vec<SearchHit> = client.pages(&format!(
            "repos/issues/search?type=pulls&state=open&owner={owner}"
        ))?;
        for hit in hits {
            if !repos.contains(&hit.repository.full_name) {
                repos.push(hit.repository.full_name);
            }
        }
    }
    let mut prs: Vec<Pr> = Vec::new();
    for repo in &repos {
        prs.extend(client.pages::<Pr>(&format!("repos/{repo}/pulls?state=open"))?);
    }
    let mut items = Vec::with_capacity(prs.len());
    for chunk in prs.chunks(DETAIL_THREADS) {
        let fetched: Vec<Result<Item>> = thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|pr| scope.spawn(|| item_with_details(cfg, &client, pr)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("pull request fetch panicked"))
                .collect()
        });
        for item in fetched {
            items.push(item?);
        }
    }
    Ok(items)
}

fn item_with_details(cfg: &ForgejoConfig, client: &Client, pr: &Pr) -> Result<Item> {
    let repo = pr
        .base
        .repo
        .as_ref()
        .map(|r| r.full_name.clone())
        .context("Forgejo gave a PR without its repository")?;
    let (reviews, ci) = reviews_and_ci(client, &repo, pr)?;
    Ok(item_from_pr(pr, &reviews, ci.as_deref(), cfg))
}

/// The PR's reviews, and the combined state of its head commit's statuses when it has any.
fn reviews_and_ci(client: &Client, repo: &str, pr: &Pr) -> Result<(Vec<Review>, Option<String>)> {
    let reviews: Vec<Review> =
        client.pages(&format!("repos/{repo}/pulls/{}/reviews", pr.number))?;
    let combined: CombinedStatus =
        client.get(&format!("repos/{repo}/commits/{}/status", pr.head.sha))?;
    let ci = (combined.total_count > 0).then_some(combined.state);
    Ok((reviews, ci))
}

/// One PR by `owner/name` and number, whatever its state, with its reviews and the combined
/// state of its head commit's statuses.
pub fn fetch_pr(
    cfg: &ForgejoConfig,
    repo: &str,
    number: u64,
) -> Result<(Pr, Vec<Review>, Option<String>)> {
    let client = Client::new(cfg)?;
    let pr: Pr = client.get(&format!("repos/{repo}/pulls/{number}"))?;
    let (reviews, ci) = reviews_and_ci(&client, repo, &pr)?;
    Ok((pr, reviews, ci))
}

/// The numbers of the PRs in any state whose head is `branch` in `repo`. Older Forgejo versions
/// ignore the head filter, so the head is checked here as well.
pub fn prs_for_branch(cfg: &ForgejoConfig, repo: &str, branch: &str) -> Result<Vec<u64>> {
    let encoded = branch
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('&', "%26");
    let prs: Vec<Pr> = Client::new(cfg)?.get(&format!(
        "repos/{repo}/pulls?state=all&head={encoded}&limit={PAGE_SIZE}"
    ))?;
    Ok(prs
        .into_iter()
        .filter(|p| p.head.name == branch)
        .map(|p| p.number)
        .collect())
}

/// Your open PRs on the instance, as `owner/name` and number. Without a token there is no you,
/// and the list is empty.
pub fn my_prs(cfg: &ForgejoConfig) -> Result<Vec<(String, u64)>> {
    let client = Client::new(cfg)?;
    if client.token.is_none() {
        return Ok(Vec::new());
    }
    let hits: Vec<SearchHit> =
        client.pages("repos/issues/search?type=pulls&state=open&created=true")?;
    Ok(hits
        .into_iter()
        .map(|h| (h.repository.full_name, h.number))
        .collect())
}

/// Each reviewer's latest review that approves or asks for changes. A dismissed review counts as
/// none, and a later comment-only review leaves the earlier verdict standing.
pub fn verdicts(reviews: &[Review]) -> Vec<(String, &str)> {
    let mut latest: Vec<(String, &str)> = Vec::new();
    for review in reviews {
        let (Some(user), "APPROVED" | "REQUEST_CHANGES") = (&review.user, review.state.as_str())
        else {
            continue;
        };
        if review.dismissed {
            continue;
        }
        latest.retain(|(login, _)| *login != user.login);
        latest.push((user.login.clone(), review.state.as_str()));
    }
    latest
}

/// A failing commit status outranks reviews, as a failed pipeline does on GitLab. Forgejo has no
/// call that says whether a PR has the approvals its branch needs, so an approved PR is Approved
/// and never Ready.
pub fn status_of(pr: &Pr, reviews: &[Review], ci: Option<&str>) -> Status {
    if pr.draft || WIP_PREFIXES.iter().any(|p| pr.title.starts_with(p)) {
        return Status::Draft;
    }
    if pr.mergeable == Some(false) {
        return Status::Conflicts;
    }
    match ci {
        Some("failure" | "error") => return Status::CiFailed,
        Some("pending") => return Status::CiRunning,
        _ => {}
    }
    let verdicts = verdicts(reviews);
    if verdicts.iter().any(|(_, v)| *v == "REQUEST_CHANGES") {
        Status::Waiting
    } else if verdicts.iter().any(|(_, v)| *v == "APPROVED") {
        Status::Approved
    } else {
        Status::Active
    }
}

pub fn item_from_pr(pr: &Pr, reviews: &[Review], ci: Option<&str>, cfg: &ForgejoConfig) -> Item {
    let full = pr
        .base
        .repo
        .as_ref()
        .map(|r| r.full_name.as_str())
        .unwrap_or_default();
    let repo = display_repo(full, &cfg.owners);
    let author = pr.user.clone().unwrap_or_else(ghost);
    let mut reviewers: Vec<String> = Vec::new();
    let requested = pr.requested_reviewers.iter().flatten().map(|u| &u.login);
    let reviewed = reviews
        .iter()
        .filter_map(|r| r.user.as_ref().map(|u| &u.login));
    for login in requested.chain(reviewed) {
        if !login.eq_ignore_ascii_case(&author.login)
            && !reviewers.iter().any(|r| r.eq_ignore_ascii_case(login))
        {
            reviewers.push(login.clone());
        }
    }
    Item {
        source: Source::Forgejo,
        instance: Some(cfg.name.clone()),
        id: pr.number,
        project_id: None,
        group: repo.clone(),
        repo,
        title: pr.title.clone(),
        author_name: display_name(&author),
        author: author.login,
        reviewers,
        approved_by: verdicts(reviews)
            .into_iter()
            .filter(|(_, v)| *v == "APPROVED")
            .map(|(login, _)| login)
            .collect(),
        status: status_of(pr, reviews, ci),
        source_branch: pr.head.name.clone(),
        target_branch: pr.base.name.clone(),
        description: pr.body.clone().unwrap_or_default(),
        web_url: pr.html_url.clone(),
        head_sha: Some(pr.head.sha.clone()),
        created: pr.created_at,
    }
}

fn ghost() -> User {
    User {
        login: "ghost".into(),
        full_name: String::new(),
    }
}

fn display_name(user: &User) -> String {
    if user.full_name.is_empty() {
        user.login.clone()
    } else {
        user.full_name.clone()
    }
}

pub fn details(cfg: &ForgejoConfig, item: &Item) -> Result<Details> {
    Ok(Details {
        description: item.description.clone(),
        comments: comments_of(&discussions(cfg, item)?),
    })
}

pub fn discussions(cfg: &ForgejoConfig, item: &Item) -> Result<Vec<Discussion>> {
    let client = Client::new(cfg)?;
    let repo = repo_api(item)?;
    let reviews: Vec<Review> = client.pages(&format!("{repo}/pulls/{}/reviews", item.id))?;
    let mut review_comments: Vec<ReviewComment> = Vec::new();
    for review in reviews.iter().filter(|r| r.comments_count > 0) {
        review_comments.extend(client.get::<Vec<ReviewComment>>(&format!(
            "{repo}/pulls/{}/reviews/{}/comments",
            item.id, review.id
        ))?);
    }
    let comments: Vec<IssueComment> =
        client.pages(&format!("{repo}/issues/{}/comments", item.id))?;
    Ok(discussions_from(review_comments, &reviews, comments))
}

fn note_from(user: Option<&User>, date: DateTime<Utc>, body: &str) -> DiscussionNote {
    let user = user.cloned().unwrap_or_else(ghost);
    DiscussionNote {
        author: display_name(&user),
        login: user.login,
        date,
        body: body.to_string(),
    }
}

/// Review comments on the same line form one conversation, as Forgejo shows them, whichever
/// review each came in. The first comment carries the conversation's resolution. Conversation
/// comments and the text of reviews become plain threads of one note.
pub fn discussions_from(
    mut review_comments: Vec<ReviewComment>,
    reviews: &[Review],
    comments: Vec<IssueComment>,
) -> Vec<Discussion> {
    review_comments.sort_by_key(|c| (c.created_at, c.id));
    let mut threads: Vec<(ReviewComment, Vec<ReviewComment>)> = Vec::new();
    let mut by_line: HashMap<(String, u32, u32), usize> = HashMap::new();
    for comment in review_comments {
        let line = (
            comment.path.clone(),
            comment.position,
            comment.original_position,
        );
        match by_line.get(&line) {
            Some(&n) => threads[n].1.push(comment),
            None => {
                by_line.insert(line, threads.len());
                threads.push((comment.clone(), vec![comment]));
            }
        }
    }
    let mut discussions: Vec<Discussion> = threads
        .into_iter()
        .map(|(first, notes)| Discussion {
            id: format!("{THREAD}{}/{}", first.pull_request_review_id, first.id),
            location: Some(match (first.position, first.original_position) {
                (0, 0) => first.path.clone(),
                (0, old) => format!("{}:{old}", first.path),
                (new, _) => format!("{}:{new}", first.path),
            }),
            status: if first.resolver.is_some() {
                ThreadStatus::Resolved
            } else {
                ThreadStatus::Open
            },
            notes: notes
                .iter()
                .map(|c| note_from(c.user.as_ref(), c.created_at, &c.body))
                .collect(),
        })
        .collect();
    let plain = |id: String, user: Option<&User>, date, body: &str| Discussion {
        id,
        location: None,
        status: ThreadStatus::Plain,
        notes: vec![note_from(user, date, body)],
    };
    discussions.extend(
        comments
            .iter()
            .filter(|c| !c.body.trim().is_empty())
            .map(|c| {
                plain(
                    format!("{COMMENT}{}", c.id),
                    c.user.as_ref(),
                    c.created_at,
                    &c.body,
                )
            }),
    );
    discussions.extend(
        reviews
            .iter()
            .filter(|r| !r.body.trim().is_empty())
            .filter_map(|r| {
                let date = r.submitted_at?;
                Some(plain(
                    format!("{REVIEW}{}", r.id),
                    r.user.as_ref(),
                    date,
                    &r.body,
                ))
            }),
    );
    discussions
}

/// A review comment on a line, or for a comment off the diff, the reason why not.
fn line_comment(path: &str, new: u32, old: u32, body: &str) -> Value {
    if new > 0 {
        json!({ "path": path, "body": body, "new_position": new })
    } else {
        json!({ "path": path, "body": body, "old_position": old })
    }
}

/// Forgejo's API has no reply to a conversation, so a reply to one is a new review comment on the
/// same line, which Forgejo shows in that conversation. A reply to anything else becomes a new
/// conversation comment.
pub fn reply(cfg: &ForgejoConfig, item: &Item, discussion_id: &str, body: &str) -> Result<()> {
    let Some(ids) = discussion_id.strip_prefix(THREAD) else {
        return comment(cfg, item, body);
    };
    let (review, first) = ids
        .split_once('/')
        .with_context(|| format!("not a Forgejo thread id: {discussion_id}"))?;
    let client = Client::new(cfg)?;
    let repo = repo_api(item)?;
    let first: ReviewComment = client.get(&format!(
        "{repo}/pulls/{}/reviews/{review}/comments/{first}",
        item.id
    ))?;
    let comment = line_comment(&first.path, first.position, first.original_position, body);
    client.post(
        &format!("{repo}/pulls/{}/reviews", item.id),
        &json!({ "event": "COMMENT", "body": "", "comments": [comment] }),
    )?;
    Ok(())
}

pub fn resolve() -> Result<()> {
    bail!("Forgejo's API cannot resolve a conversation. Resolve it on the PR's page.")
}

/// Adds a conversation comment to the PR.
pub fn comment(cfg: &ForgejoConfig, item: &Item, body: &str) -> Result<()> {
    let path = format!("{}/issues/{}/comments", repo_api(item)?, item.id);
    Client::new(cfg)?.post(&path, &json!({ "body": body }))?;
    Ok(())
}

/// Approves the PR as the token's user.
pub fn approve(cfg: &ForgejoConfig, item: &Item) -> Result<()> {
    let path = format!("{}/pulls/{}/reviews", repo_api(item)?, item.id);
    Client::new(cfg)?.post(&path, &json!({ "event": "APPROVED", "body": "" }))?;
    Ok(())
}

pub fn head_commit(cfg: &ForgejoConfig, item: &Item) -> Result<String> {
    let pr: Pr = Client::new(cfg)?.get(&format!("{}/pulls/{}", repo_api(item)?, item.id))?;
    Ok(pr.head.sha)
}

/// The list of changed files leaves out their hunks, so the whole diff is read and split.
pub fn file_diffs(cfg: &ForgejoConfig, item: &Item) -> Result<Vec<FileDiff>> {
    let diff =
        Client::new(cfg)?.get_text(&format!("{}/pulls/{}.diff", repo_api(item)?, item.id))?;
    Ok(split_files(&diff))
}

/// Where a new comment posts and its body. A comment on a line in the diff becomes a review of
/// one comment on the new side at `head_sha`. Any other comment becomes a conversation comment.
pub fn post_request(
    item: &Item,
    comment: &NewComment,
    files: &[FileDiff],
    head_sha: &str,
) -> Result<(String, Value)> {
    let repo = repo_api(item)?;
    let on_diff = comment.line.as_ref().filter(|(path, line)| {
        files
            .iter()
            .find(|f| f.new_path == *path)
            .is_some_and(|f| line_kind(&f.diff, *line).is_some())
    });
    Ok(match on_diff {
        Some((path, line)) => (
            format!("{repo}/pulls/{}/reviews", item.id),
            json!({
                "event": "COMMENT",
                "body": "",
                "commit_id": head_sha,
                "comments": [line_comment(path, *line, 0, &comment.on_line)],
            }),
        ),
        None => (
            format!("{repo}/issues/{}/comments", item.id),
            json!({ "body": comment.off_line }),
        ),
    })
}

pub fn post(
    cfg: &ForgejoConfig,
    item: &Item,
    comment: &NewComment,
    files: &[FileDiff],
    head_sha: &str,
) -> Result<()> {
    let (path, body) = post_request(item, comment, files, head_sha)?;
    Client::new(cfg)?.post(&path, &body)?;
    Ok(())
}

/// The failed Forgejo Actions jobs of the PR's head commit, with their logs.
pub fn failed_jobs(cfg: &ForgejoConfig, item: &Item) -> Result<Vec<FailedJob>> {
    let client = Client::new(cfg)?;
    let repo = repo_api(item)?;
    let sha = match &item.head_sha {
        Some(sha) => sha.clone(),
        None => head_commit(cfg, item)?,
    };
    let runs: Runs = client
        .get(&format!(
            "{repo}/actions/runs?head_sha={sha}&limit={PAGE_SIZE}"
        ))
        .map_err(|e| match format!("{e:#}").contains("HTTP 404") {
            true => e.context("this Forgejo version cannot list Actions runs through its API"),
            false => e,
        })?;
    let mut found = Vec::new();
    for run in runs.workflow_runs.iter().filter(|r| r.status == "failure") {
        let jobs: Vec<Job> = client.get(&format!("{repo}/actions/runs/{}/jobs", run.id))?;
        for job in jobs.into_iter().filter(|j| j.status == "failure") {
            found.push(FailedJob {
                trace: client.get_text(&format!("{repo}/actions/jobs/{}/logs", job.id))?,
                name: job.name,
                reason: None,
            });
        }
    }
    if found.is_empty() {
        bail!(
            "no failed Forgejo Actions jobs were found. Checks from other CI services have no \
             logs rvt can read."
        );
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::HUNKS;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    fn cfg(owners: &[&str]) -> ForgejoConfig {
        ForgejoConfig {
            name: "Codeberg".into(),
            host: "codeberg.org".into(),
            owners: owners.iter().map(|o| o.to_string()).collect(),
            token_env: None,
            token_command: None,
        }
    }

    #[test]
    fn forgejo_threads_cannot_be_resolved_through_the_api() {
        let cfg = cfg(&[]);
        assert!(!crate::Forge::Forgejo(&cfg).resolves_threads());
    }

    fn pr(edit: impl FnOnce(&mut Value)) -> Pr {
        let mut value = json!({
            "number": 7, "title": "t", "draft": false, "mergeable": true,
            "html_url": "https://codeberg.org/org/app/pulls/7",
            "created_at": "2026-11-22T21:21:52+01:00",
            "user": {"login": "jdoe", "full_name": "Jane Doe"},
            "requested_reviewers": null,
            "head": {"ref": "feature", "sha": "abc"},
            "base": {"ref": "main", "sha": "def", "repo": {"full_name": "org/app"}}
        });
        edit(&mut value);
        serde_json::from_value(value).unwrap()
    }

    fn review(id: u64, user: &str, state: &str, dismissed: bool) -> Review {
        serde_json::from_value(json!({
            "id": id, "state": state, "user": {"login": user}, "dismissed": dismissed,
            "body": "", "submitted_at": "2026-11-23T10:00:00Z"
        }))
        .unwrap()
    }

    fn fixture_prs() -> Vec<Pr> {
        serde_json::from_str(&fixture("forgejo_pulls.json")).unwrap()
    }

    #[test]
    fn the_api_root_follows_the_host() {
        assert_eq!(api_base("codeberg.org"), "https://codeberg.org/api/v1");
        assert_eq!(
            api_base("https://forge.example.org/git/"),
            "https://forge.example.org/git/api/v1"
        );
    }

    #[test]
    fn tokens_come_from_the_environment_or_a_command() {
        let mut with_command = cfg(&["org"]);
        with_command.token_command = Some("printf ' secret\\n'".into());
        assert_eq!(token(&with_command).unwrap().as_deref(), Some("secret"));
        with_command.token_command = Some("true".into());
        assert_eq!(token(&with_command).unwrap(), None);
        with_command.token_command = Some("exit 3".into());
        assert!(token(&with_command).is_err());

        let mut with_env = cfg(&["org"]);
        with_env.token_env = Some("RVT_TEST_FORGEJO_TOKEN_THAT_IS_NEVER_SET".into());
        let err = format!("{:#}", token(&with_env).unwrap_err());
        assert!(err.contains("is not set"), "{err}");
        assert_eq!(token(&cfg(&["org"])).unwrap(), None);
    }

    #[test]
    fn status_follows_draft_conflicts_ci_then_reviews() {
        let none: &[Review] = &[];
        assert_eq!(
            status_of(&pr(|v| v["draft"] = json!(true)), none, None),
            Status::Draft
        );
        assert_eq!(
            status_of(&pr(|v| v["title"] = json!("WIP: x")), none, None),
            Status::Draft
        );
        assert_eq!(
            status_of(&pr(|v| v["mergeable"] = json!(false)), none, None),
            Status::Conflicts
        );
        assert_eq!(
            status_of(&pr(|v| v["mergeable"] = json!(null)), none, None),
            Status::Active
        );
        assert_eq!(
            status_of(&pr(|_| {}), none, Some("failure")),
            Status::CiFailed
        );
        assert_eq!(
            status_of(&pr(|_| {}), none, Some("error")),
            Status::CiFailed
        );
        assert_eq!(
            status_of(&pr(|_| {}), none, Some("pending")),
            Status::CiRunning
        );
        assert_eq!(
            status_of(&pr(|_| {}), none, Some("success")),
            Status::Active
        );
        let approved = [review(1, "bob", "APPROVED", false)];
        assert_eq!(
            status_of(&pr(|_| {}), &approved, Some("success")),
            Status::Approved
        );
        assert_eq!(
            status_of(&pr(|_| {}), &approved, Some("failure")),
            Status::CiFailed
        );
    }

    #[test]
    fn each_reviewers_latest_verdict_counts() {
        let reviews = [
            review(1, "bob", "REQUEST_CHANGES", false),
            review(2, "bob", "COMMENT", false),
            review(3, "amy", "APPROVED", false),
            review(4, "cy", "APPROVED", true),
            review(5, "dee", "REQUEST_REVIEW", false),
        ];
        assert_eq!(
            verdicts(&reviews),
            [
                ("bob".to_string(), "REQUEST_CHANGES"),
                ("amy".to_string(), "APPROVED")
            ]
        );
        assert_eq!(status_of(&pr(|_| {}), &reviews, None), Status::Waiting);

        let changed_mind = [
            review(1, "bob", "REQUEST_CHANGES", false),
            review(2, "bob", "APPROVED", false),
        ];
        assert_eq!(
            status_of(&pr(|_| {}), &changed_mind, None),
            Status::Approved
        );
    }

    #[test]
    fn builds_items_from_fixture_prs() {
        let prs = fixture_prs();
        let reviews: Vec<Review> = serde_json::from_str(&fixture("forgejo_reviews.json")).unwrap();
        let item = item_from_pr(&prs[0], &reviews, Some("success"), &cfg(&["org"]));
        assert_eq!(item.source, Source::Forgejo);
        assert_eq!(item.instance.as_deref(), Some("Codeberg"));
        assert_eq!(item.key(), "forgejo-Codeberg-service-15365");
        assert_eq!(
            (item.repo.as_str(), item.author.as_str()),
            ("service", "jdoe")
        );
        assert_eq!(item.author_name, "Jane Doe");
        assert_eq!(item.reviewers, ["asmith", "bob", "cy"]);
        assert_eq!(item.approved_by, ["bob"]);
        assert_eq!(item.status, Status::Approved);
        assert_eq!(
            item.head_sha.as_deref(),
            Some("e0ef7ac5c1f0a2b3d4e5f60718293a4b5c6d7e8f")
        );
        assert_eq!(item.source_branch, "fix-visibility");
        assert_eq!(item.created.to_rfc3339(), "2026-11-22T20:21:52+00:00");

        let draft = item_from_pr(&prs[1], &[], None, &cfg(&["org"]));
        assert_eq!(draft.status, Status::Draft);
        assert_eq!(draft.author_name, "bob");
        let elsewhere = item_from_pr(&prs[1], &[], None, &cfg(&["org", "other"]));
        assert_eq!(elsewhere.repo, "org/tools");
    }

    #[test]
    fn repo_paths_come_from_the_web_url() {
        let item = item_from_pr(&pr(|_| {}), &[], None, &cfg(&["org"]));
        assert_eq!(repo_path(&item).unwrap(), ("org".into(), "app".into()));
        assert_eq!(head_ref(&item), "refs/pull/7/head");
        let under_path = Item {
            web_url: "https://forge.example.org/git/team/lib/pulls/3".into(),
            ..item.clone()
        };
        assert_eq!(
            repo_path(&under_path).unwrap(),
            ("team".into(), "lib".into())
        );
        for url in [
            "nonsense",
            "https://codeberg.org/pulls/7",
            "https://codeberg.org/app/pulls/7",
            "https://codeberg.org/",
        ] {
            let bad = Item {
                web_url: url.into(),
                ..item.clone()
            };
            assert!(repo_path(&bad).is_err(), "{url}");
        }
    }

    fn threads_fixture() -> Vec<Discussion> {
        let review_comments: Vec<ReviewComment> =
            serde_json::from_str(&fixture("forgejo_review_comments.json")).unwrap();
        let reviews: Vec<Review> = serde_json::from_str(&fixture("forgejo_reviews.json")).unwrap();
        let comments: Vec<IssueComment> =
            serde_json::from_str(&fixture("forgejo_issue_comments.json")).unwrap();
        discussions_from(review_comments, &reviews, comments)
    }

    #[test]
    fn comments_on_one_line_form_a_conversation_across_reviews() {
        let discussions = threads_fixture();
        let summary: Vec<_> = discussions
            .iter()
            .map(|d| {
                (
                    d.id.as_str(),
                    d.location.as_deref(),
                    d.status,
                    d.notes.len(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "thread:101/1001",
                    Some("src/locale.json:1312"),
                    ThreadStatus::Resolved,
                    2
                ),
                (
                    "thread:103/1003",
                    Some("src/old.go:40"),
                    ThreadStatus::Open,
                    1
                ),
                ("comment:2001", None, ThreadStatus::Plain, 1),
                ("review:102", None, ThreadStatus::Plain, 1),
            ]
        );
        assert_eq!(discussions[0].notes[1].login, "jdoe");
        assert_eq!(discussions[0].notes[0].author, "Alex Smith");
        assert_eq!(discussions[2].notes[0].author, "forgejo-actions");
    }

    #[test]
    fn comments_are_ordered_by_their_threads_first_note() {
        let comments = comments_of(&threads_fixture());
        let order: Vec<_> = comments
            .iter()
            .map(|c| (c.login.as_str(), c.is_reply))
            .collect();
        assert_eq!(
            order,
            [
                ("forgejo-actions", false),
                ("asmith", false),
                ("jdoe", true),
                ("bob", false),
                ("cy", false),
            ]
        );
    }

    #[test]
    fn conversations_cannot_be_resolved() {
        let err = resolve().unwrap_err().to_string();
        assert!(err.contains("cannot resolve a conversation"), "{err}");
    }

    fn new_comment(line: Option<(&str, u32)>) -> NewComment {
        NewComment {
            line: line.map(|(f, l)| (f.to_string(), l)),
            on_line: "on".into(),
            off_line: "off".into(),
        }
    }

    fn files() -> Vec<FileDiff> {
        vec![FileDiff {
            old_path: "src/old.cpp".into(),
            new_path: "src/parse.cpp".into(),
            diff: HUNKS.into(),
        }]
    }

    #[test]
    fn lines_in_the_diff_post_as_a_review_of_one_comment() {
        let item = item_from_pr(&pr(|_| {}), &[], None, &cfg(&["org"]));
        for line in [11, 13] {
            let (path, body) = post_request(
                &item,
                &new_comment(Some(("src/parse.cpp", line))),
                &files(),
                "abc",
            )
            .unwrap();
            assert_eq!(path, "repos/org/app/pulls/7/reviews");
            assert_eq!(body["event"], "COMMENT");
            assert_eq!(body["commit_id"], "abc");
            assert_eq!(
                body["comments"],
                json!([{ "path": "src/parse.cpp", "body": "on", "new_position": line }])
            );
        }
    }

    #[test]
    fn other_comments_post_as_conversation_comments() {
        let item = item_from_pr(&pr(|_| {}), &[], None, &cfg(&["org"]));
        for c in [
            new_comment(Some(("src/parse.cpp", 14))),
            new_comment(Some(("src/other.cpp", 3))),
            new_comment(None),
        ] {
            let (path, body) = post_request(&item, &c, &files(), "abc").unwrap();
            assert_eq!(path, "repos/org/app/issues/7/comments");
            assert_eq!(body, json!({ "body": "off" }));
        }
    }

    #[test]
    fn replies_on_the_old_side_keep_their_side() {
        assert_eq!(
            line_comment("a.go", 0, 40, "x"),
            json!({ "path": "a.go", "body": "x", "old_position": 40 })
        );
        assert_eq!(
            line_comment("a.go", 12, 0, "x"),
            json!({ "path": "a.go", "body": "x", "new_position": 12 })
        );
    }
}
