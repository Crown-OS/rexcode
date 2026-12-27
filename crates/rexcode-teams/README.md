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
