---
title: A new wait of the same kind replaces the old one in a plan instead of blocking another step
author: Christopher
date: 2026-12-10
branch: main
id: l-104ba134
scope: repo
status: active
src: agent
touches:
  - Cargo.lock
  - Cargo.toml
  - crates/ctx-core/Cargo.toml
  - crates/ctx-core/src/ops.rs
  - crates/ctx-core/src/wait.rs
  - crates/ctx/Cargo.toml
  - crates/ctx/skill/SKILL.md
  - crates/ctx/src/gui/mod.rs
  - crates/ctx/src/gui/root.rs
  - rust-toolchain.toml
---

## Decided
With an active plan, setting a wait blocks the current step, and blocking a step makes the next one current, so two time waits used to leave two steps each waiting until a different time, which Christopher found meaningless. A wait of the same kind as one a blocked step already has goes onto that step instead: one time wait, one Claude wait, one command wait, one of each kind per item, and free text only when the text matches. He chose replace-in-place over unblocking the old step and moving the wait to the current one, because unblocking would bring the earlier step back to do without being asked.

## Watch out
`ctx plan block <step>` names its step explicitly and blocks it even when another step has a wait of the same kind. Only paths through `wait_on` (`ctx wait`, the wait dialog, wait-on-tab) replace.

In the code: `Condition::same_kind` (crates/ctx-core/src/wait.rs) decides what counts as the same kind; `ops::wait_on` (crates/ctx-core/src/ops.rs) looks for a blocked step with one before falling back to `plan.current()`.
