# Rexcode

Rexcode is an experimental native Linux workspace for coding agents built with Rust and [CrownUI](https://github.com/Crown-OS/crownui). Use **Chats** to work with Claude Code, Codex and ACP agents. Use **Dashboard** to coordinate parallel implementation and independent review across Git worktrees.

The design targets local operation by default, with optional access to paired Linux machines over Tailscale or LAN.

**Status** — review build. Run `scripts/check.sh` with rustup on Linux.
The [CrownUI desktop](crates/rexcode-ui/README.md) is a separate workspace.
Prepare a fresh checkout with `scripts/toolkit.sh --desktop` and run
`scripts/check-desktop.sh`. The [team runner](crates/rexcode-teams/README.md)
uses isolated worktrees. Point the dashboard at its state file with
`REXCODE_RUN_PATH`. The Workflows dashboard and [workflow commands](crates/rexcode-teams/README.md#reusable-engineering-workflows) let you define reusable project-scoped specialists, import and assign tracker issues, and queue scheduled proposals for review.

- [Product and architecture roadmap](plans/ROADMAP.md)
- [Parallel work assignments and milestone checks](plans/tasks/README.md)
- [UI comparison and acceptance process](plans/parity/README.md)
- [Reference inventory](plans/parity/inventory.csv)

See [standalone packaging and recovery checks](packaging/README.md).

The desktop reference is [Zeron v0.3.39](https://github.com/zeronsh/zeron/tree/1b961e6398c3ed952794c395682431f7bb188429). Rexcode will use independent storage, branding and infrastructure.

## Try a local turn

On Linux, set XDG_RUNTIME_DIR to your private login runtime directory. Build the binaries with `cargo build --locked --workspace`. In one terminal run the daemon.

```sh
target/debug/rexcoded --provider mock
```

In a second terminal run these commands. Use a fresh ID for each new chat.

```sh
chat=$(tr -d - </proc/sys/kernel/random/uuid)
target/debug/rexcode-cli create --command-id "$chat" "First conversation"
target/debug/rexcode-cli send "$chat" "Hello 世界"
target/debug/rexcode-cli replay "$chat"
```

The CLI prints the command ID before it connects. To retry a lost request, use the same arguments and command ID. A receipt confirms that the daemon stored the command. Check the outcome in the replay. To read new events, add the last sequence number after the chat ID.

Stop the daemon with Ctrl+C. Restart with the same XDG state directory to read the journal again. Rexcode stores unencrypted messages under `$XDG_STATE_HOME/rexcode` or `~/.local/state/rexcode`. The daemon listens only on a same-user Unix socket.

Use `--provider claude` to send each new prompt to an installed, authenticated Claude Code CLI. Claude runs without tools. Sessions are saved by Claude Code, and the
daemon keeps the corresponding IDs to resume each chat. The daemon records the
original working directory. Allow Claude to write its session
directory. Deleting provider history can prevent resume. This can incur provider charges. The mock provider works offline.

See the [capture comparison guide](crates/rexcode-test/README.md) for visual and interaction tests.

## Chat tools

- Start the daemon with `--provider codex` for Codex app-server or with
  `--provider acp` and `REXCODE_ACP_PROGRAM` set to a trusted absolute executable.
  These adapters decline permission requests. Use only trusted programs.
- Use `rexcode-chat new TITLE`, `rexcode-chat enqueue CHAT TEXT` and
  `rexcode-chat flush CHAT` to work offline and deliver later. The separate
  chat database holds drafts, queues, search results and fork history. Its
  records are independent of the desktop sidebar.
- Use `rexcode-mcp tools -- COMMAND` to discover tools on a trusted server.
  `rexcode-mcp call TOOL -- COMMAND` asks for terminal approval.
  Starting the server itself executes local code.

## Workbench and peers

The desktop **Files** view opens the current project and checks for edits on
disk before saving. You can opt in to autosave. The Changes view compares tracked files with local or remote-tracking branch tips. Use [rexcode-workspace](crates/rexcode-workspace/README.md)
for watches, search and previews. `rexcode-git status` shows repository state.
Use `rexcode-git diff staged` to inspect a proposed commit.

[Terminal sessions](crates/rexcode-terminal/README.md) use a separate local
socket. Run `rexcode-terminal serve` in your session to use the desktop Terminal page. The [optional network service](crates/rexcode-network/README.md)
requires explicit certificates and project grants. Validation so far used
loopback. Remote access covers chat creation, prompts and replay only.
