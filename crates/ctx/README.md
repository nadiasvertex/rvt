# ctx

ctx keeps the pieces of each piece of work together as a project and brings back your place when
you return to it. A project groups ADO PRs and work items, GitLab MRs, GitHub and Forgejo PRs, git branches,
files, URLs and research notes. Freezing a project writes a short handoff and saves a snapshot of its items, so
coming back shows what changed since you left. Wait conditions on live or frozen projects clear
themselves, so projects that are ready to work on come to the top.

## How to use ctx

Keep one project for each piece of work, let Claude keep its plan up to date, and always take the
project that Home shows as Up next.

1. **Make a project.** Choose + New project on Home, or press ⌘N, and pick the directory you work in.
2. **Add what belongs to it.** Press ⌘⇧A to add its work items, PRs and MRs. Claude adds the ones
   it creates.
3. **Plan it.** Press ⌘⇧T for a Claude tab and approve a plan in plan mode, which becomes the
   project's plan. For a small job, skip the plan and write one next step.
4. **Work.** If you know what to do, choose Start in Claude. If you're not sure, choose Catch me
   up, and Claude checks where things stand and offers what to do next. Claude marks steps
   finished and writes the journal, so you don't keep notes on progress.
5. **Set a wait when you need something from someone else.** Press Wait… and pick the review, build
   or date. ctx watches for it. With a plan only the current step waits, and the project stays in
   Ready while another step can be done.
6. **Take the next project.** Press ⌘B to go home and do what Up next says. Since you left shows what changed.
7. **Freeze a project you are leaving for a while.** Write the handoff, or have Claude draft it,
   and ctx closes the tabs. Thaw brings both back.
8. **Mark it done** when the work is finished.

You don't set a wait for Claude while the app is open: a live project where Claude is working
shows under Waiting, and comes back to Ready when Claude stops.

| To | Use |
| -- | --- |
| Stop until something happens, and keep the tabs | Wait… |
| Put the project away and close its tabs | Freeze… |
| Find out where you are and what to do next | Catch me up, or ⌘⇧C |
| Do something other than the next step | Change…, beside Next |
| Record something the plan doesn't say, such as work half done | Edit the handoff in the palette, or Freeze… |

The rest of this page is reference.

On macOS, `ctx` with no arguments opens the ctx app, a window with its own terminals. The commands
below work on the same store from any terminal. Elsewhere, ctx is the command line alone.

## The app

The app opens on Home, which groups the projects by whether they need you:

- **Ready** holds the projects you can work on, those with something new first. A project has
  something new when Claude finished, asked a question or needs your permission, or when what it
  waited on happened. It is new until you open the project and leave it, or quit the app. When
  Claude finished, the project shows the first line of Claude's last message, which the ctx skill
  asks Claude to write as a recap of where the project stands.
- **Needs a next step** holds the live projects with nothing new, no plan step you can take and
  no next step you wrote.
- **Waiting** holds the live projects that wait on something or where Claude is working.
- **Check on these** lists the waits that have lasted seven days or more, of a project or of a
  step of its plan, since nothing may ever end them. A wait with a date is left out. Still
  waiting keeps the project's waits and asks again in a week, and Clear removes the wait. The
  project stays in its own section too.
- **Frozen**, folded at the bottom, holds the frozen projects with nothing to do now, including
  the ones that wait on something. One moves up to Ready when its wait clears.

Within these, live projects come before frozen ones. A live project's dot is filled and a frozen
one's is a ring; hovering over a dot says which. Drag a project to reorder it; it keeps its place when it moves to another
section. A project moves only among those its section sorts alike.

**Up next** is the first project in Ready,
with what to do in it, why, and a button that does it. Under it, the other ready projects each
show what to do, the ones that need a next step have a Catch me up link, and on hover links to write a
next step or mark the project done,
and the waiting ones show what they wait on and for how long. Unfiled, at the bottom, opens to
your PRs, MRs and work items that no project holds. Clicking an item opens it in the browser.
When exactly one project points at an unfiled item, the item's button names it: Add to and the
project's name adds it there and stays on Home, and Other… picks another project. A project
points at an item when one of its items links to it, or when its work items, branches or item
titles name the same work item number. With several such items, one button adds them all.
Add to project… on any other unfiled item adds it to a project you pick and shows that project.

In a project, + Add on the panel's Items heading, ⌘⇧A, or "Add an item to the project" in the
palette adds an item. It takes what `ctx link` takes: a URL, a path, `pr 123`, `#456`,
`project!78`, `!78`, `owner/repo#12`, `Codeberg:owner/repo#12`, `branch` or `branch:name`, with a
branch read in the project's directory. It also lists your unfiled items to pick from.

The × on an item, shown on hover, removes it from the project. Only the project's link goes: the
PR, work item, branch or file itself stays as it is. ctx does not add a removed branch again by
itself, and adding the item puts it back. An item the project or a step of its plan waits on
stays until you remove that wait.

Project data, at the bottom of the panel, shows the folder that holds the project's files, and
Show in Finder opens it. Settings shows the folder that holds all of ctx's data.

A project fills the window. ‹ Home in the title bar, or ⌘B, goes back to Home, and shows how many
other projects have something new. ⌘K goes straight to another project. The project panel is on
the left, which ⌘I or Panel in the title bar hides, and the workspace is to the right. Drag the panel's right edge to resize it. The title bar names the
project and the active tab. Beside the project's name, the panel says where the project stands
on Home: Ready, Needs a next step, Waiting or Frozen. The workspace is a
set of tabs that keep running when you switch projects. It opens with one tab per window of the
project's saved layout, or one shell in the project directory. A frozen project opens with none
of them running, so looking at it starts nothing: Thaw starts them, and Open its terminals starts
them without thawing. Notes and PRs still open in tabs, and the saved layout stays as it was.

| Keys | What they do |
| ---- | ------------ |
| ⌘K or ⇧ ⇧ | Open the command palette |
| ⌘, | Open Settings |
| ⌘N | Make a project |
| ⌘T | Open a terminal in the current tab's directory |
| ⌘⇧T | Open a Claude tab in the project directory |
| ⌘⇧C | Have Claude catch you up in a new tab |
| ⌘W | Close the tab |
| ⌘⇧W | Wait on the current tab: a Claude tab waits for that session to stop or ask for input, and a PR or MR tab waits for any activity on it. This adds to what the project waits on now. A terminal or note tab opens the wait dialog. |
| ⌘⇧[ and ⌘⇧] | Move between tabs |
| ⌘I | Show or hide the panel |
| ⌘B | Go home |

A tab is named after its program and directory, such as `zsh · rvt`. A Claude tab's dot turns
teal while Claude works, as the panel's Claude sessions do. Double-click a tab to rename
it, and clear the name to go back. Every terminal has `CTX_PROJECT` and `CTX_TERMINAL` set, so the
Claude hooks and the commands below know which project and terminal they run in.

The panel has what to do next, the notes from last time, what changed since you left, items, Claude sessions, notes and the
journal, with buttons to freeze, thaw, set a wait on, or finish the project. Merged and closed
items fold into one line under the open ones, which names them. Clicking a PR or MR opens it in a
tab, clicking a file shows it in a tab, with Markdown rendered and other text shown as code, and
clicking another item with a web page, such as a work item, opens it in the browser. Each note shows who wrote it, Claude or you, and
when. A note opens in a tab as rendered Markdown and reloads when the file changes. Clicking a running Claude session shows its tab, and clicking a
frozen one resumes it in a new Claude tab. A session is listed by the name you gave it, the title
Claude gave it, or its first prompt. The three newest sessions of the last week that ended
without being frozen, such as when the app quit, are listed too and resume the same way.

The × on a session that isn't running deletes it, and Delete ended… deletes every ended session
of the project that isn't frozen. Deleting moves Claude's transcript to the Trash and takes the
session off the list.

Next, at the top of the panel, shows one thing to do: the plan's current step, or the first
sentence of the next step you wrote. It reads Now while a step is in progress. While what Claude
last finished is still new, its last message shows above Next.

- **Start in Claude** opens a Claude tab that takes the step, after checking that it still makes
  sense. It reads Go to Claude while a Claude session runs in a tab of the project, and shows
  that tab. A project must be live to start.
- **Catch me up** opens a Claude tab that looks at the project's PRs, work items and branches,
  says where you are in a sentence, and offers up to three things to do. Type a number, and
  Claude records the choice in ctx and does it.
- **Change…** sets something else to do next. With a plan, it adds a step to the plan.

Notes from last time, under it, unfolds to what you or Claude wrote when you last left the
project. Edit the handoff in the palette changes it without freezing the project.

The wait dialog lists what ctx can watch: any activity on any open PR or MR, which takes in the
ones you add to the project later, any activity, CI or a merge on each open PR or MR, any activity on or the end of each
open work item, a Claude session stopping, and a few times. Pick one or more: with several, the
first to happen ends the wait, and the project shows what happened. What the project waits on now
is already picked, so you add to a wait by picking more. The last row takes any text in the form
`ctx wait` takes. When ctx cannot check what you typed, the
dialog warns that no alarm will be set, and you remove the wait yourself. Setting a wait returns to the home view, where the
project now shows under Waiting (Frozen, for a frozen project), and a note names what it waits on.
When a wait ends while the app is in the background, ctx also posts a notification on macOS.

Mark done… asks first, since it closes the project's tabs and ends what runs in them. In any
dialog, Escape cancels and ⌘↩ runs the main button, which shows ⌘↩.

Clicking a PR or MR in the panel opens it in a tab with its title, state, branches, reviewers,
description and comment threads. Resolved threads are folded away, and Open on the web shows the
PR in the browser. You can reply to any open thread, resolve it, or add a comment on the PR.
Forgejo's API cannot resolve threads, so ctx posts the reply and asks you to resolve a Forgejo
thread on the PR's page.

The panel lists a project's first eight open items and folds the rest and the merged or closed
ones away. An item's second line shows only what needs you, such as replies that are due, and a
PR or MR with conflicts says so beside its state. Hovering over an item says when it was added.

Hovering over an open PR, MR or work item in the panel shows a Wait button. It opens the wait
dialog with only what ctx can watch on that item: any activity, CI finishing on a PR or MR, and
the item closing. The button stays in view, as Waiting, while the project waits on the item.

Ask Claude reads the open threads that wait on you, judges each comment against the code in a
checkout of the branch, plans a fix and drafts a reply. You edit the drafts and check the ones to
act on. Post checked replies sends them now, resolving the threads you chose. Have Claude fix and
reply saves the checked plans as a note and starts a Claude tab that makes the fixes, runs the
build and tests, commits and pushes, and then posts the checked replies with `ctx respond post`.
The tab shows the replies as posted once Claude has sent them. Nothing reaches the PR until you
post it or hand it to Claude.

Freezing opens a dialog with Doing, Next and what the project waits on as the project has them.
Draft with Claude has Claude write all three from the journal, the items and the project's
running Claude sessions, and leaves the fields you typed in alone. You can change all three,
freeze without waiting for a draft, and choose whether to close the project's tabs.
Choose from a list, beside Waits on, offers the same waits as the wait dialog.
Freezing returns to the home view, with a note that names the project and what it waits on.

The command palette opens with ⌘K, when you press Shift twice, or from Search in the title bar. It finds
projects, notes, items and journal entries, and runs the app's actions. Typing `>` limits it to
actions.

While the app runs, it refreshes items and clears wait conditions itself, unless a `ctx watch`
from ctx 0.3.0 already runs. The app saves a workspace's layout when you leave or freeze the
project, and only once you have opened, closed or renamed a tab, so looking at a project keeps a
layout that ctx 0.3.0 saved. Both versions read and write the same project files.

## Setup

Build and install both binaries from the repository root:

```sh
just install
```

ctx uses the same `az`, `glab`, `gh` and `claude` logins as rvt. The first run writes
`~/.config/ctx/config.toml` and stops until you fill in at least one of `[ado]`, `[gitlab]`,
`[github]` and `[[forgejo]]`. These take the same fields as rvt's (see
[the rvt README](../../README.md#configuration)), except that `owners` is optional in
`[github]` and `[[forgejo]]`. ctx follows the PRs you add rather than listing a board, so owners
only shorten repository names. ctx also reads
`ado.work_item_types` and `ado.done_states`, which choose the work items listed as yours. Their
defaults, `Bug` and `Product Backlog Item` until `Done`, `Removed` or `Closed`, match the Scrum
process. Without `[ado]`, ctx skips ADO items, and the same holds for the other forges.
A GitHub PR is named `owner/repo#12` and a Forgejo PR `Codeberg:owner/repo#12`, where `Codeberg`
is the `name` of its `[[forgejo]]` section. Their URLs work as well. A Forgejo instance without a
token shows public repositories only, cannot post replies, and finds none of your PRs for the home
screen.
In the app, ⌘, opens Settings, which saves to the same file and keeps its comments:

| Setting | In the file | What it does |
| ------- | ----------- | ------------ |
| App | `appearance` in `[app]` | `system` (the default) follows the system's light or dark appearance, and `light` and `dark` always use that one |
| Terminals | `terminals` in `[app]` | `app` (the default) matches the app, and `dark` keeps terminals dark |
| Start with closing the project's tabs checked | `close_on_freeze` in `[workspace]` | Sets how the freeze dialog starts |
| Have Claude suggest a summary afterward | `summarize_on_freeze` in `[claude]` | Writes a suggested summary after each freeze |

A change in Settings takes effect at once. After you edit the file yourself, start ctx again. A
program that is running in a terminal when the appearance changes may keep the colors it started
with.

The `[workspace]` section was called `[tmux]` before, and ctx still reads it under that name.

To let Claude Code sessions clear waits, merge the output of `ctx hooks` into the
`settings.json` of each Claude config directory you use, such as `~/.claude/settings.json`. The
hooks do nothing outside a terminal of the ctx app.

To let Claude read your projects and record its finished work in their journals, run
`ctx skill --write`. It installs the `ctx` skill under the Claude config directory set by
`config_dir` in the `[claude]` section, or under `~/.claude` when that is empty. It removes the
`ctx-update` skill that earlier versions installed. Run it again after you upgrade ctx; the home
view says when the installed skill is from another version.

The app asks GitHub once a day whether a newer ctx is out, and Home says so when one is. The
request reads the repository's public tags and carries nothing about you. To update, pull the
repository and run `just install`. Set `check = false` under `[updates]` in the config to turn the
check off. rvt shares the answer, so the two ask once a day between them.

## Commands

`ctx --help` lists every command. Most take `--project <name>`. In a terminal of the ctx app they
default to that terminal's project, which the app names in `CTX_PROJECT`.

- `ctx list` shows the projects and their state, `ctx done` hides a finished project and
  `ctx reopen` makes it live again.
- `ctx reviews` lists the PRs and MRs with comment threads that wait on you, with their project,
  id and title. It covers every project that is not done, and first fetches PRs and MRs that the
  app's background refresh has missed, such as while the app was closed. Run `ctx refresh` first
  for the state right now.
- `ctx wait <condition>` sets what a project waits on, and `ctx wait --clear` removes it.
- `ctx note`, `ctx clip`, `ctx import` and `ctx link` add notes, files and items.
- `ctx unlink <item>` removes an item. It takes what `ctx link` takes, and also the item's title
  or label, such as a link's `--title`.
- `ctx path [project]` prints the folder that holds a project's data, such as for
  `cd "$(ctx path tables)"`. With `--all`, or outside a project's terminal, it prints the folder
  that holds all of ctx's data.
- `ctx search <words>` searches notes, handoffs, the journal and item text in the current
  project, or in all projects with `--all`.
- `ctx refresh` fetches the items of every project, or of one, and clears the waits that are met.
- `ctx version` prints your version and asks GitHub at once whether a newer one is out.
- `ctx run -- <command>` runs a command and makes the project wait until it exits.
- `ctx respond post <item>` posts the checked replies saved for a PR or MR in the project and
  resolves the threads marked to resolve. Claude runs it after it pushes fixes the app handed it.
  On a Forgejo PR it posts the replies and lists the threads left for you to resolve.
- `ctx summarize <project>` and `ctx brief <project>` ask Claude for a summary of the last
  handoff or a brief on picking the project back up.

### Wait conditions

A wait condition says what a project waits on. With an active plan it blocks the plan's current
step, and the project waits only while no other step is ready. A wait on Claude or on a command is
the exception: it makes the project wait and leaves the plan alone. It can be:

- Claude finishing, asking for input or exiting, in any terminal of the project or only in this one
- a `ctx run` command exiting
- any activity on a PR, MR or work item, whichever comes first: on a PR or MR an approval, a vote
  for changes, a comment or a close; on a work item a comment, a change of state or a close
  (`ctx wait activity <item>`, or just `ctx wait <item>`)
- a PR or MR merged or closed, or its CI finishing
- a work item reaching a state
- a date passing
- free text that ctx shows but cannot check. Text that reads as one of the other forms and
  names an item of the project, such as `closed PR 4711`, is watched as that form. This also
  holds for the `Status: blocked on …` line of a step in a plan imported from Markdown, and it
  takes effect once the project holds the item
- any activity on any open PR or MR of the project (`ctx wait prs`). ctx watches the PRs and MRs
  the project holds: one you add later is watched from then on, and you can remove one
- several of these at once, with `or` between them, such as
  `ctx wait ci pr:4711 or closed wi:99 or until 2d`. The first one met ends the wait, and the
  project moves to Ready with what happened. `ctx wait --also <condition>` keeps what the project
  waits on now and adds to it

`ctx wait claude` in a terminal of the ctx app waits on the Claude session in that terminal, and
`--any` waits on any Claude session in the project.

### Plans

A plan holds a goal and steps, and a project has at most one active plan. Approving a plan in
Claude's plan mode, in a terminal of the ctx app, makes it the active one. Its step in progress
and its next step then take the place of Doing and Next in the handoff. Claude records progress
with `ctx plan`, whose `--help` lists the commands, and the Plan tab shows the steps, the notes and
the questions Claude has for you. Finishing the last step closes the plan.

### Notes

- `ctx clip` saves the clipboard, or stdin, as a note and asks for a title and source.
- `ctx note` opens `$EDITOR` on a new note.
- `ctx import <link or words>` asks Claude to find a Teams thread or email through the
  Microsoft 365 connector and saves a summary with the source link. Claude gets only the tools in
  `tools` under `[import]`, which default to the connector's read tools. An empty list turns
  import off.
- `ctx link <path>` adds a local file, such as a plan, which is indexed where it is.

### Claude

The hooks from `ctx hooks` run `ctx event`, which records Claude starting, stopping, asking for
input and ending in the project's `events.jsonl`. The ctx app sets `CTX_PROJECT` and
`CTX_TERMINAL` in each of its terminals, so each event names the project and the terminal it came
from.

When Claude works in a linked git worktree, the hooks add the worktree's branch to the project,
stored against the repository's main checkout. ctx checks at the start of each session and at the
end of each turn, and skips a branch the project already holds, one you removed from it, and a detached HEAD.

### Updates from Claude

`ctx update` adds a summary of finished work to a project's journal. With the `ctx` skill
installed, Claude runs it at the end of work on a PR, MR, work item or branch, and the journal
entry is headed `Claude:` and the items' labels.

```sh
ctx update pr:4711 --message "Addressed the review threads. One waits on the reviewer."
ctx update wi:98123 --add pr:4720 --message "Opened PR 4720 with the fix."
```

ctx writes to every project that is not done and that lists one of the items. A branch in a
worktree counts as the same branch in the main checkout. When no project lists the items, ctx
looks for projects holding an item linked to one of them, such as the PR of a listed branch or
the work item of a listed PR. When none does either, the entry goes to the current project, and
the items are added to it. `--add` adds items Claude created, such as a new PR for a listed work
item, to each project the entry went to. `--message -` reads the summary from stdin, and
`--project` names the project instead of searching.

## Files

```text
~/.config/ctx/config.toml
~/.local/share/ctx/
  projects/<slug>/
    project.toml      name, state, workspace and layout, items, wait condition
    journal.md        handoffs, state changes and Claude summaries, newest last
    snapshot.json     item states at the last freeze
    visit.json        item states when you last left the project
    events.jsonl      Claude and ctx run events, for wait conditions
    brief.json        the last Claude brief
    responses/        Claude's responses to PR and MR threads, one file per item
    notes/<date>-<title>.md
    plans/<plan>/     plan.toml, the plan, and log.jsonl, the changes to it
    plans/active      the active plan's name
  cache.json          the latest state of every item
  inbox.json          your PRs, MRs and work items, for the app's Unfiled section
  index.db            the search index; ctx reindex rebuilds it
  order               the order of your projects, one slug per line
  terminal-id         the last terminal number the app handed out
```

The `projects` directory is a git repository, and ctx commits after each freeze and state change.
`CTX_HOME` and `CTX_CONFIG_HOME` move the two directories, for testing.
