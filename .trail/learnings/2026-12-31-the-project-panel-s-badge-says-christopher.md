---
title: "The project panel's badge says whether the project needs you, not whether it is live"
author: Christopher
date: 2026-12-31
branch: worktree-ctx-ui-review-fixes
id: l-4c558cc0
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/wait.rs
  - crates/ctx/README.md
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/plan.rs
  - crates/ctx/src/gui/review.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/gui/workspace.rs
---

## Decided
- The badge beside a project's name in the panel shows the project's section on the home view (Ready, Needs a next step, Waiting, Frozen). It used to show Live or Ready from `Group`, so a live project that waited read "Live" and a frozen one read "Ready". Whether terminals run is left to the Freeze or Thaw button and the dot.
- Catch me up was on the panel and in the tab bar. The tab bar's button went, because the panel's one changes with what the project needs; ⌘⇧C and the palette still reach it with the panel hidden.
- Free text of a wait is shown without a lead-in such as "waits on", which plans imported from Markdown carry. The saved text is left alone and only `Condition::describe` drops it.
- A wait for activity on an item takes in its close and its comments, so `any_of` drops those for the same item.
- The plan tab scrolls once, when it opens, to put the current step near the top. Folding finished steps was not done because the dependency graph draws by row.

## Watch out
- The hover-only Wait button of an item row is an overlay over the state chip. Inline, it reserved room and made titles wrap early.
- A gpui window that is covered by other windows stops repainting, so screenshots of it go stale while its accessibility tree keeps changing.

In the code: `Root::panel`, `Root::item_row`, `Root::claude_said` and `ITEMS_SHOWN` in crates/ctx/src/gui/root.rs; `Snapshot::section_of`; `waited_for` and `any_of` in crates/ctx-core/src/wait.rs; `PlanView::placed` in crates/ctx/src/gui/plan.rs.
