---
title: "A frozen project's workspace holds its saved tabs until thaw"
author: Christopher
date: 2026-11-30
branch: cn/ctx-ui-flow
id: l-2ff24847
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/lib.rs
  - crates/ctx/README.md
  - crates/ctx/src/gui/commands.rs
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/review.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/gui/text.rs
  - crates/ctx/src/gui/theme.rs
  - crates/ctx/src/gui/workspace.rs
---

## Decided
- Selecting a frozen project in the ctx app opens a held workspace (`Workspace::held`): no shells start, and the saved layout is kept in `held` until `restore`. Thaw, "Open its terminals", or the project turning live on a snapshot reload (`restore_thawed`) start them.
- While the layout is held, `describe` reports no layout to save, so opening a note or PR tab in a frozen project never overwrites the saved layout.
- `Command::Open` from ctx-core follows the same rule as selecting: frozen means held.

## Watch out
- `thaw` runs `ops::thaw` in the background, so the snapshot still says frozen right after; `Root::thaw` restores the workspace explicitly instead of waiting for the reload.
- Session titles come from Claude transcripts (`ctx_core::transcript::read_title`, bounded head and tail reads). The app reloads the snapshot every few seconds, so titles are cached between reloads in the reload task and each transcript is read once.
