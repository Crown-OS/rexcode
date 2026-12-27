# Rexcode implementation roadmap

Build a native Wayland application and a headless Linux daemon. Recreate the included Zeron v3 screens and interactions in CrownUI. Add a Dashboard for coordinating a team of agents. Deliver the first real chat and team workflow together.

## Reference and ownership

Freeze behavior against [Zeron 0.3.39](https://github.com/zeronsh/zeron/tree/1b961e6398c3ed952794c395682431f7bb188429). Track upstream changes separately. Port selected Rust logic for provider adapters, terminal emulation, syntax, Markdown, conversation events and delegation. Preserve the [MIT notice](https://github.com/zeronsh/zeron/blob/1b961e6398c3ed952794c395682431f7bb188429/LICENSE) with copied code and track third-party licenses for assets and dependencies.

Use Rust 2024 and toolchain 1.100.0. Start from [CrownUI 3808373](https://github.com/Crown-OS/crownui/tree/38083738c75e4eb43fcef902b9cca08b698b7690). Pin the toolkit and sibling dependencies for CI. Advance pins as upstream improvements land. Develop in an independent repository and integrate with CrownOS after standalone validation.

## Runtime and interfaces

The desktop and CLI use the same versioned commands and event subscriptions. The daemon owns operations, storage and authorization. Closing a window must leave live sessions and terminals running. Headless builds must run without display libraries.

| Module | Responsibility |
| --- | --- |
| `rexcode`, `rexcode-cli` | Desktop launch, headless commands, daemon control, automation |
| `rexcoded`, `rexcode-engine` | Single daemon per user, scheduling, provider and process lifecycle |
| `rexcode-protocol` | Typed requests, capabilities, errors, identities and ordered event subscriptions |
| `rexcode-store` | SQLite migrations, command receipts, event journal, snapshots and recovery |
| `rexcode-agents` | Claude Code, Codex, ACP and scripted test adapters |
| `rexcode-chat` | Conversation lifecycle, attachments, queues, forks, delegation and permissions |
| `rexcode-teams` | Task graphs, worktree assignments, critique records and integration |
| `rexcode-workspace`, `rexcode-git` | Projects, files, editing, search, Git and GitHub |
| `rexcode-terminal` | PTY management, emulation, replay and process output |
| `rexcode-content` | Incremental Markdown, code, math, diagrams, images and charts |
| `rexcode-network` | Device discovery, pairing, grants and synchronization |
| `rexcode-mcp` | Agent tools and external MCP connections |
| `rexcode-ui`, `rexcode-test` | CrownUI views, reactive state, deterministic fixtures and scenario playback |

Use same-user Unix sockets locally. Store configuration, state, cached artifacts and runtime sockets under independent XDG locations for Rexcode. Start clean and leave existing Zeron profiles untouched.

Each conversation has one authoritative execution host. Give each command a durable ID, persist its receipt before dispatch, and record the outcome separately. Reconnect clients from their last acknowledged event position. When history has been compacted, send a fresh snapshot and subsequent changes. Reconcile uncertain operations before retrying. Surface an unresolved outcome to the user instead of repeating a potentially completed action.

## Dashboard and team runs

Dashboard opens by default. Show task dependencies, owners, active worktrees, running agents, pending input, test results, critiques and merge status. Clicking a task opens its live conversation, diff and review. Keep Chats available as a dedicated workspace with persistent split tabs.

Use the [parallel workflow](tasks/README.md) for both Rexcode development and the shipped team preset. Users can edit tasks, dependencies, checks, models and concurrency before approval. Persist lifecycle transitions across restarts. Allow pause, resume, cancellation and inspection of failed tasks. Separate plan approval from tool approvals and publishing.

## Desktop shell

Reproduce the v3 intro, onboarding, provider setup, project selection, sidebar, command palette, settings, overlays, keyboard shortcuts and navigation history. Preserve the reference sizing rules, animated transitions and focus behavior. Support up to six horizontal or vertical chat panes, session tabs and resizable companion panels.

Support system, light and dark appearance, opaque and glass surfaces, accent, typography, wallpaper, conversation width, reduced motion, privacy controls, configurable notification sounds and desktop notifications. Provide English and Simplified Chinese. Notification actions return to the corresponding conversation.

## Conversation acceptance requirements

Apply the same composer and transcript implementation to primary panes, side chats and team task details. Check all applicable source cases against the [parity inventory](parity/inventory.csv).

### Organization and lifecycle

- Create project-based and projectless chats. Choose the device, project, branch and local checkout or isolated worktree.
- Group by project, repository or device. Support custom sections, drag and drop, pinning, sorting, filters, unread markers and bulk operations.
- Name chats automatically or manually. Provide archive, restore, deletion with child counts, conversation links, session identifiers and searchable history.
- Track working, waiting, asleep, pending input, pending approval, plan ready, completed, interrupted, rate-limited and failed states. Support snooze, scheduled wake, early wake on urgent events and idle archiving.
- Create side conversations and forks. Copy history through the last completed response, retain provenance and settle copied live operations. Preserve the source conversation.
- Switch providers between turns. Transfer bounded recent context once, mark the switch and indicate omissions. Only resume a native session with the provider that created it.

### Composer and delivery

- Provide multiline editing, selection, undo, redo, clipboard, IME, per-chat drafts, compact and expanded modes and configurable Enter shortcuts.
- Complete files, chats and attachments through `@`, commands through `/` and skills through `$`. Handle provider command collisions with a `rexcode:` prefix. Preserve surrounding text when executing a local action.
- Include model search, favorites, account selection, reasoning effort, Fast mode, Plan mode, access controls and measured context capacity. Distinguish unavailable usage from zero.
- Support pasted, captured and dropped images, files, quotes and file or diff comments. Show upload progress, retry and removal. Keep failed drafts recoverable.
- Capture screenshots through the desktop portal. Provide opt-in local push-to-talk dictation through Crowndictator's streaming ASR, with partial text, cancellation and missing-model guidance.
- Support sending, queue editing and removal, send next, send now, steering, interrupt, retry and durable offline sends. Detect concurrent queue edits.
- Show questions with single choice, multiple choices or free text. Route approvals to authorized people. Surface todo lists, alerts, subagents, background processes, latest output and stop controls.
- Persist delegated tasks, wait without holding an active provider turn, deliver child results once and propagate cancellation. Surface child questions and approvals in the parent conversation.

### Transcript and navigation

- Render incremental replies, Markdown, syntax-highlighted code, tables, math, Mermaid, declarative charts, images, file links and external browser links.
- Group activity by turn. Show provider-exposed summaries, expandable tool details, exit status, complete output and diffs. Retrieve large results on demand.
- Preserve scroll anchors during streaming, selection, resize, history loading and pane changes. Include jump to latest, new reply markers, find, compact mode and expandable messages.
- Support copy, quote, mention, attach selection, reply, image lightbox, reveal file, session links and navigating to delegated work.

## Providers and tools

Implement [Claude Code](https://code.claude.com/docs/en/cli-reference) stream JSON, [Codex App Server](https://developers.openai.com/codex/app-server/) and configurable [ACP](https://agentclientprotocol.com/protocol/initialization) commands. Normalize capabilities, model catalogs, accounts, prompts, events, usage, approval requests, cancellation and resume. Hide unsupported actions. Detect installed providers without installing them. Require explicit install and update actions. Keep credentials and account switching on each host.

Serve Rexcode MCP tools for projects, chat creation and messaging, batch delegation, task status, cancellation, images and native visual content. Support local and remote MCP servers, account management and authorization. Require approval for server changes. Separate chat permissions from UI automation. A child cannot widen its own permissions or approve its own request.

## Developer workbench

- Build a searchable file tree, lightweight multi-tab editor, syntax highlighting, Markdown preview, file watchers and revision-aware saves.
- Implement staged and unstaged changes, side-by-side diffs, review threads, staging, commits, branches and managed worktrees.
- Use the host's GitHub CLI for issues, PRs, checks and review. Confirm external publishing separately.
- Use portable-pty and alacritty_terminal for terminal tabs, resize, detach, replay, reconnect and process management. Support reusable project actions and approved worktree setup scripts.
- Discover local development servers, show status and logs, and open previews in the default browser.

## Private device access

Start with no network listener. Offer Tailscale using CrownOS's crownos-tailnet module and optional LAN pairing on explicitly selected interfaces. Authenticate connections with mutual TLS through Rustls. Confirm device identities during pairing and issue revocable per-project grants. Tailnet membership alone does not grant access.

Support remote chats, approvals, attachments, file editing, terminals, Git, project actions and team runs. Enforce access and workspace containment on the host. Cancel active access on revocation. Cache only authorized data. Keep credentials on the host. Allow an always-on Linux VPS to run the same daemon. Queue offline messages until the host reconnects.

## Release boundaries

Ship standalone Linux desktop and headless packages, optional systemd user service, desktop entry, checksums, notices, installation guidance, upgrade backups and rollback instructions. Validate CrownOS packaging afterwards.

Exclude hosted commercial sandboxes, mobile apps, embedded browser panels, executable UI extensions, live voice calls and programmable 3D visuals. Use native layouts, MCP, external browsers, local dictation and declarative rich content. Record each corresponding upstream exclusion explicitly.
