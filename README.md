# Rexcode

Control your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Oh My Pi, Antigravity, Muse Code, fx) from one native app. Sessions run and stay on your device, with no account needed.

> **Status:** early fork. There are no releases yet, so build from source. The other README languages are inherited translations and may be out of date.

## Layout

| Path | Contents |
| --- | --- |
| `apps/zgx` | Desktop app (Rust and Luau, built on [zgx](https://github.com/zeronsh/zgx)) |
| `apps/rexcode` | CLI and headless engine |
| `apps/ios`, `apps/android` | Mobile apps |
| `crates` | Engine, agent harnesses, sync, protocol and shared libraries |
| `edge`, `apps/admin-web`, `apps/card-web` | Inherited cloud backend, not deployed. Kept as the protocol reference until it is replaced |

## Build

You need a stable Rust toolchain. On Linux the desktop app also needs GTK 3 and WebKitGTK 4.1.

```bash
cargo build --workspace                          # CLI, engine and libraries
cargo build --manifest-path apps/zgx/Cargo.toml  # desktop app
```

Rexcode keeps its data in `~/.rexcode` and its engine listens on port 28654, so it can sit next to a Zeron install.

## Multi-device access

Cloud sign-in, sync, hosted model lists and automatic updates are inactive: their addresses point at `rexcode.invalid`, a reserved name that never resolves. Direct connections over Tailscale and the local network are planned as the replacement.

## Origin and license

Rexcode is based on [Zeron](https://github.com/zeronsh/zeron) at commit `77a11ca`, used under the [MIT License](LICENSE). See [CONTRIBUTORS.md](CONTRIBUTORS.md) for the original contributors and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for third-party code. The earlier CrownUI implementation is on the `crown-ui` branch.

Read [ARCHITECTURE.md](ARCHITECTURE.md) and [apps/zgx/README.md](apps/zgx/README.md) for how it works.
