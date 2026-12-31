---
title: "A wait on the project's open PRs follows the project, and typed waits that name an item are watched"
author: Christopher
date: 2026-12-31
branch: worktree-ctx-wait-improvements
id: l-674a02fb
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/wait.rs
  - crates/ctx-core/src/ops.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/dialogs.rs
---

## Decided
- `ctx wait prs` and the dialog's "any open PR or MR" choice save `Condition::OpenReviews`, which holds a `Review` per PR with where it stood when ctx began to watch it. Before each check `ops::evaluate` runs `tend_waits`, which adds the PRs the project has come to hold and drops the ones it no longer holds. This ends the caution in the earlier learning that a PR linked after `ctx wait prs` is not watched.
- Such a wait does not hold the project to its PRs: `remove_item` asks `Condition::requires(key)`, which is false inside `OpenReviews`. `Condition::watches(key)` is still true, for the item row's Waiting button.
- ctx watches the free text of a wait when it names an item: `ops::watched` reads the text as `ctx wait` does, after a lead-in such as "waits on", and gives the watched form when every part names an item of the project. `tend_waits` applies it to the project's wait and to blocked plan steps, which covers a plan imported from Markdown with `Status: blocked on closed PR 12` and an item linked after the wait was set. Text that reads as a date, Claude or a command is left alone, because read later it would start later.
- The home view lists waits older than seven days under "Check on these" (`ops::stale_waits`), for the project's own wait and for blocked steps of a ready project. Waits with a date and waits on Claude or a command are left out. "Still waiting" sets `Project.waits_checked`, one time for the whole project, so the list asks again a week later.
- The freeze dialog does not start Claude's draft when it opens, because a dialog opened for a look, or to freeze with what is there, has no use for it. It starts with Doing, Next and the wait as the project has them, and "Draft with Claude" asks for the draft.
- ⌘⇧W adds the tab's wait to the standing one (`ops::wait_also`), as `ctx wait --also` does.
- An unfiled item gets a suggested project only when exactly one open project points at it, by a link between items or by a shared work item number of five digits or more (`ops::suggest_projects`).

## Tried and ruled out
- Turning free text that mentions step IDs, such as "phases 1-3 (s32-s34)", into needs of the step. Other waits mention a step only to say which one they are about ("approval to continue (step s16)"), so a mention is not a dependency.
- Guessing an activity wait from any mention of an item inside a sentence. "Bob's answer about PR 12" would end on anyone's comment.
- Expanding the PR list without saving it. A PR with no saved starting point would count its old comments as new.

## Watch out
- `storage::update` saves a plan only when the closure returns a change, so `tend_waits` records `Change::StepBlocked` for the step it rewrites, and it changes the project's wait itself so `planning::sync_wait` sees no difference and does not restart the wait.
- `Condition::parts()` goes inside `OpenReviews`; `Condition::alternatives()` does not. The wait dialog uses `alternatives` so a standing wait on any open PR stays one choice.
- A system notification is posted through `osascript` only while the window is not active, and only on macOS.

In the code: `Condition::OpenReviews`, `follow`, `requires`, `alternatives` in crates/ctx-core/src/wait.rs; `tend_waits`, `watched`, `stale_waits`, `keep_waiting`, `wait_also`, `suggest_projects` in crates/ctx-core/src/ops.rs; `Root::home_stale`, `Root::file_suggested`, `notify_system` in crates/ctx/src/gui/root.rs; `FreezeDialog::start_draft` in crates/ctx/src/gui/dialogs.rs.
