# rexcode-ui

The `rexcode` desktop: a dashboard (the default) and chats, in light or dark, on CrownUI.

## Build from the repository root

Run `scripts/toolkit.sh --desktop` in a fresh checkout to fetch the reviewed
CrownUI branch revision and its siblings. The default toolkit pin stays on the
upstream baseline. Run `scripts/check-desktop.sh` with Wayland and EGL development
libraries installed. Start `rexcoded --provider claude`, then launch
`crates/rexcode-ui/target/debug/rexcode` in a Wayland session with the matching
Impeller library on the dynamic loader path.

The desktop keeps conversation IDs in `$XDG_STATE_HOME/rexcode/ui-conversations.json`.
CLI conversations appear only if linked by a task.

## Run file

Set `REXCODE_RUN_PATH` to the state.json of a rexcode-team run.
A smaller task list is also accepted.

```json
{"tasks": [{"id": "M2-W5", "title": "Dashboard and shell", "status": "running"}]}
```

`status` is one of `pending`, `ready`, `running`, `review`, `blocked`, `integrated`, `verified`. Optional fields: `owner`, `dependencies`, `worktree`, `agent`, `pending_input`, `tests`, `critiques`, `merge`, `conversation`.

## Layout

`src/ui` draws a `present::Snapshot` of the `Controller` and forwards actions to it. A 100 ms timer calls `Controller::tick`, which sets the poll rate. The run file is read again every two seconds.

Ctrl+Enter sends. **Retry** resends a command that got no receipt, unchanged. A message the daemon refused to add offers **Edit and resend**, which puts it back in an empty composer.

## Limits

- An unacknowledged submission is retried only within the running app. Drafts and the theme choice are not saved.
- A turn that fails after its message was added has no retry button.
- A chat whose creation failed stays in the list without a title.
- Failure notices are built from events, so those folded into a snapshot are not shown.
- One thread serves all requests. A stalled request delays the others for up to 30 seconds.
