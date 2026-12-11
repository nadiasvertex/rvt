---
title: "The project panel shows one next step, and Catch me up checks before it answers"
author: Christopher
date: 2026-12-11
branch: ctx-next
id: l-4e51b2e0
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/brief.rs
  - crates/ctx-core/src/live.rs
  - crates/ctx-core/src/ops.rs
  - crates/ctx-core/src/prompt.rs
  - crates/ctx/README.md
  - crates/ctx/skill/SKILL.md
  - crates/ctx/src/gui/commands.rs
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/plan.rs
  - crates/ctx/src/gui/root.rs
---

## Decided

The panel shows one next step and two buttons, Start in Claude and Catch me up (`next_block` in crates/ctx/src/gui/root.rs). The old Next and Left off paragraphs were long and usually written for an earlier step, so they fold into Notes from last time.

## Tried and ruled out

A recap that only repeated what ctx knew and then asked what to do (the old `RECAP`). The user still did not know what to do next. `CATCH_UP_RULES` in crates/ctx-core/src/prompt.rs has Claude check live state and offer numbered choices.

## Watch out

Without a limit on lookups, one hung `glab` call made a catch-up take over two minutes. The limits in `CATCH_UP_RULES` brought it to about 15 seconds.
