---
title: "A project waits on several things at once, and the first one met ends the wait"
author: Christopher
date: 2026-12-31
branch: worktree-ctx-skill-recap
id: l-5cada5c3
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/brief.rs
  - crates/ctx-core/src/ops.rs
  - crates/ctx-core/src/wait.rs
  - crates/ctx/README.md
  - crates/ctx/skill/SKILL.md
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/icons.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/main.rs
  - crates/ctx/src/plan_cmd.rs
---

## Decided
- A project still holds one wait. To wait on several things, that wait's condition is `Any`, a list of conditions, and the first one met clears the whole wait with that condition's reason. Christopher asked for this because he was checking PRs by hand while a project waited on only one of them.
- `ctx wait prs` takes the PRs and MRs that are open when the wait is set. The list is fixed then, because each activity wait records the item's comment count and status at that moment.
- `ctx wait a or b` splits on the word `or`. When every part is free text the whole line stays one free-text wait, so "answer from jdoe or bob" is not split.
- Plain `ctx wait` still replaces the wait; `ctx wait --also` and picking more rows in the wait dialog add to it.
- With an active plan, a wait on several is of the same kind as each condition it holds, so it replaces the block on a step that already waits on one of them instead of blocking another step.
- A wait on several that holds a wait on Claude or on a command belongs to the project and leaves the plan alone, as those waits do by themselves.

## Tried and ruled out
- Several separate waits per project (a list on `Project`). The home view, the journal, news and plan steps all assume one wait with one cleared reason, and a list would have changed each of them.

## Watch out
- `Condition::item()` is `None` for a wait on several. Use `Condition::watches(key)` to ask whether a wait watches an item, as `remove_item` and the item row's Wait button do.
- A PR linked after `ctx wait prs` is not watched until the wait is set again.

In the code: `Condition::Any`, `any_of`, `met` and `asks_any_review` in crates/ctx-core/src/wait.rs; `parse_wait` and `open_reviews` in crates/ctx-core/src/ops.rs; `standing_choices` and `WaitDialog` in crates/ctx/src/gui/dialogs.rs.
