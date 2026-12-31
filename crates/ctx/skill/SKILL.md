---
name: ctx
description: Read and update the user's ctx projects. Use when a prompt says to use the ctx skill, when you need background on the project you are working in (its PRs, MRs, work items, branches, notes, handoff and journal), and after finishing a unit of work tied to a pull request, merge request, work item (ticket) or git branch, such as pushing commits, addressing review threads, finishing a review, or filing or updating a ticket, to record it in the project's journal. Also use when the session starts with an active ctx plan, when the user asks to follow, track, change or export a plan, and before and after each step of a plan, to record progress in ctx instead of editing a Markdown plan file. Also use before the message that ends a turn of work in a terminal of the ctx app (CTX_PROJECT is set), because the app shows that message's first line as the project's recap. Skip the journal entry for questions and reading that change nothing.
---

# ctx projects

The user tracks their work with `ctx`. A project holds PRs, MRs, work items, branches, files and
links. It keeps a handoff (what the user is doing and the next step), an optional wait condition,
a journal, and notes. With an active plan, the plan's step in progress and next step are the
handoff, the user adds a Left off note for what the plan doesn't record, and each wait belongs to
a step of the plan. The ctx app runs a workspace of terminals for each project, and Claude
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

When the work finishes a step of the active plan, add `--step <step>` to `ctx update`. It marks
the step done and writes one journal entry, so don't also run `ctx plan done`.

## Plans

A project can hold plans, and marks at most one as active. ctx keeps a plan as structured data:
a goal, steps with stable IDs (`s1`, `s2` and so on), checks on each step, notes, decisions and
questions for the user. The app shows the plan to the user as you work, so record progress with
`ctx plan` commands rather than by editing a Markdown plan file.

### Where plans come from

- When the user approves a plan in plan mode inside a ctx terminal, ctx captures it as the active
  plan and tells you its step IDs. Don't import it again.
- When the session starts, ctx gives you a summary of the active plan: the goal, the current step
  and its checks, what comes next, and questions waiting for the user. Without that summary, run
  `ctx plan show` before work that may belong to a plan. `ctx plan show --full` prints every step.
- When the user asks you to track an existing plan file, run `ctx plan new --from <file>`. Run it
  again after the file is edited by hand: steps whose titles match keep their progress.
- Start an empty plan with `ctx plan new --title T` only when the user asks for one.
- When you write a plan in plan mode, give each step a `### Step N: Title` heading under
  `## Steps`. When a step cannot start until other steps are finished, put a line such as
  `Needs: steps 1 and 3.` right under its heading. Don't add one only because the step comes
  later: needs are for real dependencies, and the app draws them.

### Follow the plan

Work from the current step unless the user asks for another. Name a step by its ID, or by a
unique start of its title.

```sh
ctx plan start s4                       # before you work on the step
ctx plan check s4 2                     # when the step's second check holds
ctx plan note s4 -m "<text>"            # something the next session should know
ctx plan done s4 -m "<summary>"         # when the step is finished
```

- Start a step before you work on it, so the app shows what you are doing.
- Tick a check only when it holds: the test passes, the command works, the user confirmed it.
- Add a note when you learn something that whoever works on the step next needs, such as a dead
  end, a surprise in the code or a command that works. Not for routine progress.
- Finish a step with a summary written as for `ctx update`: two to four plain sentences on what
  changed and what is left. `ctx plan done` writes the journal entry, so it replaces
  `ctx update` when the step touched no item. When it did touch one, run
  `ctx update <item>... --step s4 --message "<summary>"` instead.
- The current step is the one in progress, else the first step that is not blocked and whose
  needs are all finished. Don't start a step that waits on unfinished needs unless the user asks;
  `ctx plan start` warns when it does.
- If a step turns out not to be needed, run `ctx plan skip s4 -m "<reason>"`.
- If a step waits on something outside your control, run `ctx plan block s4 <condition>` with a
  condition as `ctx wait` takes it, such as `ci pr:4711` for an item of the project, or free
  text. ctx watches every blocked step and unblocks it when the condition is met, and the
  project only counts as waiting while no other step is ready, so carry on with a ready step.
  `ctx plan unblock s4` undoes it. With an active plan, `ctx wait` blocks the current step,
  unless a step already waits on the same kind of thing (a time, or the same kind of wait on one
  item); that step then waits on the new condition instead. `ctx wait claude`
  and `ctx run` are about what runs now, so they make the project wait and leave the plan alone.

Finishing or skipping the last open step finishes the plan. Don't run `ctx plan finish` or
`--abandon`, and don't make another plan active, unless the user asks.

### Decisions and questions

- When you settle a choice the plan left open, record it:
  `ctx plan decide "<what>" --why "<reason>"`.
- When the plan leaves a choice to the user, ask with `ctx plan ask "<question>"` instead of
  guessing, then tell the user in one line. Carry on with other steps if you can. The user
  answers in the app, and the answer reaches you with their next prompt.
- When the user answers in the conversation instead, record it with
  `ctx plan answer <question> "<answer>"`.

### Change the plan

Change the plan rather than working around it, so it stays true to the work:

```sh
ctx plan add "<title>" --after s4 --body -     # a new step, body on stdin
ctx plan next "<title>"                        # a detour to do next, after the step in progress
ctx plan edit s5 --body -                      # replace a step's body
ctx plan edit s5 --title "<title>"
ctx plan move s6 --after s3
ctx plan needs s6 s3 s4                        # s6 cannot start before s3 and s4 are finished
ctx plan needs s6 --none
```

When the user wants something done before the plan's next step, add it with `ctx plan next`
rather than working on it outside the plan. Say what you changed in one line. For a large
rewrite, tell the user first.

### Export

Run `ctx plan export` when the user asks for the plan as Markdown, and before committing a plan
file. It writes the plan's file, or stdout when the plan has none; `--to <file>` sets the file.
Don't edit the exported file to record progress: the next export overwrites it.

## What is next

The app shows one next step at the top of the project, so keep it true and short: one action in
at most 12 words that start with a verb. Put reasons and details in the plan or the journal.

- With an active plan, the next step is the plan's current step. `ctx plan start <step>` takes up
  another one, and `ctx next "<step>"` adds one to the plan.
- Without a plan, set it with `ctx next "<step>"` when you finish what it says, or when the user
  picks something else to do.

## Your last message

When you stop, the app shows the first line of your last message on its home view, beside the
project and cut at 200 characters. The user reads it to decide which project to pick up, often
hours later and with none of the conversation in mind.

In a terminal of the ctx app, where `CTX_PROJECT` is set, start the message that ends your turn
with a one-line recap of where the project stands: what is done, and what is left or what the
work waits on.

- Recap the project, not the last thing you did. "PR 4711 has both parser fixes and CI is green;
  it waits on Dana's review" tells the user where they are. "Both are done:" does not.
- Write one or two plain sentences on one line, under 200 characters, that make sense without
  the conversation. Name the PR, work item or step rather than "it" or "the fix".
- Put nothing before it: no heading, list, table or lead-in such as "Summary:". ctx takes the
  first line that is not blank and drops the rest.
- Give the details after it, as you otherwise would.

When the turn only answered a question and changed nothing, start with the answer in one line
instead.

## Other commands

Run these when the user asks for them or the task calls for them:

- `ctx link <item>` adds a PR, work item, MR, branch, path or URL to the project.
- `ctx unlink <item>` removes one from the project, only when the user asks for it.
- `ctx path [project]` prints the folder that holds the project's data.
- `ctx reviews` lists the PRs and MRs of every open project with comment threads that wait on the
  user.
- `ctx clip --title T --source ai` saves stdin as a note, such as findings worth keeping.
- `ctx wait <condition>` sets what the project waits on, or with an active plan what its current
  step waits on: `activity <item>` (any comment, vote or
  change of state), `closed <item>`, `ci <item>`, `state <item> <state>`,
  `until <30m|2h|3d|thu|YYYY-MM-DD>`, `claude`, or free text. `prs` waits on any activity on
  any open PR or MR of the project, and takes in the ones added to the project later. Put `or` between conditions to wait on several at once, such
  as `ctx wait ci pr:4711 or closed wi:98123 or until 2d`: the first one met ends the wait.
  `ctx wait --also <condition>` adds to what the project waits on now, where plain `ctx wait`
  replaces it. `ctx wait --clear` removes it.

  When work waits on more than one thing, set them all in one wait rather than the likeliest
  one, so the user does not have to check the others by hand.

  Name an item of the project whenever the wait is about one, such as `closed PR 4711` in place
  of `the merge of the parser PR`: ctx watches an item and ends the wait by itself, but it can
  only show free text, and after a week asks the user to check on it. Add the item to the
  project first when it is not there. The same holds for `ctx plan block` and for
  `Status: blocked on …` in a Markdown plan.
- `ctx run -- <command>` runs a long command and makes the project wait until it exits.
- `ctx respond post <item>` posts the checked replies saved for a PR or MR and resolves the
  threads marked to resolve. Run it after you push the fixes the app handed you.

Don't freeze, thaw, finish or reopen a project unless the user asks: those change what the user
sees in the app.

## When ctx is missing

If `ctx` is not installed, or it reports that no project matched, tell the user in one line and
carry on. Don't retry with other items or guess a project name.
