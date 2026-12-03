---
title: "rvt's GitHub listing leaves out merge state because GitHub is too slow to work it out"
author: Christopher
date: 2026-12-03
branch: main
id: l-8d3a708d
scope: repo
status: active
src: agent
touches:
  - Cargo.lock
  - README.md
  - crates/ctx-core/src/config.rs
  - crates/ctx-core/src/respond.rs
  - crates/forge/Cargo.toml
  - crates/forge/src/ado.rs
  - crates/forge/src/config.rs
  - crates/forge/src/gitlab.rs
  - crates/forge/src/lib.rs
  - crates/forge/src/model.rs
---

## Decided
rvt lists GitHub PRs without asking GraphQL for mergeStateStatus. An approved PR counts as Ready when `mergeable` is MERGEABLE and its checks pass, so Ready ignores branch protection such as "must be up to date".

## Tried and ruled out
Asking for mergeStateStatus in the PR search. Each page of 25 PRs took 7 to 9 seconds with it and about 2 without it, and pages of 50 ran past GitHub's 10-second limit and came back as HTTP 502. GitHub works the state out on every request, so it does not get faster on later refreshes.

## Watch out
GitHub search joins `user:` and `repo:` qualifiers with OR, so a repository filter cannot narrow an owner search in the same query. Searches start at 25 PRs per page and halve on a 502 or 504.

In the code: crates/forge/src/github.rs (PR_FIELDS, status_of, search, searches).
