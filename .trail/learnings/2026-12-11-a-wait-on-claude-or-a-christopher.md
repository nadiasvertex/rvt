---
title: "A wait on Claude or a command belongs to the project, never to a plan step"
author: Christopher
date: 2026-12-11
branch: ctx-clear-workflow
id: l-da3dede7
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/ops.rs
  - crates/ctx-core/src/planning.rs
  - crates/ctx-core/src/wait.rs
  - crates/ctx/README.md
  - crates/ctx/skill/SKILL.md
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/main.rs
---

## Decided
`ctx wait claude`, ⌘⇧W on a Claude tab and `ctx run` make the project wait and leave the active plan alone. Other waits still block the plan's current step.

## Tried and ruled out
Blocking the current step for every kind of wait. Claude working on a step then blocked that step: it lost its in-progress mark and another step became current. A plan approved while the project waited on Claude started with its first step blocked, and a block on a terminal that had closed never cleared.

## Watch out
`ctx plan block <step> claude` still blocks the step it names. `planning::sync_wait` returns early while a session wait stands, so a stalled plan's own wait shows again only once that wait clears.

In the code: `Condition::is_session` and `Wait::is_session` (crates/ctx-core/src/wait.rs); `ops::wait_on` and `ops::evaluate_plan` (crates/ctx-core/src/ops.rs).
