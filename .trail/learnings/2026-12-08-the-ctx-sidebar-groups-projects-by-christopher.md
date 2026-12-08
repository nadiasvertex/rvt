---
title: "The ctx sidebar groups projects by whether they need you, not by live or frozen"
author: Christopher
date: 2026-12-08
branch: main
id: l-9e27da76
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/order.rs
  - crates/ctx/README.md
  - crates/ctx/src/gui/commands.rs
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/icons.rs
  - crates/ctx/src/gui/mod.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/gui/theme.rs
---

## Decided
The sidebar has two sections, Ready and Waiting, plus Unfiled. Each lists its live projects first, then its frozen ones. A live project that waits on something, or where Claude is working, goes in Waiting. Live versus frozen shows as a filled dot or a ring. The home view uses the same sections, so it and the sidebar always agree.

## Tried and ruled out
Live and Frozen sections, each split into Ready and Waiting. It still puts live-but-waiting projects above frozen projects that are ready to work on, and the point of the change was that the top of the list shows what you can act on now.

## Watch out
Drag-reorder works only among the live or the frozen projects of one section. The order file is one list, but each section sorts live before frozen, so a frozen project dropped above a live one would save a new order without moving on screen.
Whether Claude is busy is known only to the GUI, which reads the live session registry, so `order::sections` takes it as a `busy` callback.

In the code: crates/ctx-core/src/order.rs `Section`, `sections`; crates/ctx/src/gui/snapshot.rs `sections`, `ready`; drag key `(section, group)` in crates/ctx/src/gui/root.rs `project_row`.
