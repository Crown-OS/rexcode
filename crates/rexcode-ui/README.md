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

## Keyboard

In chats, Enter sends and Shift+Enter adds a line. Set
`REXCODE_SEND_KEY=ctrl-enter` to reserve Enter for new lines.
Ctrl+Enter works in both modes. The file editor always uses Enter for new lines.

## Files

**Files** browses the directory `rexcode` was started in and edits UTF-8 text up to 256 KiB and 2,000 lines. Ctrl+Enter saves. A save that finds the file changed or removed keeps your edits and offers to reload or overwrite. Opening or reloading over unsaved edits asks first. Git status is shown when the directory is in a repository; **Refresh** updates it.

Unsaved edits are kept while you switch views, and closing the window prompts you to save or discard them.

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

- An unacknowledged submission is retried only within the running app. The draft transfer slot survives restart. Ordinary editor drafts and theme choice are temporary.
- A turn that fails after its message was added has no retry button.
- Failure notices are built from events, so those folded into a snapshot are not shown.
- One thread serves all requests. A stalled request delays the others for up to 30 seconds.
