---
title: "Removing an item from a project also stops ctx adding it back, and is refused while something waits on it"
author: Christopher
date: 2026-12-24
branch: main
id: l-8e41b1ca
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/ops.rs
  - crates/ctx/README.md
  - crates/ctx/skill/SKILL.md
  - crates/ctx/src/gui/commands.rs
  - crates/ctx/src/gui/dialogs.rs
  - crates/ctx/src/gui/root.rs
  - crates/ctx/src/main.rs
---

## Decided
Removing an item records it as turned down, so the Claude worktree hook does not add the same branch again at the end of the next turn. Adding the item by hand clears that. An item that the project or a plan step waits on cannot be removed until the wait is gone, because ctx only fetches items that projects hold and the wait would never be met.

Removal names items exactly. The lookup that waits use also matches the end of a number, so `23` could remove PR 123.

In the code: `remove_item`, `held_item` and `track_worktree` in `crates/ctx-core/src/ops.rs`.

## Watch out
A branch can be stored against a worktree while the hook adds it against the main checkout, so removal turns down both forms.
