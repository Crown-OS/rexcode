# Parallel development workflow

Start with a [Claude Code lead session](https://code.claude.com/docs/en/sub-agents). Use the same workflow inside Rexcode once the first team run passes. Six Claude Code writers and three read-only Codex critics are the default concurrency limits. Launch only independent work with satisfied dependencies.

## Run protocol

1. The lead defines the goal, base revision, dependencies, owned files, approved commands, interfaces and acceptance checks. Codex critiques the plan before the user approves it.
2. Create each writer's Git worktree at the assigned base revision. Serialize overlapping ownership. The lead owns shared manifests, lockfiles and integration. Ask before expanding access or running additional commands.
3. Claude writers implement and test. Record changed files, revision, test evidence and remaining risks. Return changes outside the assignment for reconciliation.
4. Run [Codex critiques](https://developers.openai.com/codex/noninteractive/) using read-only access and structured output. C1 checks architecture and correctness. C2 checks permissions, lifecycle, recovery and concurrency. C3 checks interactions, accessibility and visual evidence. Record severity, affected file or screen, reproduction steps and impact against the exact revision.
5. Keep findings advisory. Pause serious findings for a human decision. Do not automatically send general critique back for fixes. The [visual correction loop](../parity/README.md) handles measurable UI failures separately.
6. Integrate passing revisions in dependency order on a temporary branch. Run combined checks and an independent critique of the integrated revision. Invalidate stale reviews when code changes.
7. Automatically fast-forward the approved local target only when clean, unchanged and fully checked. Pause for conflicts, failed checks, failed reviews, unresolved serious findings or changed targets. Preserve work on failure. Never auto-push or publish.

Use separate worktrees for CrownUI contributions and land upstream changes before advancing Rexcode's dependency pins.

## Milestone assignments

All milestones start pending. The lead completes M0 before dispatch. Each subsequent row is a parallel wave with a shared exit check. Split each assignment into independently reviewable tasks as needed.

| Writer | M1 Foundations | M2 First run | M3 Chat parity | M4 Workbench and peers | M5 Release |
| --- | --- | --- | --- | --- | --- |
| W1 | CrownUI multiline editor | Claude Code adapter | Queue, forks and recovery | Files and editor | Migration and recovery |
| W2 | CrownUI variable-height lists | Codex adapter and critique | Delegation and MCP | Git and GitHub | Team stress tests |
| W3 | SQLite and journals | Team scheduling | ACP and accounts | PTY and previews | UI comparison suite |
| W4 | Daemon and CLI | Worktree integration | Sidebar, splits and search | Pairing and grants | Input and accessibility |
| W5 | Provider contracts and mocks | Dashboard and shell | Composer and trays | Synchronization | Network fault tests |
| W6 | Reference inventory and capture | First streamed chat | Rich transcripts | Devices and settings | Packaging and notices |

### Exit checks

- **M0** — Initialize Cargo, CI and pinned sources. Agree the command and event contracts. Check task ownership and source provenance. The initial planning commit covers only the documentation and inventory.
- **M1** — Replay a mock turn after reconnect. Demonstrate Unicode composition and stable scroll anchors. Verify the comparison tool detects an intentionally shifted control. Pass CrownUI layer, public interface, test and benchmark checks.
- **M2** — Run a real chat and two independent Claude writers through plan approval, worktrees, read-only Codex critique and local integration. Demonstrate that failed checks leave the target untouched.
- **M3** — Pass all included chat scenarios in primary, side and team contexts. Test provider changes, forks, offline sends, duplicate receipts, approvals, cancellation, background jobs and restart.
- **M4** — Complete remote work on two Linux machines over Tailscale and LAN separately. Verify conflict-aware saves, terminal reconnect, revoked grants, lost acknowledgements and headless operation.
- **M5** — Test 10,000-message histories, six streaming panes, six writers and three critics. Run all UI comparisons, clean installation, upgrade, restore and standalone package checks. Validate CrownOS packaging last.

Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` in Rexcode. Run CrownUI's own `cargo xtask check`, `cargo xtask layers` and `cargo xtask api --check` for toolkit changes. Exercise real input in nested Crownpositor.

## Versioned records

Use one Markdown task record per assignment named by milestone and writer, for example `M2-W3.md`. Include status, owner, dependencies, approved scope, base and result revisions, checks, evidence references, reviewer decisions and next action. Use pending, ready, running, review, blocked, integrated or verified. Resume from the latest verified revision. Keep credentials, private transcripts, raw logs and large captures outside Git.
