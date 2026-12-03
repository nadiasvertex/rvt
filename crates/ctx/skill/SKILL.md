---
name: ctx
description: Read and update the user's ctx projects. Use when a prompt says to use the ctx skill, when you need background on the project you are working in (its PRs, MRs, work items, branches, notes, handoff and journal), and after finishing a unit of work tied to a pull request, merge request, work item (ticket) or git branch, such as pushing commits, addressing review threads, finishing a review, or filing or updating a ticket, to record it in the project's journal. Skip the journal entry for questions and reading that change nothing.
---

# ctx projects

The user tracks their work with `ctx`. A project holds PRs, MRs, work items, branches, files and
links. It keeps a handoff (what the user is doing and the next step), an optional wait condition,
a journal, and notes. The ctx app runs a workspace of terminals for each project, and Claude
often runs in one of them.

## The current project

In a terminal of the ctx app, `CTX_PROJECT` holds the project's slug, and ctx commands default to
that project. Elsewhere, pass `--project <name>`, or let `ctx update` find the project from the
items. `ctx list` shows every project and its state.

## Find out about a project

Read what you need before you start work. The project's files live under
`~/.local/share/ctx/projects/<slug>/`, or `$CTX_HOME/projects/<slug>/` when `CTX_HOME` is set:

| File | What it holds |
| --- | --- |
| `project.toml` | Name, state, start directory, items, doing and next, last handoff, wait condition |
| `journal.md` | Handoffs, state changes and summaries of finished work, newest last |
| `notes/` | Notes the user saved from Teams, email, the web or Claude, one Markdown file each |
| `responses/` | Replies drafted for PR and MR review threads, one file per item |
| `brief.json` | Claude's last brief on picking the project back up |

The latest fetched state of every item, such as titles, status, CI and the last comment, is in
`~/.local/share/ctx/cache.json`, keyed by item.

`ctx search <words>` searches the current project's notes, handoffs, journal and item text, and
`ctx search --all <words>` searches every project. Use it before reading whole files when you
look for something specific.

Fetch live detail on an item with the usual tools, such as `az repos pr show` or `glab mr view`.

## Record finished work

When you finish work on one of the project's items, run `ctx update` so the journal says what was
done. ctx finds the project that holds the item, or holds something linked to it.

Run it once at the end of each unit of work, not after every step:

- You pushed commits to a branch or a PR.
- You addressed or replied to review threads.
- You finished reviewing a PR or MR.
- You filed, updated or closed a work item.
- You created a PR, MR or work item for an item you were working on. Pass the new item with
  `--add` so the project picks it up.

```sh
ctx update <item>... [--add <item>]... --message "<summary>"
```

Name each item as one shell argument:

| Item | Form |
| --- | --- |
| Azure DevOps PR | `pr:123` or its URL |
| Work item | `wi:456` or its URL (a bare `#456` starts a shell comment) |
| GitLab MR | `group/project!78`, `!78` inside the repository, or its URL |
| GitHub PR | `owner/repo#12` or its URL |
| Forgejo PR | `Codeberg:owner/repo#12`, with the instance's name from the config, or its URL |
| Current branch | `branch` (run it from the repository) |
| Another branch | `branch:name` (run it from the repository) |

Pass every item the work touched. Use `--add` only for items you created, or items the user
asked to have tracked with this work.

Write the summary in two to four plain sentences: what changed, and what is left or what the
work waits on. Name files, commits or tests only when they matter to whoever picks the work up
next. For a longer summary, pass `--message -` and send the text on stdin.

```sh
ctx update pr:4711 --message "Addressed the three review threads on null handling. \
Two threads are resolved and one waits on the reviewer's answer about the retry limit."

ctx update wi:98123 --add pr:4720 --message "Opened PR 4720 with the parser fix for this bug. \
CI is running."
```

ctx prints the projects it updated and the items it added. Mention them to the user in one line.

## Other commands

Run these when the user asks for them or the task calls for them:

- `ctx link <item>` adds a PR, work item, MR, branch, path or URL to the project.
- `ctx clip --title T --source ai` saves stdin as a note, such as findings worth keeping.
- `ctx wait <condition>` sets what the project waits on: `activity <item>` (any comment, vote or
  change of state), `closed <item>`, `ci <item>`, `state <item> <state>`,
  `until <30m|2h|3d|thu|YYYY-MM-DD>`, `claude`, or free text. `ctx wait --clear` removes it.
- `ctx run -- <command>` runs a long command and makes the project wait until it exits.
- `ctx respond post <item>` posts the checked replies saved for a PR or MR and resolves the
  threads marked to resolve. Run it after you push the fixes the app handed you.

Don't freeze, thaw, finish or reopen a project unless the user asks: those change what the user
sees in the app.

## When ctx is missing

If `ctx` is not installed, or it reports that no project matched, tell the user in one line and
carry on. Don't retry with other items or guess a project name.
