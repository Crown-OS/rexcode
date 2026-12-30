# rexcode-teams

Runs an approved task graph with parallel Claude Code writers, read-only Codex
critiques and local integration. It never pushes or publishes.

## Commands

```
rexcode-team [options] plan <plan.json>        validate, critique and record a run
rexcode-team [options] approve <run> <digest>  approve that exact plan and base
rexcode-team [options] run <run>               execute an approved run
rexcode-team [options] resume <run>            continue a stopped run
rexcode-team [options] status <run>            show tasks, revisions and findings
rexcode-team [options] accept <run> <revision> accept serious findings on a revision
rexcode-team [options] cancel <run>            stop agents and checks
```

Options:

- `--repo <dir>` — repository for `plan`. Defaults to the current directory.
- `--state-dir <dir>` — run state and worktrees. Defaults to
  `$XDG_STATE_HOME/rexcode/teams`, then `~/.local/state/rexcode/teams`. It must
  be outside the repository.
- `--claude <program>`, `--codex <program>` — agent executables.

Exit status is 0 on success, 1 on error, 2 on wrong usage and 3 when `run` or
`resume` stops without integrating.

## Reusable engineering workflows

A workflow catalog is a local, versioned collection of project context,
specialist role profiles, templates, imported issues, and run proposals.
The new **Dashboard → Workflows** tab shows the catalog, lets you propose
manual workflows, check due schedules, and assign imported issues to a
matching template. The definitions editor lets you edit and validate the
project, specialist and template JSON without losing the inbox or already
queued plans. It does not start or approve a team run.

Start with [an example catalog](examples/workflows.json). Review and adapt the
project context, owned paths and test commands for each checkout before
importing. A project's optional `repository` is an absolute local checkout
path; a proposal freezes this binding. The catalog does not contain provider
credentials. Specialist role guidance is included in each compiled task's
prompt; the team runner still uses its existing Claude Code writer and
independent Codex critic roles.

```sh
rexcode-team workflow catalog init
rexcode-team workflow catalog import crates/rexcode-teams/examples/workflows.json
rexcode-team workflow catalog show
rexcode-team workflow propose manual-review example-request-001
rexcode-team workflow tick-now
```

The default catalog is `$XDG_STATE_HOME/rexcode/workflows.json` (or
`~/.local/state/rexcode/workflows.json`). Use `REXCODE_WORKFLOW_CATALOG` to
point both desktop and CLI at another catalog, or `--catalog FILE` for a
single CLI invocation. Definitions can be edited in a reviewed JSON file and
reimported; imports preserve existing proposals and inbox assignments. A
corrupt or incompatible catalog reports an error rather than silently resetting.

### GitHub and Linear task inbox

Import read-only snapshots from a specific repository or Linear workspace/team.
Rexcode normalizes the issue identity and deduplicates refreshes, preserving
local assignments. An import does not change any remote issue or assign it
automatically. Use the Dashboard or the CLI to select an eligible workflow.

```sh
rexcode-team workflow inbox import github owner/repo github-issues.json
rexcode-team workflow inbox assign github owner/repo 42 example bug-fix
rexcode-team workflow inbox import linear workspace:ENG linear-issues.json
rexcode-team workflow inbox assign linear workspace:ENG ENG-42 example linear-bug-fix
```

GitHub snapshots may be produced by
[`gh issue list`](https://cli.github.com/manual/gh_issue_list) with fields
`number,title,url,state,labels,updatedAt`; Linear accepts an array of issue
objects or [GraphQL paginated nodes](https://linear.app/developers/pagination)
with identifier, title, url, state name, labels and update timestamp. Each
source project key is part of the local issue identity. Import additional pages
explicitly. Missing records are not deletions.

The CLI also supports explicitly fetching bounded read-only pages from each
tracker, without editing remote issues:

```sh
# Uses the host's existing GitHub CLI sign-in.
rexcode-team workflow inbox fetch github owner/repo 50
# Set LINEAR_API_KEY securely in the calling environment using a read-only,
# team-limited key. Do not put a key in the catalog or shell command.
rexcode-team workflow inbox fetch linear workspace:ENG ENG 50
# Repeat with the returned next cursor as the final argument if needed.
```

The Linear fetch uses a fixed query scoped to the supplied team key and the
official Linear GraphQL endpoint; the local workspace-qualified key prevents
collisions between similarly named teams. It requires `curl`; no tracker
credential is stored in the catalog. Network and credential setup are explicit,
never triggered when the workflow dashboard opens. Failed/partial fetches leave
the catalog unchanged.

### Proactive tracker subscriptions

A subscription is an explicit mapping from a GitHub repository or Linear
workspace/team to a project and matching issue-triggered workflow. The example
catalog ships with subscriptions **disabled**. Edit the definitions in the
desktop or a reviewed JSON catalog to enable a mapping after replacing the
example source with your own. A subscription includes:

```json
{
  "id": "github-bugs",
  "source": "github",
  "source_project": "owner/repo",
  "project": "example",
  "workflow": "bug-fix",
  "enabled": true,
  "interval_seconds": 900,
  "limit": 50,
  "accepted_statuses": ["OPEN"],
  "required_labels": ["bug"]
}
```

For Linear also supply `linear_team_key` (e.g. `ENG`) and a
workspace-qualified `source_project` (e.g. `workspace:ENG`), matching the
Linear issue-triggered workflow. Status and label matching is
ASCII-case-insensitive and all required labels must be present. An enabled
mapping requires a nonempty accepted status list and a refresh interval of
at least 60 seconds.

```sh
rexcode-team workflow refresh-due
```

Run this command explicitly, or configure a separate opt-in user timer to
invoke it periodically. It fetches bounded first pages only for enabled due
subscriptions, imports the issue snapshots, and creates local review proposals
for issues matching the filters. It does not overwrite an issue's different
existing assignment. The refresh is checked again against the exact current
configuration before writing the catalog; failure or a changed/disabled
subscription does not record success. A repeated refresh does not duplicate a
proposal. Both tracker fetches require the authentication setup described above.
No tracker mutations, agent execution, or approval occurs during refresh.
The Workflows dashboard presents the configured subscriptions and the last
successful refresh. First pages are bounded rather than complete tracker
mirrors: use explicit snapshot import or fetch with a cursor for further
history. Use the CLI to approve and execute a reviewed proposal.

The assignment produces a reviewable proposal keyed by project, template,
source and issue identity. External issue text stays separate from the
generated instructions. Review the issue and create your own trusted context
file before handing off an issue proposal. The current workflow runner does
not use imported issue text as instructions automatically.

### Run a proposal

```sh
rexcode-team workflow catalog show
rexcode-team workflow export-plan 'PROPOSAL_KEY' reviewed-context.txt
rexcode-team --repo /absolute/path/to/project workflow handoff 'PROPOSAL_KEY' reviewed-context.txt
rexcode-team approve RUN_ID DIGEST
rexcode-team run RUN_ID
```

Export is read-only. Handoff is an explicit action: it creates the existing
team plan and invokes its normal plan critique. For an issue proposal,
provide a human-reviewed context file. The plan and target revision must
still pass the original approval gate, then the user explicitly runs it.
The workflow catalog records the linked run ID, and the Workflows dashboard
shows a bounded summary of recent linked run states and recorded findings.
Missing or invalid snapshots are shown as unknown. For full progress, findings,
revisions and results, open the existing Tasks dashboard with the run file
(`REXCODE_RUN_PATH`). If your CLI uses a custom `--state-dir`, point the
desktop at the same directory with `REXCODE_TEAM_STATE_DIR`.

### Proactive proposals

A schedule template defines a Unix-time interval. Running `workflow tick-now`
periodically (for example, from a user-configured systemd timer or cron) creates
one proposal per current interval per template. Repeated ticks in the same
interval are deduplicated; missed intervals are not replayed. You may also use
`workflow tick UNIX_SECONDS` for deterministic testing. The timer must be
enabled by the programmer, and proposes work only; it never automatically
approves or dispatches an agent, modifies external issues, or publishes code.
Use the visible proposal queue and the existing review/authorization path to
decide what to execute.

Example user timer configuration (substitute the installed absolute
`rexcode-team` path and use your own catalog). Save these as
`~/.config/systemd/user/rexcode-workflows.service` and
`~/.config/systemd/user/rexcode-workflows.timer` respectively:

```ini
[Unit]
Description=Check Rexcode workflow schedules

[Service]
Type=oneshot
ExecStart=/absolute/path/to/rexcode-team workflow tick-now
```

```ini
[Unit]
Description=Check Rexcode workflows periodically

[Timer]
OnCalendar=*-*-* *:00/5:00
Persistent=true

[Install]
WantedBy=timers.target
```

Enable or disable this optional **proposal-only** timer yourself with
`systemctl --user enable --now rexcode-workflows.timer` or
`systemctl --user disable --now rexcode-workflows.timer`. It does not enable
unattended worker execution or tracker polling. To poll configured trackers,
enable a separate user timer for `workflow refresh-due` only after reviewing
and enabling the subscriptions.

If you want previously approved runs to be picked up without another
manual command, explicitly run `rexcode-team workflow work-once` or
configure a **separate** user timer for that command. It processes at most
one linked run that is already approved, rechecks approval and cancellation
under the existing run lock, never approves a proposal, and never resumes
paused, failed, cancelled or already completed runs. It performs the same
local integration as an explicit `run` and never pushes. Keep this opt-in
worker separate from the proposal-only timer; stop it before changing your
execution policy.

## Plan format

```json
{
  "goal": "Add greeting and farewell",
  "target": "main",
  "max_writers": 2,
  "timeout_seconds": 3600,
  "checks": [["cargo", "test", "--workspace"]],
  "tasks": [
    {
      "id": "greeting",
      "files": ["src/greeting.rs"],
      "depends_on": [],
      "prompt": "Implement the greeting.",
      "checks": [["cargo", "test", "greeting"]],
      "commit": "feat(greeting): add greeting"
    }
  ]
}
```

| Field | Rules |
| --- | --- |
| `target` | Local branch. Defaults to the checked out branch. |
| `max_writers` | 1 to 6. Defaults to 6. |
| `timeout_seconds` | Limit for each agent or check process. Defaults to 3600. |
| `checks` | Optional argv arrays run on the integrated revision. |
| `id` | Unique. Lowercase letters, digits, `-`, `_`. At most 48 characters. |
| `files` | Owned repository paths. A trailing `/` owns a directory. No globs or `* ? [ ] { } ( ) , \`. |
| `depends_on` | Task ids. Cycles are rejected. |
| `checks` (task) | At least one argv array. No shell is added. |
| `commit` | Optional conventional commit subject. |

Unknown fields are rejected. Tasks with overlapping files run one after another.

## Lifecycle

1. `plan` pins the target's revision and asks Codex to critique the plan. It
   prints the findings and a digest of the plan, target and base revision.
2. `approve` takes that digest. A moved target needs a new plan and approval.
3. Each writer gets its own worktree and branch, holding the base and its
   dependencies. Changes outside its files fail the task. The runner makes one
   signed-off commit, checks it in a fresh worktree and has Codex critique it.
4. Commits are cherry-picked onto a temporary integration branch, which is
   checked and critiqued again. Only then is the target fast-forwarded. A
   checked out target must be clean.

`high` or `critical` findings pause the run until `accept` names the exact
revision. Any failed or malformed agent result, failed check, conflict or
missing sign-off stops the run and leaves the target unchanged. `resume`
reuses passing commits and reviews. Other work starts again in a new worktree.
Writer and failed worktrees are kept; remove them with `git worktree remove`.

Set the Git author name and email before a run. The runner uses git commit -s. If you enable Git commit signing, configure it to work without a prompt.

## Limits

- This is not an OS sandbox. Checks run writer-produced code with your
  permissions. Approve only checks and plans you are willing to run that way.
- Writers get file tools only, limited by Claude Code permission rules and
  checked afterwards inside their worktree. Your own Claude user settings still
  apply and can widen what they may touch outside it.
- Use `cancel` to stop a run. Interrupting `rexcode-team` with a signal can
  leave agent processes running.
