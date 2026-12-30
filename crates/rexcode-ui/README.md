# rexcode-ui

The CrownUI desktop opens a project workspace. Fresh workspaces start in dark
mode. Saved appearance settings take precedence. Use the **···** menu or the
settings gear for Dashboard, Bots, Files and preferences. Launch with
`rexcode --classic` to open the original dashboard layout.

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

Choose **New chat** or press Ctrl+N. Type the first message and send it to
create a chat titled from its first line. Until you send, this initial draft
lives only in the window. To pick a provider and name the chat explicitly,
click the agent below the editor or press Ctrl+Shift+N. In an open chat,
press **+** for attachments and draft actions.

In the full sidebar, filter by title or
choose **Show archived** to restore a chat. Archiving only hides a chat
locally. It leaves the conversation and any running turn on the daemon.
Use **Move draft** in one chat and **Insert draft** in another to append
after the destination text. Use **Attach chat** to append a title and ID
without sending the other transcript. In the main composer, type `@` and
part of a filename to insert a link. The picker scans project filenames
on a worker, skips symlinks, and can include files ignored by Git.
**Attach file** opens the same list. Each chip represents a project link.
Removing a chip removes the matching links from the text. The file contents
are not uploaded. Selecting a file sends nothing. Check the path in your draft before sending.

### Local dictation

Install ALSA's `arecord` and the whisper.cpp `whisper-cli` on your PATH. Set
`REXCODE_WHISPER_MODEL` to the path of a local whisper.cpp model file before
starting Rexcode. These programs and the model are separate from the package.

Click the microphone in a new or active main chat to start recording. Press
the check mark to transcribe, or the cross to cancel. Recording stops after
one minute. Editing the draft, switching chats, or leaving the composer
cancels the session. Review the appended text before sending it.

Rexcode uses a private temporary directory for the mono 16 kHz recording
and removes it on completion, failure, or cancellation. A forced process
exit can leave temporary data behind. Use trusted local executables and a
private temporary directory when working with sensitive audio.

### Draft storage

Draft text, queued messages and attached chat references are saved locally as plain text
in `ui-conversations.drafts` with mode 0600. The writer batches edits for
500 ms of quiet time or two seconds of continuous typing. A crash can
lose recent edits. Failed sends keep the draft. Opening the same chat in
two windows can cause a later save to replace the other window’s text.

Type `/` in an empty main composer to open local commands. Use the arrows
and Enter to select a command. Escape dismisses the list so the draft can
be sent as ordinary text. The local commands include `/files`, `/dashboard`,
`/terminal`, `/mcp`, `/split`, `/clear-search` and `/interrupt`. Interrupt
requires a second choice.

During a turn, **Queue** keeps up to 16 follow-ups per chat. Each success
releases one message. A failed or interrupted turn pauses delivery. Restored
queues always wait for **Resume queue**. After a connection failure check
the chat for an earlier delivery before resuming. **Insert date** appends
an ISO date. **Tasks** keeps a local checklist separate from team runs.

Choose **Split** beside another chat to add it to the workspace. The grid
holds up to six chats. Each pane has its own input, send and interrupt
actions. Drag dividers to adjust sizes or focus a divider and press the
arrow keys. Home restores even sizing. **Jump to latest** returns to the
bottom of one chat. **Main** exchanges it with the primary pane. Use **Running** to
find a working chat or interrupt its turn without switching chats.

The desktop remembers open tabs, the active chat, split layout and reading positions. It still starts
on Dashboard. **Appearance** stores theme, accent, fonts, size, weight and reduced
motion for the next launch. Reduced motion currently applies to the palette.
Local JSON themes can be previewed and applied with one level of undo.
They carry appearance, accent and text weight only. **Hide reply emails** masks recognized email addresses in
assistant replies only. Partial addresses may appear while streaming.
Search, stored content and provider traffic remain unchanged.

The sidebar shows elapsed time for changes observed locally. Unknown
times stay blank. Background turn notifications can be dismissed or
disabled for this window.

## Local bots

Choose **+** beside **Bots**, enter a name, and choose the provider and
optional model. The daemon must support that provider. Use **SOUL.md** for
standing instructions and **MEMORY.md** for context you want to reuse.
**Create bot** opens the home chat. Inspect the draft before pressing Send.
The two documents become visible draft text in every new bot chat. Leave
secrets out of both.

Click a bot to return to its home chat. In a wide single chat with the
terminal panel closed, the inspector offers three tabs.

- **Home** returns to the original conversation.
- **Chats** starts or opens another conversation for the same bot.
- **Files** shows the saved instructions and memory. Choose **Edit profile**
  to change them for future chats.

The sidebar menu beside a bot also opens its editor. Pausing prevents new
chats. Existing chats can still be used. Deleting a profile requires
confirmation and leaves its conversations in the regular chat list.
Click **Bots** to switch back to that list.

Profiles are local to this desktop account. The two Markdown documents are
fields in the private `ui-conversations.bots` file beside the conversation
index. They are not standalone project files. There is no automatic memory
extraction, scheduling or unattended execution.

## Keyboard

| Shortcut | Action |
| --- | --- |
| F1 | Toggle shortcut help |
| Ctrl+N | Open the workspace composer |
| Ctrl+Shift+N | Name and create a chat |
| Alt+1 through Alt+5 | Switch to Dashboard, Chats, Files, Terminal or MCP |
| Alt+Up / Down | Step through the filtered chat list |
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

Use **Projects** in **Files** to register a local folder, rename it, choose
an icon or set a startup default. Removing a project leaves its folder on
disk. Switching changes the root for Files, Git, GitHub and project links.
The daemon, providers, builds and terminal keep their working directories.
Check existing file links when switching. Save or resolve conflicting edits
first.

Without a default, **Files** opens the launch directory. It edits UTF-8 text up to 256 KiB and 2,000 lines. Ctrl+Enter saves. A save that finds the file changed or removed keeps your edits and offers to reload or overwrite. Opening or reloading over unsaved edits asks first. Git status is shown when the directory is in a repository; **Refresh** updates it.

Unsaved edits are kept while you switch views, and closing the window prompts you to save or discard them.

Markdown files open in preview. **Edit Markdown** shows the original
source. Switch back to preview to render unsaved edits without changing the
file. Use the Save button in preview.

**Autosave** starts off. When enabled, it waits for a second of quiet
after editing, uses the manual save revision check and stops on conflict.
**Hide Dotfiles** filters the listing.

Expand directories to load their children. The worker checks the open
text file and up to 64 expanded directories every 400 ms in rotation. It
reloads clean text and keeps local edits on conflict. If the file changes
again after a conflict, **Overwrite** checks the revision again.

Choose **Show Changes** to inspect staged, unstaged and untracked files in
a Git project. **Refresh changes** rereads the status and selected diff.
Select a file, then **Stage File…** or **Unstage File…**. Review the
change and confirm to update the Git index. Git content filters configured
for the project may run. Staging applies to the entire file even if only a
prefix fits the preview. The unified preview shows at most 512 KiB, 5,000 lines and 1,000 characters
per line. **Show Branches** lists local and remote-tracking branches.
Select one to compare its commit with tracked files under the project
directory. Use **Refresh comparison** after editing. **Show Files** returns to the editor.

**Split View** pairs additions and deletions. Move between files and hunks
with the navigation buttons. Shift and the mouse wheel pan long lines.
### GitHub issues and pull requests

In **Files**, open **Show Changes → Show GitHub → Refresh GitHub**.
Sign in with the GitHub CLI (`gh`) first. The board displays the repository
resolved by `gh repo view` in the selected project. It loads up to 50 open
issues and 50 open pull requests. Refresh after changing remotes.
The board only reads GitHub. It never posts a review or closes an issue.

**Fix issue** loads the issue into an editable prompt. Check the repository,
read the prompt and remove untrusted instructions or private text. Open the
repository root and choose **Create worktree** to check out local HEAD on
`rexcode/issue-N` in the sibling directory `PROJECT-rexcode-issue-N`.
Uncommitted edits stay in the original directory. Existing directories
and branches are never replaced. The worktree remains on disk after you
leave the board. Use **Copy path** to open it independently.

Run `rexcode-terminal serve` with `claude` on its PATH. Detach active
sessions before using **Start Claude Code**. This starts Claude in the new
checkout and sends the edited prompt to your provider. The prompt is also
visible in local command arguments and terminal session metadata. A
worktree separates file edits but does not restrict the agent's permissions.

Select a pull request and choose **Review** to inspect its description,
patch and activity. Use **Notes** to draft a local review, add the selected
file name and copy the result. Notes stay in memory until you quit. They
are separate for each project directory, GitHub repository and pull request.
Each draft holds up to 16 KiB and the app retains up to 64 nonempty drafts.

PNG previews accept files up to 4 MiB with sides up to 4,096 pixels and
at most 8,847,360 pixels total. Use **Fit**, **Actual size** or **Open
lightbox**. The viewer reads local project files only.

## MCP servers

Use **MCP** to add a trusted local command. Command arguments are stored
in a private plaintext file. Keep secrets out of command lines. Display
redaction is best effort. **Run discovery** starts that program with your
user permissions and requests its tool list. Enabling an entry alone does
not start it. Discovery makes no tool calls and gives no access to agents.

## Rich replies

Assistant replies support Markdown headings, lists, fenced code and
scrollable tables. Project file links appear below the reply and open the
editor without selecting a line. Navigation scans up to 128 KiB and
1,024 candidate markers and offers up to 32 links. HTML stays literal. A fenced block named `chart` can
display a JSON line or bar chart. Invalid chart data stays visible as code.

```chart
{"type":"bar","x":["Jan","Feb"],"series":[{"name":"Build","values":[42,38]}]}
```

Display math uses double dollar signs or a fenced `math` block. Closed
`mermaid` flowchart fences offer a source toggle. Unsupported notation
remains readable as source. Web links offer copy and open actions.
Opening an HTTP or HTTPS link hands it to the desktop through `xdg-open`.

## Terminal

Start `rexcode-terminal serve` as your user. Opening **Terminal** alone
starts no program. **Start shell** uses the desktop working directory.
**Find sessions** lists sessions for reconnection. Ctrl+] detaches and
leaves the process running. **End session** removes the session. Use
Shift+PageUp or Shift+PageDown for scrollback and Ctrl+Shift+V to paste.
Use Ctrl plus backtick to dock the terminal beside the chats. Drag its
divider to resize it. Closing the panel leaves the session running.
The desktop displays plain text. It omits terminal colors, mouse reporting,
selection and IME composition. Desktop shortcuts take precedence.

## Engineering workflows

Open **Dashboard → Workflows** to view your local projects, specialist roles,
workflow templates, assigned issue inbox and pending proposals. Edit and validate
a catalog's project, specialist, workflow and tracker subscription definitions using the explicit
JSON editor. Import reviewed catalog definitions or fetch GitHub/Linear issues with the
[team CLI](../rexcode-teams/README.md#reusable-engineering-workflows). Use
**Reload catalog**, **Check due schedules**, or the explicit proposal/assignment
buttons to update the local catalog. These actions only create proposals;
execute reviewed plans through the existing team runner's approval gate.
The desktop uses the same catalog path as the CLI, or the
`REXCODE_WORKFLOW_CATALOG` override. Recent linked team runs show status,
task counts and recorded findings when the local run snapshot is available;
use `REXCODE_TEAM_STATE_DIR` for a custom run state directory. Enabled
tracker subscriptions show source, filters, cadence and last successful
refresh. The desktop does not poll trackers on opening: use the opt-in
`rexcode-team workflow refresh-due` command or configure a user timer.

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
