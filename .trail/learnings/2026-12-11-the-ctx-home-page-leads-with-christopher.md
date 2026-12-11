---
title: "The ctx home page leads with one project, and news puts a project first"
author: Christopher
date: 2026-12-11
branch: ctx-home
id: l-816ceb1f
scope: repo
status: active
src: agent
touches:
  - crates/ctx/src/gui/root.rs
  - crates/ctx-core/src/next.rs
  - crates/ctx-core/src/order.rs
---

## Decided
Home (`home` in crates/ctx/src/gui/root.rs) shows one Up next project, then Also ready, Needs a next step and Waiting, one line each. Ready puts projects with something new first (`news` in crates/ctx-core/src/next.rs: Claude finished, asked or needs permission, or a wait cleared), then follows the sidebar order. News lasts until you leave the project or quit in it. A project with no news and no step to take goes in `Section::NeedsStep` (crates/ctx-core/src/order.rs), so Ready means there is something to do.

## Tried and ruled out
- Sidebar order alone for Up next: predictable, but it buries a Claude session that finished.
- Treating Claude exiting, or a wait on Claude clearing, as news: quitting the app ends every session, so every project looked new after a restart.
- The greeting, Recent activity and the full Unfiled list on home: they crowded out what to do next.

## Watch out
The sidebar drag key in `project_row` includes whether a project has news, since Ready sorts by it.
