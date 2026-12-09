---
title: The ctx panel lists a Claude session only when a tab shows it or Claude kept its transcript
author: Christopher
date: 2026-12-09
branch: ctx-panel-items-filter
id: l-49eb85aa
scope: repo
status: active
src: agent
touches:
  - crates/ctx/src/gui/snapshot.rs
  - crates/ctx/src/gui/root.rs
---

## Decided
A row in the panel's Claude sessions section must do something: show its tab, or resume through `claude --resume`. Any session with neither is hidden, whether it runs, is frozen or has ended. A session that runs outside the app's tabs, such as in another terminal, stays listed when it has a transcript, without an action, since resuming it would start a second process on the same conversation.

Resumability is worked out once per reload in the snapshot, off the UI thread, with `ClaudeSession::resumable` (which also finds a transcript under another working directory). A session stored without a config directory is looked up under the one ctx is configured with.

## Tried and ruled out
The panel's own `has_transcript` check, which ran during render and only looked under the session's cwd folder. Frozen sessions skipped it entirely, so a frozen session whose transcript was gone still offered Resume.

## Watch out
Hiding is display only: the stored records stay in project.toml until the next Claude start prunes them through `Project::add_claude_session`.

In the code: `Snapshot::resumable` and `resumable()` in crates/ctx/src/gui/snapshot.rs; the Claude sessions block in `Root`'s panel in crates/ctx/src/gui/root.rs.
