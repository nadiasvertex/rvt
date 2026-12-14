---
title: "Window tests must not let a real terminal wake the app, and must not start login shells"
author: Christopher
date: 2026-12-14
branch: worktree-ctx-tab-focus
id: l-13fd8f5f
scope: repo
status: active
src: agent
touches:
  - crates/ctx/src/gui/workspace.rs
---

## Decided
Tests that draw the ctx window with terminal tabs build those tabs with an event channel that never fires, and run a plain program that exits when its terminal closes. GPUI's test scheduler fails any test that another thread wakes, and a terminal's reader thread does that at a random moment.

In the code: `add_quiet_terminal` in `crates/ctx/src/gui/workspace.rs` runs `/bin/cat`.

## Tried and ruled out
Opening the workspace the way the app does, with real shells, passed every time on a quiet Mac and failed on the CI Mac. Under load it failed about two runs in three.

## Watch out
A login shell whose test ends while it is still starting stays behind and holds its terminal. Repeating such a test hundreds of times used up all 511 terminals macOS allows, and then no app could open one. Repeat these tests in small batches and count `/dev/ttys*` between them.
