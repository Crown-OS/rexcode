# Rexcode

Rexcode is a planned native Linux workspace for coding agents built with Rust and [CrownUI](https://github.com/Crown-OS/crownui). Use **Chats** to work with Claude Code, Codex and ACP agents. Use **Dashboard** to coordinate parallel implementation and independent review across Git worktrees.

The design targets local operation by default, with optional access to paired Linux machines over Tailscale or LAN.

**Status** — M1 in review. The headless daemon and CLI run locally. Desktop integration is pending. Run `scripts/check.sh` with rustup on Linux. To prepare the desktop dependencies, run `scripts/toolkit.sh` in a writable parent directory. It checks out the sources in `crownui.lock` beside Rexcode.

- [Product and architecture roadmap](plans/ROADMAP.md)
- [Parallel work assignments and milestone checks](plans/tasks/README.md)
- [UI comparison and acceptance process](plans/parity/README.md)
- [Reference inventory](plans/parity/inventory.csv)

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

Use `--provider claude` to send each new prompt to an installed, authenticated Claude Code CLI. Each turn runs without tools or saved provider history. This can incur provider charges. The mock provider works offline.

See the [capture comparison guide](crates/rexcode-test/README.md) for visual and interaction tests.
