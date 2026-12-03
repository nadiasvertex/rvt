//! GitHub pull requests through `gh api`. Listing and threads use GraphQL, because review
//! threads, their resolution, the review decision and the check rollup are only available
//! together there. Posting and approval use REST.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::GitHubConfig;
pub use crate::diff::FileDiff;
use crate::diff::line_kind;
use crate::exec::{self, run_json};
use crate::model::{
    Details, Discussion, DiscussionNote, FailedJob, Item, NewComment, Source, Status, ThreadStatus,
    comments_of,
};

const PAGE_SIZE: usize = 100;
/// GitHub stops a query after ten seconds, so searches ask for few PRs at a time and fewer still
/// when a page times out.
const SEARCH_PAGE_SIZE: u32 = 25;
const MIN_SEARCH_PAGE_SIZE: u32 = 5;
/// GitHub refuses search queries much longer than this.
const MAX_QUERY_LEN: usize = 240;
const OPEN_PRS: &str = "is:pr is:open archived:false";

const PR_FIELDS: &str = "id number title body state isDraft url createdAt mergeable \
    reviewDecision headRefName baseRefName headRefOid repository { nameWithOwner } \
    author { login ... on User { name } } \
    reviewRequests(first: 20) { nodes { requestedReviewer { ... on User { login } ... on Team { slug } } } } \
    latestReviews(first: 50) { nodes { state author { login } } } \
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }";

const THREAD_FIELDS: &str = "id isResolved path line originalLine \
    comments(first: 100) { nodes { body createdAt author { login ... on User { name } } } }";

const NOTE_FIELDS: &str = "id body createdAt author { login ... on User { name } }";

/// Discussion ids carry their kind, because only review threads take replies and resolution.
const THREAD: &str = "thread:";
const COMMENT: &str = "comment:";
const REVIEW: &str = "review:";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pr {
    pub id: String,
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    /// `OPEN`, `CLOSED` or `MERGED`.
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub is_draft: bool,
    pub url: String,
    pub created_at: DateTime<Utc>,
    /// `MERGEABLE`, `CONFLICTING` or `UNKNOWN`.
    #[serde(default)]
    pub mergeable: Option<String>,
    /// `APPROVED`, `CHANGES_REQUESTED` or `REVIEW_REQUIRED`, or none when no review is required.
    #[serde(default)]
    pub review_decision: Option<String>,
    pub head_ref_name: String,
    pub base_ref_name: String,
    #[serde(default)]
    pub head_ref_oid: Option<String>,
    pub repository: Repository,
    #[serde(default)]
    pub author: Option<Actor>,
    #[serde(default)]
    pub review_requests: Nodes<ReviewRequest>,
    #[serde(default)]
    pub latest_reviews: Nodes<LatestReview>,
    #[serde(default)]
    pub commits: Nodes<CommitNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub name_with_owner: String,
}

/// A user, bot or other account. GitHub gives none for a deleted account.
#[derive(Debug, Deserialize)]
pub struct Actor {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Nodes<T> {
    pub nodes: Vec<T>,
}

impl<T> Default for Nodes<T> {
    fn default() -> Self {
        Nodes { nodes: Vec::new() }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    #[serde(default)]
    pub requested_reviewer: Option<Reviewer>,
}

/// A requested user has a login and a requested team a slug.
#[derive(Debug, Deserialize)]
pub struct Reviewer {
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LatestReview {
    pub state: String,
    #[serde(default)]
    pub author: Option<Actor>,
}

#[derive(Debug, Deserialize)]
pub struct CommitNode {
    pub commit: Commit,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    #[serde(default)]
    pub status_check_rollup: Option<Rollup>,
}

#[derive(Debug, Deserialize)]
pub struct Rollup {
    /// `SUCCESS`, `FAILURE`, `ERROR`, `PENDING` or `EXPECTED`.
    pub state: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawThread {
    pub id: String,
    pub is_resolved: bool,
    pub path: String,
    /// None once the line is no longer in the diff.
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub original_line: Option<u32>,
    pub comments: Nodes<RawNote>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawNote {
    #[serde(default)]
    pub id: Option<String>,
    pub body: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub author: Option<Actor>,
}

#[derive(Debug, Deserialize)]
struct RestUser {
    login: String,
}

#[derive(Debug, Deserialize)]
struct RestPr {
    head: RestHead,
}

#[derive(Debug, Deserialize)]
struct RestHead {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct RestFile {
    filename: String,
    #[serde(default)]
    previous_filename: Option<String>,
    /// Missing for binary files and for diffs too large to show.
    #[serde(default)]
    patch: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Debug, Deserialize)]
struct Run {
    id: u64,
    #[serde(default)]
    conclusion: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Jobs {
    jobs: Vec<Job>,
}

#[derive(Debug, Deserialize)]
struct Job {
    id: u64,
    name: String,
    #[serde(default)]
    conclusion: Option<String>,
}

fn api<T: DeserializeOwned>(cfg: &GitHubConfig, path: &str) -> Result<T> {
    run_json("gh", &["api", "--hostname", &cfg.host, path])
}

fn send(cfg: &GitHubConfig, method: &str, path: &str, body: &Value) -> Result<String> {
    exec::with_json_file(body, |file| {
        exec::run(
            "gh",
            &[
                "api",
                "--hostname",
                &cfg.host,
                "--method",
                method,
                "--input",
                file,
                path,
            ],
        )
    })
}

/// Runs a GraphQL query and returns its `data`, or fails on any error GitHub reports.
fn graphql(cfg: &GitHubConfig, query: &str, variables: Value) -> Result<Value> {
    let out = send(
        cfg,
        "POST",
        "graphql",
        &json!({ "query": query, "variables": variables }),
    )?;
    let mut response: Value =
        serde_json::from_str(&out).context("unexpected JSON from gh api graphql")?;
    if let Some(message) = response["errors"][0]["message"].as_str() {
        bail!("GitHub GraphQL: {message}");
    }
    Ok(response["data"].take())
}

/// The `owner/name` of an item's repository, from its web URL.
pub fn repo_path(item: &Item) -> Result<(String, String)> {
    let path = item
        .web_url
        .split("/pull/")
        .next()
        .and_then(|u| u.split_once("://"))
        .and_then(|(_, rest)| rest.split_once('/'))
        .map(|(_, path)| path)
        .with_context(|| format!("no repository in {}", item.web_url))?;
    match path.split('/').collect::<Vec<_>>()[..] {
        [owner, name] if !owner.is_empty() && !name.is_empty() => {
            Ok((owner.to_string(), name.to_string()))
        }
        _ => bail!("no repository in {}", item.web_url),
    }
}

fn pr_path(item: &Item) -> Result<String> {
    let (owner, name) = repo_path(item)?;
    Ok(format!("repos/{owner}/{name}/pulls/{}", item.id))
}

fn issue_path(item: &Item) -> Result<String> {
    let (owner, name) = repo_path(item)?;
    Ok(format!("repos/{owner}/{name}/issues/{}", item.id))
}

pub fn clone_url(cfg: &GitHubConfig, item: &Item) -> Result<String> {
    let (owner, name) = repo_path(item)?;
    Ok(format!("git@{}:{owner}/{name}.git", cfg.host))
}

pub fn head_ref(item: &Item) -> String {
    format!("refs/pull/{}/head", item.id)
}

pub fn current_user(cfg: &GitHubConfig) -> Result<String> {
    let user: RestUser = api(cfg, "user")?;
    Ok(user.login)
}

/// The searches that find the PRs the board lists. The repositories, when named, replace the
/// owners, because GitHub joins `user:` and `repo:` with OR.
pub fn searches(cfg: &GitHubConfig) -> Vec<String> {
    let mut queries = Vec::new();
    if cfg.repos.is_empty() {
        queries.extend(cfg.owners.iter().map(|o| format!("{OPEN_PRS} user:{o}")));
    } else {
        let mut query = OPEN_PRS.to_string();
        for repo in &cfg.repos {
            let qualifier = format!(" repo:{repo}");
            if query.len() + qualifier.len() > MAX_QUERY_LEN && query != OPEN_PRS {
                queries.push(std::mem::replace(&mut query, OPEN_PRS.to_string()));
            }
            query.push_str(&qualifier);
        }
        queries.push(query);
    }
    if cfg.involved {
        for who in ["author:@me", "review-requested:@me", "reviewed-by:@me"] {
            queries.push(format!("{OPEN_PRS} {who}"));
        }
    }
    queries
}

pub fn list(cfg: &GitHubConfig) -> Result<Vec<Item>> {
    let mut prs: Vec<Pr> = Vec::new();
    for query in searches(cfg) {
        for pr in search(cfg, &query)? {
            if !prs.iter().any(|p| p.id == pr.id) {
                prs.push(pr);
            }
        }
    }
    Ok(prs
        .into_iter()
        .map(|pr| item_from_pr(pr, &cfg.owners))
        .collect())
}

fn search(cfg: &GitHubConfig, query: &str) -> Result<Vec<Pr>> {
    let text = format!(
        "query($q: String!, $first: Int!, $cursor: String) {{ search(query: $q, type: ISSUE, \
         first: $first, after: $cursor) {{ pageInfo {{ hasNextPage endCursor }} \
         nodes {{ ... on PullRequest {{ {PR_FIELDS} }} }} }} }}"
    );
    let mut prs = Vec::new();
    let mut cursor = Value::Null;
    let mut first = SEARCH_PAGE_SIZE;
    loop {
        let vars = json!({ "q": query, "first": first, "cursor": cursor });
        let mut data = match graphql(cfg, &text, vars) {
            Err(e) if timed_out(&e) && first > MIN_SEARCH_PAGE_SIZE => {
                first = (first / 2).max(MIN_SEARCH_PAGE_SIZE);
                continue;
            }
            result => result?,
        };
        let page = data["search"].take();
        for node in page["nodes"].as_array().into_iter().flatten() {
            if node.get("number").is_some() {
                prs.push(
                    serde_json::from_value(node.clone()).context("unexpected PR from GitHub")?,
                );
            }
        }
        if page["pageInfo"]["hasNextPage"] != true {
            return Ok(prs);
        }
        cursor = page["pageInfo"]["endCursor"].clone();
    }
}

/// gh reports a GraphQL query that GitHub stopped as a gateway error.
fn timed_out(e: &anyhow::Error) -> bool {
    let message = format!("{e:#}");
    message.contains("HTTP 502") || message.contains("HTTP 504")
}

/// One PR by `owner/name` and number, whatever its state.
pub fn pull_request(cfg: &GitHubConfig, repo: &str, number: u64) -> Result<Pr> {
    let (owner, name) = repo
        .split_once('/')
        .with_context(|| format!("not an owner/name repository: {repo}"))?;
    let text = format!(
        "query($owner: String!, $name: String!, $number: Int!) {{ \
         repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ {PR_FIELDS} }} }} }}"
    );
    let mut data = graphql(
        cfg,
        &text,
        json!({ "owner": owner, "name": name, "number": number }),
    )?;
    serde_json::from_value(data["repository"]["pullRequest"].take())
        .with_context(|| format!("GitHub has no PR {repo}#{number}"))
}

/// The state of the check rollup on the PR's head commit, such as `SUCCESS` or `FAILURE`.
pub fn rollup_state(pr: &Pr) -> Option<&str> {
    pr.commits
        .nodes
        .last()
        .and_then(|c| c.commit.status_check_rollup.as_ref())
        .map(|r| r.state.as_str())
}

#[derive(Debug, Deserialize)]
struct Numbered {
    number: u64,
}

/// The numbers of the PRs in any state whose head is `branch` in `repo`, newest first.
pub fn prs_for_branch(cfg: &GitHubConfig, repo: &str, branch: &str) -> Result<Vec<u64>> {
    let owner = repo.split('/').next().unwrap_or(repo);
    let branch = branch
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('&', "%26");
    let prs: Vec<Numbered> = api(
        cfg,
        &format!("repos/{repo}/pulls?state=all&head={owner}:{branch}&per_page=20"),
    )?;
    Ok(prs.into_iter().map(|p| p.number).collect())
}

/// Your open PRs anywhere on the host, as `owner/name` and number.
pub fn my_prs(cfg: &GitHubConfig) -> Result<Vec<(String, u64)>> {
    Ok(search(cfg, &format!("{OPEN_PRS} author:@me"))?
        .into_iter()
        .map(|pr| (pr.repository.name_with_owner, pr.number))
        .collect())
}

/// A failing check rollup outranks the review decision, as a failed pipeline does on GitLab. The
/// list leaves out GitHub's merge state, which takes GitHub seconds per page to work out, so an
/// approved PR is Ready when it merges cleanly and its checks pass, whatever branch protection
/// still asks for.
pub fn status_of(pr: &Pr) -> Status {
    if pr.is_draft {
        return Status::Draft;
    }
    if pr.mergeable.as_deref() == Some("CONFLICTING") {
        return Status::Conflicts;
    }
    match rollup_state(pr) {
        Some("FAILURE" | "ERROR") => return Status::CiFailed,
        Some("PENDING" | "EXPECTED") => return Status::CiRunning,
        _ => {}
    }
    match pr.review_decision.as_deref() {
        Some("CHANGES_REQUESTED") => Status::Waiting,
        Some("APPROVED") if pr.mergeable.as_deref() == Some("MERGEABLE") => Status::Ready,
        Some("APPROVED") => Status::Approved,
        _ => Status::Active,
    }
}

/// `org/app` is shown as `app` when `org` is the only configured owner. With more owners, or for
/// a PR found because you are involved, the owner stays so that the repositories can be told apart.
pub fn display_repo(full: &str, owners: &[String]) -> String {
    match (full.split_once('/'), owners) {
        (Some((owner, name)), [only]) if owner.eq_ignore_ascii_case(only) => name.to_string(),
        _ => full.to_string(),
    }
}

pub fn item_from_pr(pr: Pr, owners: &[String]) -> Item {
    let status = status_of(&pr);
    let repo = display_repo(&pr.repository.name_with_owner, owners);
    let author = pr.author.unwrap_or_else(ghost);
    let approved_by = pr
        .latest_reviews
        .nodes
        .iter()
        .filter(|r| r.state == "APPROVED")
        .filter_map(|r| r.author.as_ref().map(|a| a.login.clone()))
        .collect();
    let mut reviewers: Vec<String> = Vec::new();
    let requested = pr
        .review_requests
        .nodes
        .into_iter()
        .filter_map(|r| r.requested_reviewer)
        .filter_map(|r| r.login.or(r.slug));
    let reviewed = pr
        .latest_reviews
        .nodes
        .into_iter()
        .filter_map(|r| r.author.map(|a| a.login));
    for login in requested.chain(reviewed) {
        if !login.eq_ignore_ascii_case(&author.login)
            && !reviewers.iter().any(|r| r.eq_ignore_ascii_case(&login))
        {
            reviewers.push(login);
        }
    }
    Item {
        source: Source::GitHub,
        instance: None,
        id: pr.number,
        project_id: None,
        group: repo.clone(),
        repo,
        title: pr.title,
        author_name: author.name.unwrap_or_else(|| author.login.clone()),
        author: author.login,
        reviewers,
        approved_by,
        status,
        source_branch: pr.head_ref_name,
        target_branch: pr.base_ref_name,
        description: pr.body.unwrap_or_default(),
        web_url: pr.url,
        head_sha: pr.head_ref_oid,
        created: pr.created_at,
    }
}

fn ghost() -> Actor {
    Actor {
        login: "ghost".into(),
        name: None,
    }
}

pub fn details(cfg: &GitHubConfig, item: &Item) -> Result<Details> {
    Ok(Details {
        description: item.description.clone(),
        comments: comments_of(&discussions(cfg, item)?),
    })
}

/// The PR's review threads, conversation comments and reviews. One query reads the first page of
/// each, because the board reads every listed PR's threads on each refresh. Longer lists are
/// followed one page at a time.
pub fn discussions(cfg: &GitHubConfig, item: &Item) -> Result<Vec<Discussion>> {
    let (owner, name) = repo_path(item)?;
    let first_page = |field: &str, selection: &str| {
        format!(
            "{field}(first: {PAGE_SIZE}) {{ pageInfo {{ hasNextPage endCursor }} \
             nodes {{ {selection} }} }}"
        )
    };
    let text = format!(
        "query($owner: String!, $name: String!, $number: Int!) {{ \
         repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ {} {} {} }} }} }}",
        first_page("reviewThreads", THREAD_FIELDS),
        first_page("comments", NOTE_FIELDS),
        first_page("reviews", NOTE_FIELDS),
    );
    let mut data = graphql(
        cfg,
        &text,
        json!({ "owner": owner, "name": name, "number": item.id }),
    )?;
    let mut pr = data["repository"]["pullRequest"].take();
    let mut rest = |field: &str, selection: &str| -> Result<Vec<Value>> {
        let (mut nodes, cursor) = page_of(pr[field].take(), field)?;
        if let Some(cursor) = cursor {
            nodes.extend(pr_connection(cfg, item, field, selection, cursor)?);
        }
        Ok(nodes)
    };
    let threads = rest("reviewThreads", THREAD_FIELDS)?;
    let comments = rest("comments", NOTE_FIELDS)?;
    let reviews = rest("reviews", NOTE_FIELDS)?;
    Ok(discussions_from(
        parse(threads, "review threads")?,
        parse(comments, "comments")?,
        parse(reviews, "reviews")?,
    ))
}

fn parse<T: DeserializeOwned>(nodes: Vec<Value>, what: &str) -> Result<Vec<T>> {
    serde_json::from_value(Value::Array(nodes))
        .with_context(|| format!("unexpected {what} from GitHub"))
}

/// The nodes of one page of a connection, and the cursor of the next page if there is one.
fn page_of(mut page: Value, field: &str) -> Result<(Vec<Value>, Option<Value>)> {
    let nodes = match page["nodes"].take() {
        Value::Array(nodes) => nodes,
        _ => bail!("GitHub sent no {field}"),
    };
    let next =
        (page["pageInfo"]["hasNextPage"] == true).then(|| page["pageInfo"]["endCursor"].take());
    Ok((nodes, next))
}

/// The nodes of one connection on the PR after `cursor`, following pages until done.
fn pr_connection(
    cfg: &GitHubConfig,
    item: &Item,
    field: &str,
    selection: &str,
    mut cursor: Value,
) -> Result<Vec<Value>> {
    let (owner, name) = repo_path(item)?;
    let text = format!(
        "query($owner: String!, $name: String!, $number: Int!, $cursor: String) {{ \
         repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ \
         {field}(first: {PAGE_SIZE}, after: $cursor) {{ pageInfo {{ hasNextPage endCursor }} \
         nodes {{ {selection} }} }} }} }} }}"
    );
    let mut nodes = Vec::new();
    loop {
        let vars = json!({ "owner": owner, "name": name, "number": item.id, "cursor": cursor });
        let mut data = graphql(cfg, &text, vars)?;
        let (page, next) = page_of(data["repository"]["pullRequest"][field].take(), field)?;
        nodes.extend(page);
        match next {
            Some(next) => cursor = next,
            None => return Ok(nodes),
        }
    }
}

fn note_from(raw: RawNote) -> DiscussionNote {
    let author = raw.author.unwrap_or_else(ghost);
    DiscussionNote {
        author: author.name.unwrap_or_else(|| author.login.clone()),
        login: author.login,
        date: raw.created_at,
        body: raw.body,
    }
}

/// Review threads keep their resolution. Conversation comments and the text of reviews become
/// plain threads of one note, as GitLab overview notes are.
pub fn discussions_from(
    threads: Vec<RawThread>,
    comments: Vec<RawNote>,
    reviews: Vec<RawNote>,
) -> Vec<Discussion> {
    let mut discussions: Vec<Discussion> = threads
        .into_iter()
        .filter(|t| !t.comments.nodes.is_empty())
        .map(|t| Discussion {
            id: format!("{THREAD}{}", t.id),
            location: Some(match t.line.or(t.original_line) {
                Some(line) => format!("{}:{line}", t.path),
                None => t.path,
            }),
            status: if t.is_resolved {
                ThreadStatus::Resolved
            } else {
                ThreadStatus::Open
            },
            notes: t.comments.nodes.into_iter().map(note_from).collect(),
        })
        .collect();
    let plain = |prefix: &'static str| {
        move |n: RawNote| {
            let id = format!("{prefix}{}", n.id.clone().unwrap_or_default());
            (!n.body.trim().is_empty()).then(|| Discussion {
                id,
                location: None,
                status: ThreadStatus::Plain,
                notes: vec![note_from(n)],
            })
        }
    };
    discussions.extend(comments.into_iter().filter_map(plain(COMMENT)));
    discussions.extend(reviews.into_iter().filter_map(plain(REVIEW)));
    discussions
}

/// A reply to a review thread joins it. GitHub cannot reply to a conversation comment or a
/// review, so a reply to one becomes a new conversation comment.
pub fn reply(cfg: &GitHubConfig, item: &Item, discussion_id: &str, body: &str) -> Result<()> {
    match discussion_id.strip_prefix(THREAD) {
        Some(thread) => {
            graphql(
                cfg,
                "mutation($thread: ID!, $body: String!) { addPullRequestReviewThreadReply(\
                 input: {pullRequestReviewThreadId: $thread, body: $body}) { clientMutationId } }",
                json!({ "thread": thread, "body": body }),
            )?;
            Ok(())
        }
        None => comment(cfg, item, body),
    }
}

pub fn resolve(cfg: &GitHubConfig, discussion_id: &str) -> Result<()> {
    let Some(thread) = discussion_id.strip_prefix(THREAD) else {
        bail!("GitHub can only resolve review threads, not conversation comments");
    };
    graphql(
        cfg,
        "mutation($thread: ID!) { resolveReviewThread(input: {threadId: $thread}) \
         { clientMutationId } }",
        json!({ "thread": thread }),
    )?;
    Ok(())
}

/// Adds a conversation comment to the PR.
pub fn comment(cfg: &GitHubConfig, item: &Item, body: &str) -> Result<()> {
    let path = format!("{}/comments", issue_path(item)?);
    send(cfg, "POST", &path, &json!({ "body": body }))?;
    Ok(())
}

/// Approves the PR as the signed-in user. GitHub refuses approval of your own PR.
pub fn approve(cfg: &GitHubConfig, item: &Item) -> Result<()> {
    let path = format!("{}/reviews", pr_path(item)?);
    send(cfg, "POST", &path, &json!({ "event": "APPROVE" }))?;
    Ok(())
}

pub fn head_commit(cfg: &GitHubConfig, item: &Item) -> Result<String> {
    let pr: RestPr = api(cfg, &pr_path(item)?)?;
    Ok(pr.head.sha)
}

pub fn file_diffs(cfg: &GitHubConfig, item: &Item) -> Result<Vec<FileDiff>> {
    let path = pr_path(item)?;
    let mut files = Vec::new();
    for page in 1.. {
        let batch: Vec<RestFile> = api(
            cfg,
            &format!("{path}/files?per_page={PAGE_SIZE}&page={page}"),
        )?;
        let done = batch.len() < PAGE_SIZE;
        files.extend(batch.into_iter().map(|f| FileDiff {
            old_path: f.previous_filename.unwrap_or_else(|| f.filename.clone()),
            new_path: f.filename,
            diff: f.patch.unwrap_or_default(),
        }));
        if done {
            break;
        }
    }
    Ok(files)
}

/// Where a new comment posts and its body. A comment on a line in the diff becomes a review
/// comment on the new side at `head_sha`. GitHub refuses lines outside the diff, so any other
/// comment becomes a conversation comment.
pub fn post_request(
    item: &Item,
    comment: &NewComment,
    files: &[FileDiff],
    head_sha: &str,
) -> Result<(String, Value)> {
    let on_diff = comment.line.as_ref().filter(|(path, line)| {
        files
            .iter()
            .find(|f| f.new_path == *path)
            .is_some_and(|f| line_kind(&f.diff, *line).is_some())
    });
    Ok(match on_diff {
        Some((path, line)) => (
            format!("{}/comments", pr_path(item)?),
            json!({
                "body": comment.on_line,
                "commit_id": head_sha,
                "path": path,
                "line": line,
                "side": "RIGHT",
            }),
        ),
        None => (
            format!("{}/comments", issue_path(item)?),
            json!({ "body": comment.off_line }),
        ),
    })
}

pub fn post(
    cfg: &GitHubConfig,
    item: &Item,
    comment: &NewComment,
    files: &[FileDiff],
    head_sha: &str,
) -> Result<()> {
    let (path, body) = post_request(item, comment, files, head_sha)?;
    send(cfg, "POST", &path, &body)?;
    Ok(())
}

/// A failed run or job ends in one of these.
fn failed(conclusion: Option<&str>) -> bool {
    matches!(
        conclusion,
        Some("failure" | "timed_out" | "startup_failure")
    )
}

/// The failed GitHub Actions jobs of the PR's head commit, with their logs.
pub fn failed_jobs(cfg: &GitHubConfig, item: &Item) -> Result<Vec<FailedJob>> {
    let (owner, name) = repo_path(item)?;
    let sha = match &item.head_sha {
        Some(sha) => sha.clone(),
        None => head_commit(cfg, item)?,
    };
    let repo = format!("repos/{owner}/{name}");
    let runs: Runs = api(
        cfg,
        &format!("{repo}/actions/runs?head_sha={sha}&per_page={PAGE_SIZE}"),
    )?;
    let mut found = Vec::new();
    for run in runs
        .workflow_runs
        .into_iter()
        .filter(|r| failed(r.conclusion.as_deref()))
    {
        let jobs: Jobs = api(
            cfg,
            &format!(
                "{repo}/actions/runs/{}/jobs?filter=latest&per_page={PAGE_SIZE}",
                run.id
            ),
        )?;
        for job in jobs
            .jobs
            .into_iter()
            .filter(|j| failed(j.conclusion.as_deref()))
        {
            found.push(FailedJob {
                trace: job_log(cfg, &format!("{repo}/actions/jobs/{}/logs", job.id))?,
                name: job.name,
                reason: job.conclusion.filter(|c| c != "failure"),
            });
        }
    }
    if found.is_empty() {
        bail!(
            "no failed GitHub Actions jobs were found. Checks from other CI services have no \
             logs rvt can read."
        );
    }
    Ok(found)
}

/// gh refuses to print logs that hold terminal escapes unless told to, and older versions of gh
/// do not know the flag that tells it.
fn job_log(cfg: &GitHubConfig, path: &str) -> Result<String> {
    let allowed = exec::run(
        "gh",
        &[
            "api",
            "--hostname",
            &cfg.host,
            "--allow-escape-sequences",
            path,
        ],
    );
    match allowed {
        Err(e) if format!("{e:#}").contains("unknown flag") => {
            exec::run("gh", &["api", "--hostname", &cfg.host, path])
        }
        result => result,
    }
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

    fn cfg(owners: &[&str], repos: &[&str], involved: bool) -> GitHubConfig {
        GitHubConfig {
            host: "github.com".into(),
            owners: owners.iter().map(|o| o.to_string()).collect(),
            repos: repos.iter().map(|r| r.to_string()).collect(),
            involved,
        }
    }

    fn fixture_prs() -> Vec<Pr> {
        let data: Value = serde_json::from_str(&fixture("github_search.json")).unwrap();
        serde_json::from_value(data["data"]["search"]["nodes"].clone()).unwrap()
    }

    fn pr(edit: impl FnOnce(&mut Value)) -> Pr {
        let mut value = json!({
            "id": "PR_1", "number": 7, "title": "t", "isDraft": false,
            "url": "https://github.com/org/app/pull/7", "createdAt": "2026-10-30T00:00:00Z",
            "mergeable": "UNKNOWN", "reviewDecision": null,
            "headRefName": "a", "baseRefName": "main", "repository": {"nameWithOwner": "org/app"},
            "author": {"login": "jdoe", "name": "Jane Doe"}
        });
        edit(&mut value);
        serde_json::from_value(value).unwrap()
    }

    fn rollup(state: &str) -> impl FnOnce(&mut Value) {
        let state = state.to_string();
        move |v: &mut Value| {
            v["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": state}}}]});
        }
    }

    #[test]
    fn searches_list_owners_or_repositories_and_your_own_prs() {
        assert_eq!(
            searches(&cfg(&["org", "me"], &[], false)),
            [
                "is:pr is:open archived:false user:org",
                "is:pr is:open archived:false user:me"
            ]
        );
        assert_eq!(
            searches(&cfg(&["org"], &["org/a", "org/b"], true)),
            [
                "is:pr is:open archived:false repo:org/a repo:org/b",
                "is:pr is:open archived:false author:@me",
                "is:pr is:open archived:false review-requested:@me",
                "is:pr is:open archived:false reviewed-by:@me",
            ]
        );
    }

    #[test]
    fn long_repository_lists_are_split_across_searches() {
        let repos: Vec<String> = (0..30)
            .map(|n| format!("organization/repository-{n}"))
            .collect();
        let repos: Vec<&str> = repos.iter().map(String::as_str).collect();
        let queries = searches(&cfg(&[], &repos, false));
        assert!(queries.len() > 1, "{queries:?}");
        assert!(
            queries.iter().all(|q| q.len() <= MAX_QUERY_LEN),
            "{queries:?}"
        );
        let named = queries
            .iter()
            .map(|q| q.matches(" repo:").count())
            .sum::<usize>();
        assert_eq!(named, 30);
    }

    #[test]
    fn status_follows_draft_conflicts_checks_then_reviews() {
        assert_eq!(
            status_of(&pr(|v| v["isDraft"] = json!(true))),
            Status::Draft
        );
        assert_eq!(
            status_of(&pr(|v| v["mergeable"] = json!("CONFLICTING"))),
            Status::Conflicts
        );
        assert_eq!(status_of(&pr(rollup("FAILURE"))), Status::CiFailed);
        assert_eq!(status_of(&pr(rollup("ERROR"))), Status::CiFailed);
        assert_eq!(status_of(&pr(rollup("PENDING"))), Status::CiRunning);
        assert_eq!(status_of(&pr(rollup("SUCCESS"))), Status::Active);
        assert_eq!(
            status_of(&pr(|v| v["reviewDecision"] = json!("CHANGES_REQUESTED"))),
            Status::Waiting
        );
        assert_eq!(
            status_of(&pr(|v| v["reviewDecision"] = json!("APPROVED"))),
            Status::Approved
        );
        assert_eq!(
            status_of(&pr(|v| {
                v["reviewDecision"] = json!("APPROVED");
                v["mergeable"] = json!("MERGEABLE");
            })),
            Status::Ready
        );
    }

    #[test]
    fn only_gateway_errors_shrink_a_search_page() {
        assert!(timed_out(&anyhow::anyhow!("gh api failed: gh: HTTP 502")));
        assert!(timed_out(&anyhow::anyhow!("gh api failed: gh: HTTP 504")));
        assert!(!timed_out(&anyhow::anyhow!("gh api failed: gh: HTTP 401")));
        assert!(!timed_out(&anyhow::anyhow!(
            "GitHub GraphQL: Something went wrong"
        )));
    }

    #[test]
    fn a_failed_check_outranks_an_approval() {
        let failed = pr(|v| {
            v["reviewDecision"] = json!("APPROVED");
            rollup("FAILURE")(v);
        });
        assert_eq!(status_of(&failed), Status::CiFailed);
    }

    #[test]
    fn repositories_keep_their_owner_unless_it_is_the_only_one_configured() {
        let one = ["org".to_string()];
        let two = ["org".to_string(), "me".to_string()];
        assert_eq!(display_repo("org/app", &one), "app");
        assert_eq!(display_repo("Org/app", &one), "app");
        assert_eq!(display_repo("other/app", &one), "other/app");
        assert_eq!(display_repo("org/app", &two), "org/app");
        assert_eq!(display_repo("org/app", &[]), "org/app");
    }

    #[test]
    fn builds_items_from_fixture_prs() {
        let items: Vec<Item> = fixture_prs()
            .into_iter()
            .map(|pr| item_from_pr(pr, &["org".into()]))
            .collect();
        assert_eq!(items.len(), 3);

        let first = &items[0];
        assert_eq!(first.source, Source::GitHub);
        assert_eq!((first.id, first.repo.as_str()), (412, "service"));
        assert_eq!(first.author, "jdoe");
        assert_eq!(first.author_name, "Jane Doe");
        assert_eq!(first.reviewers, ["asmith", "platform-team", "bob"]);
        assert_eq!(first.approved_by, ["bob"]);
        assert_eq!(first.status, Status::Approved);
        assert_eq!(
            first.head_sha.as_deref(),
            Some("1dd75d43c300e2dd9d79e041129fd4bcd96c1f89")
        );
        assert_eq!(first.key(), "github-service-412");

        assert_eq!(items[1].status, Status::CiFailed);
        assert_eq!(items[1].author_name, "dependabot");
        assert_eq!(items[2].repo, "elsewhere/tool");
        assert_eq!(items[2].author, "ghost");
    }

    #[test]
    fn repo_paths_come_from_the_web_url() {
        let item = item_from_pr(pr(|_| {}), &[]);
        assert_eq!(repo_path(&item).unwrap(), ("org".into(), "app".into()));
        let cfg = cfg(&["org"], &[], false);
        assert_eq!(
            clone_url(&cfg, &item).unwrap(),
            "git@github.com:org/app.git"
        );
        assert_eq!(head_ref(&item), "refs/pull/7/head");

        let enterprise = Item {
            web_url: "https://git.example.com/team/lib/pull/3".into(),
            ..item.clone()
        };
        assert_eq!(
            repo_path(&enterprise).unwrap(),
            ("team".into(), "lib".into())
        );
        for url in [
            "nonsense",
            "https://github.com/org/pull/7",
            "https://github.com/",
        ] {
            let bad = Item {
                web_url: url.into(),
                ..item.clone()
            };
            assert!(repo_path(&bad).is_err(), "{url}");
        }
    }

    fn threads_fixture() -> (Vec<RawThread>, Vec<RawNote>, Vec<RawNote>) {
        let data: Value = serde_json::from_str(&fixture("github_threads.json")).unwrap();
        let pr = &data["data"]["repository"]["pullRequest"];
        let nodes = |field: &str| pr[field]["nodes"].clone();
        (
            serde_json::from_value(nodes("reviewThreads")).unwrap(),
            serde_json::from_value(nodes("comments")).unwrap(),
            serde_json::from_value(nodes("reviews")).unwrap(),
        )
    }

    #[test]
    fn threads_keep_resolution_and_other_comments_are_plain() {
        let (threads, comments, reviews) = threads_fixture();
        let discussions = discussions_from(threads, comments, reviews);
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
                    "thread:PRRT_1",
                    Some("src/parse.rs:14"),
                    ThreadStatus::Resolved,
                    2
                ),
                ("thread:PRRT_2", Some("src/lib.rs:3"), ThreadStatus::Open, 1),
                ("comment:IC_1", None, ThreadStatus::Plain, 1),
                ("review:PRR_1", None, ThreadStatus::Plain, 1),
            ]
        );
        assert_eq!(discussions[0].notes[1].login, "jdoe");
        assert_eq!(discussions[2].notes[0].author, "ci-bot");
    }

    #[test]
    fn comments_are_ordered_by_their_threads_first_note() {
        let (threads, comments, reviews) = threads_fixture();
        let comments = comments_of(&discussions_from(threads, comments, reviews));
        let order: Vec<_> = comments
            .iter()
            .map(|c| (c.login.as_str(), c.is_reply))
            .collect();
        assert_eq!(
            order,
            [
                ("ci-bot", false),
                ("asmith", false),
                ("jdoe", true),
                ("asmith", false),
                ("bob", false),
            ]
        );
    }

    #[test]
    fn a_page_names_the_next_cursor_only_when_there_is_one() {
        let (nodes, next) = page_of(
            json!({"pageInfo": {"hasNextPage": true, "endCursor": "c2"}, "nodes": [1, 2]}),
            "comments",
        )
        .unwrap();
        assert_eq!((nodes.len(), next), (2, Some(json!("c2"))));
        let (_, last) = page_of(
            json!({"pageInfo": {"hasNextPage": false, "endCursor": "c3"}, "nodes": []}),
            "comments",
        )
        .unwrap();
        assert_eq!(last, None);
        let (_, unpaged) = page_of(json!({"nodes": []}), "comments").unwrap();
        assert_eq!(unpaged, None);
        assert!(page_of(Value::Null, "comments").is_err());
    }

    #[test]
    fn only_review_threads_can_be_resolved() {
        let err = resolve(&cfg(&["org"], &[], false), "comment:IC_1").unwrap_err();
        assert!(
            err.to_string().contains("only resolve review threads"),
            "{err}"
        );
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
    fn lines_in_the_diff_post_as_review_comments() {
        let item = item_from_pr(pr(|_| {}), &[]);
        for line in [11, 13] {
            let (path, body) = post_request(
                &item,
                &new_comment(Some(("src/parse.cpp", line))),
                &files(),
                "abc",
            )
            .unwrap();
            assert_eq!(path, "repos/org/app/pulls/7/comments");
            assert_eq!(body["body"], "on");
            assert_eq!(body["path"], "src/parse.cpp");
            assert_eq!(body["line"], line);
            assert_eq!(body["side"], "RIGHT");
            assert_eq!(body["commit_id"], "abc");
        }
    }

    #[test]
    fn other_comments_post_as_conversation_comments() {
        let item = item_from_pr(pr(|_| {}), &[]);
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
}
