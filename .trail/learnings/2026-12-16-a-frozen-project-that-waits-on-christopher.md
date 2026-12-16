---
title: "A frozen project that waits on something shows in Frozen, not Waiting"
author: Christopher
date: 2026-12-16
branch: worktree-ctx-frozen-section
id: l-ee01b1bb
scope: repo
status: active
src: agent
touches:
  - crates/ctx-core/src/order.rs
  - crates/ctx/README.md
  - crates/ctx/src/gui/text.rs
---

## Decided
A frozen project that waits goes in the folded Frozen section, not Waiting, because you froze it to put it away; it comes up to Ready once its wait clears and the clear shows as news. Waiting is for live projects. Frozen projects with news or a step you can take still go in Ready, so the top of Home stays what you can act on now.

## Tried and ruled out
Putting every frozen project without news in Frozen, including ones with a next step. It hides actionable frozen projects, which the sidebar grouping decision ruled out, and it was not the cause: the frozen projects that stayed out of Frozen were waiting, or had unseen "Date reached" news.

## Watch out
A frozen project whose wait cleared stays in Ready with that news until you open the project and leave it.

In the code: `Section::of` in crates/ctx-core/src/order.rs (`Group::Waiting => Section::Frozen`); row text for waiting projects comes from `text::status` in crates/ctx/src/gui/text.rs.
