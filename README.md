# Rexcode

Rexcode is a planned native Linux workspace for coding agents built with Rust and [CrownUI](https://github.com/Crown-OS/crownui). Use **Chats** to work with Claude Code, Codex and ACP agents. Use **Dashboard** to coordinate parallel implementation and independent review across Git worktrees.

The design targets local operation by default, with optional access to paired Linux machines over Tailscale or LAN.

**Status** — M0. The Rust workspace contains the protocol and replay tests. Run `scripts/check.sh` with rustup on Linux. To prepare the desktop dependencies, run `scripts/toolkit.sh` in a writable parent directory. It checks out the sources in `crownui.lock` beside Rexcode.

- [Product and architecture roadmap](plans/ROADMAP.md)
- [Parallel work assignments and milestone checks](plans/tasks/README.md)
- [UI comparison and acceptance process](plans/parity/README.md)
- [Reference inventory](plans/parity/inventory.csv)

The desktop reference is [Zeron v0.3.39](https://github.com/zeronsh/zeron/tree/1b961e6398c3ed952794c395682431f7bb188429). Rexcode will use independent storage, branding and infrastructure.
