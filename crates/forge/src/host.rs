//! One interface over every forge. A caller picks the forge for an item once, and each operation
//! goes to that forge's module.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::{Result, bail};
use serde_json::json;

use crate::config::{AdoConfig, ForgejoConfig, GitHubConfig, GitLabConfig};
use crate::gitlab::{DiffRefs, FileDiff};
use crate::model::{Details, Discussion, FailedJob, Item, NewComment, Resolution, Source, Status};
use crate::{ado, forgejo, github, gitlab};

static NO_AREAS: LazyLock<HashMap<String, String>> = LazyLock::new(HashMap::new);

/// A configured forge.
#[derive(Debug, Clone, Copy)]
pub enum Forge<'a> {
    /// `repo_areas` places a repository's PRs in an area when no linked work item names one.
    Ado {
        cfg: &'a AdoConfig,
        repo_areas: &'a HashMap<String, String>,
    },
    GitLab(&'a GitLabConfig),
    GitHub(&'a GitHubConfig),
    Forgejo(&'a ForgejoConfig),
}

/// What posting new comments on an item needs: its head commit, and for every forge but ADO the
/// diff that places a comment on a line.
#[derive(Debug, Clone)]
pub enum PostTarget {
    Ado {
        head_sha: String,
    },
    GitLab {
        refs: DiffRefs,
        files: Vec<FileDiff>,
    },
    GitHub {
        head_sha: String,
        files: Vec<FileDiff>,
    },
    Forgejo {
        head_sha: String,
        files: Vec<FileDiff>,
    },
}

impl PostTarget {
    pub fn head_sha(&self) -> &str {
        match self {
            PostTarget::Ado { head_sha }
            | PostTarget::GitHub { head_sha, .. }
            | PostTarget::Forgejo { head_sha, .. } => head_sha,
            PostTarget::GitLab { refs, .. } => &refs.head_sha,
        }
    }
}

impl<'a> Forge<'a> {
    /// ADO with no repository areas, for callers that do not list PRs.
    pub fn ado(cfg: &'a AdoConfig) -> Self {
        Forge::Ado {
            cfg,
            repo_areas: &NO_AREAS,
        }
    }

    pub fn source(&self) -> Source {
        match self {
            Forge::Ado { .. } => Source::Ado,
            Forge::GitLab(_) => Source::GitLab,
            Forge::GitHub(_) => Source::GitHub,
            Forge::Forgejo(_) => Source::Forgejo,
        }
    }

    /// The open items the board shows.
    pub fn list(&self) -> Result<Vec<Item>> {
        match self {
            Forge::Ado { cfg, repo_areas } => ado::list(cfg, repo_areas),
            Forge::GitLab(cfg) => gitlab::list(cfg),
            Forge::GitHub(cfg) => github::list(cfg),
            Forge::Forgejo(cfg) => forgejo::list(cfg),
        }
    }

    /// The signed-in user's login.
    pub fn current_user(&self) -> Result<String> {
        match self {
            Forge::Ado { .. } => ado::current_user(),
            Forge::GitLab(cfg) => gitlab::current_user(cfg),
            Forge::GitHub(cfg) => github::current_user(cfg),
            Forge::Forgejo(cfg) => forgejo::current_user(cfg),
        }
    }

    /// The full description and the comments on an item.
    pub fn details(&self, item: &Item) -> Result<Details> {
        match self {
            Forge::Ado { cfg, .. } => ado::details(cfg, item),
            Forge::GitLab(cfg) => gitlab::details(cfg, item),
            Forge::GitHub(cfg) => github::details(cfg, item),
            Forge::Forgejo(cfg) => forgejo::details(cfg, item),
        }
    }

    pub fn discussions(&self, item: &Item) -> Result<Vec<Discussion>> {
        match self {
            Forge::Ado { cfg, .. } => ado::discussions(cfg, item),
            Forge::GitLab(cfg) => gitlab::discussions(cfg, item),
            Forge::GitHub(cfg) => github::discussions(cfg, item),
            Forge::Forgejo(cfg) => forgejo::discussions(cfg, item),
        }
    }

    /// Adds a reply to the end of a thread.
    pub fn reply(&self, item: &Item, thread_id: &str, body: &str) -> Result<()> {
        match self {
            Forge::Ado { cfg, .. } => ado::reply(cfg, item, thread_id, body),
            Forge::GitLab(cfg) => gitlab::reply(cfg, item, thread_id, body),
            Forge::GitHub(cfg) => github::reply(cfg, item, thread_id, body),
            Forge::Forgejo(cfg) => forgejo::reply(cfg, item, thread_id, body),
        }
    }

    pub fn resolve(&self, item: &Item, thread_id: &str, resolution: Resolution) -> Result<()> {
        match self {
            Forge::Ado { cfg, .. } => {
                let status = match resolution {
                    Resolution::Fixed => "fixed",
                    Resolution::WontFix => "wontFix",
                };
                ado::resolve(cfg, item, thread_id, status)
            }
            Forge::GitLab(cfg) => gitlab::resolve(cfg, item, thread_id),
            Forge::GitHub(cfg) => github::resolve(cfg, thread_id),
            Forge::Forgejo(_) => forgejo::resolve(),
        }
    }

    /// Whether `resolve` can close a thread. Forgejo's API has no call for it.
    pub fn resolves_threads(&self) -> bool {
        !matches!(self, Forge::Forgejo(_))
    }

    /// Starts a new thread on the item as a whole.
    pub fn comment(&self, item: &Item, body: &str) -> Result<()> {
        match self {
            Forge::Ado { cfg, .. } => {
                let comment = NewComment {
                    line: None,
                    on_line: body.into(),
                    off_line: body.into(),
                };
                ado::create_thread(cfg, item, &ado::thread_body(&comment))
            }
            Forge::GitLab(cfg) => gitlab::create_discussion(cfg, item, &json!({ "body": body })),
            Forge::GitHub(cfg) => github::comment(cfg, item, body),
            Forge::Forgejo(cfg) => forgejo::comment(cfg, item, body),
        }
    }

    /// Approves the item as the signed-in user.
    pub fn approve(&self, item: &Item) -> Result<()> {
        match self {
            Forge::Ado { cfg, .. } => ado::approve(cfg, item),
            Forge::GitLab(cfg) => gitlab::approve(cfg, item),
            Forge::GitHub(cfg) => github::approve(cfg, item),
            Forge::Forgejo(cfg) => forgejo::approve(cfg, item),
        }
    }

    /// Reads what posting comments on `item` needs, including its current head commit.
    pub fn post_target(&self, item: &Item) -> Result<PostTarget> {
        match self {
            Forge::Ado { cfg, .. } => Ok(PostTarget::Ado {
                head_sha: ado::head_commit(cfg, item)?,
            }),
            Forge::GitLab(cfg) => Ok(PostTarget::GitLab {
                refs: gitlab::diff_refs(cfg, item)?,
                files: gitlab::file_diffs(cfg, item)?,
            }),
            Forge::GitHub(cfg) => Ok(PostTarget::GitHub {
                head_sha: github::head_commit(cfg, item)?,
                files: github::file_diffs(cfg, item)?,
            }),
            Forge::Forgejo(cfg) => Ok(PostTarget::Forgejo {
                head_sha: forgejo::head_commit(cfg, item)?,
                files: forgejo::file_diffs(cfg, item)?,
            }),
        }
    }

    /// Starts a new thread with `comment`, on its line when the forge can place it there.
    pub fn post(&self, item: &Item, target: &PostTarget, comment: &NewComment) -> Result<()> {
        match (self, target) {
            (Forge::GitLab(cfg), PostTarget::GitLab { refs, files }) => {
                gitlab::create_discussion(cfg, item, &gitlab::discussion_body(comment, files, refs))
            }
            (Forge::Ado { cfg, .. }, PostTarget::Ado { .. }) => {
                ado::create_thread(cfg, item, &ado::thread_body(comment))
            }
            (Forge::GitHub(cfg), PostTarget::GitHub { head_sha, files }) => {
                github::post(cfg, item, comment, files, head_sha)
            }
            (Forge::Forgejo(cfg), PostTarget::Forgejo { head_sha, files }) => {
                forgejo::post(cfg, item, comment, files, head_sha)
            }
            _ => bail!("the post target was read from another forge"),
        }
    }

    /// Whether the item's CI failed. Forges that list CI state answer from the item.
    pub fn ci_failed(&self, item: &Item) -> Result<bool> {
        match self {
            Forge::Ado { cfg, .. } => {
                Ok(!ado::failed_builds(&ado::policies(cfg, item.id)?).is_empty())
            }
            Forge::GitLab(_) | Forge::GitHub(_) | Forge::Forgejo(_) => {
                Ok(item.status == Status::CiFailed)
            }
        }
    }

    /// The failed CI jobs of the item's head commit, with their logs.
    pub fn failed_jobs(&self, item: &Item) -> Result<Vec<FailedJob>> {
        match self {
            Forge::Ado { cfg, .. } => {
                let builds = ado::failed_builds(&ado::policies(cfg, item.id)?);
                if builds.is_empty() {
                    bail!("no failed builds were found");
                }
                ado::failed_jobs(cfg, &builds)
            }
            Forge::GitLab(cfg) => gitlab::failed_jobs(cfg, item),
            Forge::GitHub(cfg) => github::failed_jobs(cfg, item),
            Forge::Forgejo(cfg) => forgejo::failed_jobs(cfg, item),
        }
    }

    /// The SSH URL that the item's repository is cloned from.
    pub fn clone_url(&self, item: &Item) -> Result<String> {
        match self {
            Forge::Ado { cfg, .. } => Ok(ado::clone_url(cfg, item)),
            Forge::GitLab(cfg) => gitlab::clone_url(cfg, item),
            Forge::GitHub(cfg) => github::clone_url(cfg, item),
            Forge::Forgejo(cfg) => forgejo::clone_url(cfg, item),
        }
    }

    /// The ref that holds the item's head commit on the server.
    pub fn head_ref(&self, item: &Item) -> String {
        match self {
            Forge::Ado { .. } => format!("refs/heads/{}", item.source_branch),
            Forge::GitLab(_) => format!("refs/merge-requests/{}/head", item.id),
            Forge::GitHub(_) => github::head_ref(item),
            Forge::Forgejo(_) => forgejo::head_ref(item),
        }
    }
}
