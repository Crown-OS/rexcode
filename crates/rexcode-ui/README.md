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

## Chat workspace

Use **New chat** to start a conversation. Filter the sidebar by title or
choose **Show archived** to restore a chat. Archiving only hides a chat
locally. It leaves the conversation and any running turn on the daemon.
Use **Move draft** in one chat and **Insert draft** in another to append
after the destination text. Use **Attach chat** to append a title and ID
without sending the other transcript. In the main composer, type `@` and
part of a filename to insert a link. The picker scans project filenames
on a worker, skips symlinks, and can include files ignored by Git.
Selecting a file sends nothing. Check the path in your draft before sending.

Draft text and attached chat references are saved locally as plain text
in `ui-conversations.drafts` with mode 0600. The writer batches edits for
500 ms of quiet time or two seconds of continuous typing. A crash can
lose recent edits. Failed sends keep the draft. Opening the same chat in
two windows can cause a later save to replace the other window’s text.

Choose **Split** beside another chat to add it to the workspace. The grid
holds up to six chats. Each pane has its own input, send and interrupt
actions. Drag dividers to adjust sizes or focus a divider and press the
arrow keys. Home restores even sizing. **Jump to latest** returns to the
bottom of one chat. **Main** exchanges it with the primary pane. Use **Running** to
find a working chat or interrupt its turn without switching chats.

The desktop remembers open tabs, the active chat and its split layout. It still starts
on Dashboard. **Appearance** stores theme, accent and text weight for the
next launch. **Hide reply emails** masks recognized email addresses in
assistant replies only. Partial addresses may appear while streaming.
Search, stored content and provider traffic remain unchanged.

The sidebar shows elapsed time for changes observed locally. Unknown
times stay blank. Background turn notifications can be dismissed or
disabled for this window.

## Keyboard

| Shortcut | Action |
| --- | --- |
| Ctrl+1 through Ctrl+9 | Open the corresponding sidebar chat after filtering and folding |
| Ctrl+B | Hide or show the sidebar |
| Ctrl+K | Search screens and chat titles |
| Ctrl+F | Find text in the main transcript |
| Ctrl+L | Focus the main chat composer |
| Alt+Left / Right | Go back or forward |
| Ctrl+Tab / Ctrl+Shift+Tab | Next or previous chat tab |
| Ctrl+W | Close the current chat tab |


In chats, Enter sends and Shift+Enter adds a line. Set
`REXCODE_SEND_KEY=ctrl-enter` to reserve Enter for new lines.
Ctrl+Enter works in both modes. The file editor always uses Enter for new lines.

## Files

**Files** browses the directory `rexcode` was started in and edits UTF-8 text up to 256 KiB and 2,000 lines. Ctrl+Enter saves. A save that finds the file changed or removed keeps your edits and offers to reload or overwrite. Opening or reloading over unsaved edits asks first. Git status is shown when the directory is in a repository; **Refresh** updates it.

Unsaved edits are kept while you switch views, and closing the window prompts you to save or discard them.

**Autosave** starts off. When enabled, it waits for a second of quiet
after editing, uses the manual save revision check and stops on conflict.
**Hide Dotfiles** filters the listing.

The files worker checks the open file and directory every 400 ms. It
reloads clean text and keeps local edits on conflict. If the file changes
again after a conflict, **Overwrite** checks the revision again.

Choose **Show Changes** to inspect staged, unstaged and untracked files in
a Git project. **Refresh changes** rereads the status and selected diff.
The unified preview shows at most 512 KiB, 5,000 lines and 1,000 characters
per line. **Show Branches** lists local and remote-tracking branches.
Select one to compare its commit with tracked files under the project
directory. Use **Refresh comparison** after editing. **Show Files** returns to the editor.

## Rich replies

Assistant replies support Markdown headings, lists, fenced code and
scrollable tables. Project file links appear below the reply and open the
editor without selecting a line. Navigation scans up to 128 KiB and
1,024 candidate markers and offers up to 32 links. HTML stays literal. A fenced block named `chart` can
display a JSON line or bar chart. Invalid chart data stays visible as code.

```chart
{"type":"bar","x":["Jan","Feb"],"series":[{"name":"Build","values":[42,38]}]}
```

## Terminal

Start `rexcode-terminal serve` as your user. Opening **Terminal** alone
starts no program. **Start shell** uses the desktop working directory.
**Find sessions** lists sessions for reconnection. Ctrl+] detaches and
leaves the process running. **End session** removes the session. Use
Shift+PageUp or Shift+PageDown for scrollback and Ctrl+Shift+V to paste.
The desktop displays plain text. It omits terminal colors, mouse reporting,
selection and IME composition. Desktop shortcuts take precedence.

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

- An unacknowledged submission is retried only within the running app. The draft transfer slot survives restart. Save file edits before exiting.
- A turn that fails after its message was added has no retry button.
- Failure notices are built from events, so those folded into a snapshot are not shown.
- One thread serves all requests. A stalled request delays the others for up to 30 seconds.
