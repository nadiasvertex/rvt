---
title: "The review queue can only hide a PR you commented on if rvt fetches that PR's threads"
author: Christopher
date: 2026-12-09
branch: main
id: l-16e724ee
scope: repo
status: active
src: agent
touches:
  - Cargo.lock
  - Cargo.toml
  - README.md
  - crates/forge/src/model.rs
  - crates/rvt/src/app.rs
  - crates/rvt/src/main.rs
  - crates/rvt/src/ui.rs
  - crates/view/src/conversation.rs
---

## Decided
rvt fetches comment threads for every PR open for review (Active or CI running), because the `w` view hides a review you commented on only once it can see your comment in the threads. Fetching only PRs you wrote, PRs that list you by name, or PRs with posted findings left PRs you commented on in the browser stuck in `w`.

## Watch out
Commenting in ADO or GitLab does not add you as a reviewer, and a team group listed as reviewer does not match your login, so narrowing the fetch brings those PRs back into `w`. An item whose threads have not loaded yet stays in `w`, because rvt cannot tell whether you commented.

In the code: `App::watches` and `App::awaits_my_review` in crates/rvt/src/app.rs; `Item::awaits_my_review` in crates/forge/src/model.rs.
