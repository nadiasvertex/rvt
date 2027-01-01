# rvt

rvt is a terminal board for open pull requests in Azure DevOps, GitHub and Forgejo and merge
requests in GitLab. It lists ADO PRs whose linked work items fall under a configured area path,
grouped by area, GitLab MRs in a configured group, grouped by project, and GitHub and Forgejo PRs of
configured owners, grouped by repository. Codeberg runs Forgejo, so it is configured as a Forgejo
instance. You can use any of the forges. The second pane shows the description and comments of
the item under the cursor, and `r` runs a Claude review whose findings you can check off for
posting.

The repository is a Cargo workspace. `crates/rvt` is the board, `crates/ctx` is a tool for
switching between projects (see [its README](crates/ctx/README.md)), and `crates/forge` holds the
Azure DevOps, GitLab, GitHub, Forgejo, git and Claude code they share. `crates/view` draws rvt's Markdown and
comment threads. `crates/ctx-core` holds ctx's projects and logic without a user interface, so the
ctx command line and the ctx app share them.

## Requirements

- For Azure DevOps, `az` with the `azure-devops` extension, logged in.
- For GitLab, `glab`, logged in to the configured GitLab host.
- For GitHub, `gh`, logged in to the configured GitHub host.
- For Forgejo, an access token for each instance, in an environment variable or printed by a
  command. Without one, rvt reads public repositories and cannot post or tell which PRs are yours.
- `git` with SSH access to the configured hosts, and `claude`, for reviews.

## Build and run

`rust-toolchain.toml` pins the Rust version, and rustup installs it on the first build. The GUI
crates that the ctx app is being built on need Rust 1.89 or newer.

```sh
cargo build --release
./target/release/rvt
```

The first run writes `~/.config/rvt/config.toml` and stops until you fill in at least one of
`[ado]`, `[gitlab]`, `[github]` and `[[forgejo]]`. The board is cached, so later starts show the last
board at once and refresh it in the background. The board also refreshes itself every five
minutes. Set `refresh_minutes` under `[board]` in the config to change the interval, or set it to
`0` to turn the timed refresh off.

rvt asks GitHub once a day whether a newer version is out, and names it in the header when one
is. The request reads this repository's public tags and carries nothing about you. `rvt --version`
prints your version and checks at once. To update, pull this repository and run `just install`.
Set `check = false` under `[updates]` to turn the daily check off.

## Configuration

The config file is `~/.config/rvt/config.toml`. `RVT_CONFIG_HOME` points rvt at another directory.
Only the forge sections have no defaults.

| Setting | Meaning |
| --- | --- |
| `ado.organization` | The organization URL, such as `https://dev.azure.com/your-org`. |
| `ado.project` | The project that holds the repositories and work items. |
| `ado.area_root` | PRs are listed when a linked work item is under this area path. |
| `ado.lookback_days` | Work items changed within this many days are searched for PR links. `365` by default. |
| `ado.ssh_host` | The SSH host that repositories are cloned from. `ssh.dev.azure.com` by default. |
| `gitlab.host` | The GitLab host, such as `gitlab.example.com`. |
| `gitlab.group` | The group whose open MRs are listed. |
| `github.host` | The GitHub host. `github.com` by default. |
| `github.owners` | The organizations or users whose open PRs are listed. |
| `github.repos` | Lists only these repositories, as `owner/name`, in place of all of the owners' repositories. |
| `github.involved` | Also lists open PRs anywhere that you wrote, were asked to review, or reviewed. `false` by default. |
| `forgejo.name` | The instance's name on the board, such as `Codeberg`. Each `[[forgejo]]` section is one instance. |
| `forgejo.host` | The instance's host, such as `codeberg.org`, with a path if the instance is served under one. |
| `forgejo.owners` | The organizations or users whose open PRs are listed. |
| `forgejo.token_env` | The environment variable that holds the access token. |
| `forgejo.token_command` | A command that prints the access token without asking for input. Use it in place of `token_env`. |
| `review.claude_command` | The program that runs Claude. `claude` by default. |
| `review.claude_config_dir` | The `CLAUDE_CONFIG_DIR` for reviews and diagnoses. Empty keeps your environment's. |
| `repo_areas` | Places a repository's PRs in an area when no linked work item names one. |
| `updates.check` | Whether rvt asks GitHub once a day for a newer version. `true` by default. |

The other settings are described in the template that the first run writes.

## Keys

Press `?` in rvt for the full list and a legend of the review badge at the end of each board row.

| Key | Action |
| --- | --- |
| `j` `k`, `gg` `G`, `Ctrl-d` `Ctrl-u` | Move |
| `za` or Space, `zM` `zR` | Fold a group or category, fold all, open all |
| `Enter` | Move into the details pane |
| `Tab`, `h` `l`, `J` `K` | Switch pane, scroll details |
| `u` | Only unresolved comments in details |
| `/`, `Esc` | Filter, clear |
| `m` | Only items I wrote or review |
| `w` | Only items to review, leaving out reviews you commented on until a thread needs you again |
| `r` | Run a Claude review |
| `d` | Diagnose a failed CI run |
| `f` | Show findings, or switch back to details |
| Space, `a`, `1` `2` `3` | In findings: toggle one, all, or one severity |
| `p` | In findings: post the checked findings, after `y` confirms |
| `A` | Approve the open or selected PR or MR, after `y` confirms |
| `x` | List the unresolved threads of the open or selected PR or MR, to resolve some |
| Space, `a`, `Enter`, `w` | In the thread list: check one, check all, resolve, or close as won't fix on Azure DevOps |
| `o` | Open in browser |
| `R` | Refresh |
| `q` | Quit |

## Details pane

The details pane renders the description, comments, and CI diagnoses as Markdown. Headings,
emphasis, inline code, links, lists, task lists, quotes, tables, and code blocks are styled for the
terminal. Diff and suggestion blocks color their changed lines.

Comments are grouped into threads. Each thread hangs from a gutter colored by its status: yellow for
open, magenta for pending, and green for resolved. Resolved threads are grayed out, and `u` hides
them. Each author keeps one color across threads, and your own comments are marked `(you)`. An open
thread ends with `↩ Your turn` when it waits on you, or `Their turn` when you wrote last.

## Board rows

Each board row shows the status as a colored glyph, the title, the author, and a review badge:
`R` while a review has findings nobody has posted, colored by the worst one, and gray once the
item has new commits. The badge goes away once findings are posted.

## Top of the board

rvt fetches the comment threads of items you wrote, items you review, items open for review, and
items you posted findings to, and uses them to fill two sections at the top of the board.

- **To approve** moves items out of their area or project group, newest comment first. It lists
  items you did not write and that are not approved. You must have commented on the item, and
  each thread you commented on is resolved or has the author's reply last.
- **Needs me** lists each open thread that waits for your reply, newest first: any thread on an
  item you wrote where someone else spoke last, and any thread you joined on someone else's item
  where someone answered you.

An item you approve leaves To approve and the `w` view as soon as you confirm. It comes back if the
vote fails, or if the forge drops your approval, as it may after new commits.

An item you post findings to leaves them as soon as you confirm, too. It comes back if nothing could
be posted, or when someone answers or your threads are resolved.

Otherwise, rvt treats an item as approved based on its overall status. A GitLab MR that can merge
but that nobody approved still counts as open for review.

## How ADO PRs get an area

PRs have no area path of their own. rvt reads work items under `ado.area_root` that changed within
`ado.lookback_days` and have links, then takes the area of the work item that links each active PR.
A PR with no linked work item under the area root is left off the board unless its repository is listed in
`[repo_areas]`.

## Reviews

`r` reviews the selected item. rvt keeps a blobless bare clone of each repository under
`~/Library/Caches/rvt/repos/`, fetches the item's head and target branch, and checks out the head
commit in a temporary worktree. It runs `claude -p` there with read-only tools (Read, Grep, Glob,
and `git diff`, `git log`, and `git show`). The prompt is `~/.config/rvt/review-prompt.md`, which
rvt writes on first run, followed by the commits to compare and the output format.

Each finding has a severity, a file and line, a title, and a body. rvt checks the line against the
diff hunks. A finding inside a hunk can be posted on that line. Any other finding will be posted as
a PR comment that names its location. High and medium findings start checked.

`p` in the findings view posts the checked findings that have not been posted yet. rvt asks
for `y` first. It refuses a stale review, and it checks that the item's head commit still matches the
reviewed commit before it posts anything. An inline finding becomes a comment on its line: an ADO
thread on the right side of the diff, a GitLab discussion on the new line, or a GitHub review
comment on the right side of the diff, or a Forgejo review of one comment on the new line. GitLab
also needs the old line for an unchanged context line, which rvt reads from the MR's diff. Other findings become PR
comments that name their location. Posted findings show `[✓]` and are skipped by later posts. If
some posts fail, the first error is shown and `p` retries only the ones that did not post.

Reviews are saved under `~/Library/Caches/rvt/reviews/` and survive a restart. A review whose item
has new commits shows as stale. At most `review.max_parallel` reviews run at once, and the rest
wait in a queue. On the board, a row ends with a spinner while its review runs and `R` once it is
done, colored by its worst finding.

Reviews run `review.claude_command`. When `review.claude_config_dir` is set, rvt sets
`CLAUDE_CONFIG_DIR` to it, because a shell alias that sets the variable does not reach rvt's child
processes. `review.model` defaults to `opus`. Set it to another alias or model name, or leave it empty for the `claude` default.

## CI failures

A GitLab MR shows `CI failed` when its head pipeline has failed, and `CI running` while the head
pipeline is running. rvt reads the pipeline itself, because GitLab's merge status can still read
`checking` or `mergeable` after a failure. A merge conflict is shown before CI.

A GitHub PR takes its CI state from the combined checks of its head commit. An approved PR shows
`Ready` when it merges cleanly and its checks pass. rvt does not read GitHub's full merge state,
because GitHub takes seconds per page of PRs to work it out, so `Ready` does not account for branch
protection rules such as a branch that must be up to date.

A Forgejo PR takes its CI state from the combined commit status of its head commit. Forgejo's API
does not say whether a PR has the approvals its branch needs, so an approved Forgejo PR shows
`Approved` and never `Ready`. Forgejo's API cannot resolve a conversation, so a thread is resolved
on the PR's page.

`d` diagnoses a failed PR or MR. rvt reads the logs of the failed jobs, following child pipelines
on GitLab, and keeps the last lines of each. On GitHub and Forgejo it reads the failed Actions jobs of
the head commit. A Forgejo version without Actions runs in its API cannot be diagnosed. Checks from other CI services have no logs that rvt can read. `diagnose.triage_model` (`haiku` by default) sorts the failure as
either trivial, such as lint, a build error, or an infrastructure problem, or as a test failure.
A trivial failure shows a one-line summary. A test failure gets a checkout of the head commit, and
`diagnose.fix_model` (`sonnet` by default) reads the code and gives a cause and a fix. The
diagnosis is saved under `~/Library/Caches/rvt/diagnoses/`, and it is marked stale when the MR has
new commits. Diagnoses run under the same Claude setup as reviews.

## Tests

```sh
cargo test
cargo test live -- --ignored --nocapture   # renders the live board as text
```

The live test reads `RVT_W`, `RVT_H`, and `RVT_KEYS` to set the screen size and replay keys.
`RVT_CONFIG_HOME` points the live tests at another config. A config with only a `[github]` section
that names a public repository, or a `[[forgejo]]` section without a token that names a public
owner, shows a live board without signing in to the other forges.
`RVT_REVIEW=gitlab-parser-1402 cargo test live_review -- --ignored --nocapture` runs one real
review and prints the findings. `RVT_DIAGNOSE=gitlab-parser-1366 cargo test live_diagnose --
--ignored --nocapture` runs one real CI diagnosis and prints the detail pane.

## License

rvt and ctx are released under the [MIT License](LICENSE).
