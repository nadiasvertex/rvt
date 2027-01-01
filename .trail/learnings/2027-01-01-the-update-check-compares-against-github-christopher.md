---
title: The update check compares against GitHub tags and is asked for at most once a day by rvt and ctx together
author: Christopher
date: 2027-01-01
branch: worktree-update-check
id: l-119a5c0e
scope: repo
status: active
src: agent
touches:
  - README.md
  - crates/ctx-core/src/config.rs
  - crates/ctx-core/src/lib.rs
  - crates/ctx/README.md
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/main.rs
  - crates/forge/src/lib.rs
  - crates/rvt/src/app.rs
  - crates/rvt/src/config.rs
---

## Decided
rvt and ctx look for a newer version by reading the `vX.Y.Z` tags of the GitHub repository, not GitHub Releases: releases here are only a tag, and no Release is ever published. Both programs are versioned together, so they share one answer in one cache file. A check that works is repeated after a day and one that fails after an hour, and a failure keeps the release already seen.

In the programs the check is silent when GitHub cannot be reached. Only `rvt --version` and `ctx version` say why a check failed, because there the user asked.

The request is unauthenticated and carries nothing about the user: a fixed User-Agent and no token. Keep it that way; the repository is public.

## Tried and ruled out
Checking inside the ctx app's snapshot load. That load runs every few seconds and in tests, so it only reads the cached answer; a separate thread does the asking.

## Watch out
GitHub allows 60 unauthenticated requests an hour for each address. The daily cache is what keeps the check under that, so do not call `check_now` from anything that runs on its own.

In the code: crates/forge/src/update.rs; `spawn_update_check` in crates/rvt/src/main.rs; `newer_notice` in crates/ctx/src/gui/root.rs; `[updates] check` in both configs.
