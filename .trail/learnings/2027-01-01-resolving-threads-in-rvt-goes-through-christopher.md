---
title: "Resolving threads in rvt goes through a pick list, because the details pane has no cursor on a thread"
author: Christopher
date: 2027-01-01
branch: worktree-rvt-resolve-threads
id: l-f3cd47e8
scope: repo
status: active
src: agent
touches:
  - README.md
  - crates/rvt/src/app.rs
  - crates/rvt/src/main.rs
  - crates/rvt/src/ui.rs
---

## Decided
The `x` key opens a list of the unresolved threads of one PR or MR. Nothing is checked at first, and Enter then resolves only the thread under the cursor; Space and `a` check several. On a Needs me row the list opens on that row's thread with it checked. This keeps one stray key from resolving anything: it takes `x` and then Enter.

Plain comments are left out of the list, because no forge can resolve them. `w` (won't fix) works only on Azure DevOps, the one forge that tells it from fixed. A Forgejo PR says at once that its API cannot resolve a conversation, before any thread is picked.

## Tried and ruled out
Resolving "the thread on screen" in the details pane. That pane only scrolls; it has no cursor that names a thread, so there was nothing to aim with.

## Watch out
To try the board in a detached tmux, start a private server with no config (`tmux -L <name> -f /dev/null`). Under the usual config the pane starts in copy mode and the keys never reach rvt.

In the code: `request_resolve`, `handle_resolve_key` and `resolve_finished` in crates/rvt/src/app.rs; `draw_resolve_dialog` in crates/rvt/src/ui.rs.
