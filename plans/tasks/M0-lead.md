# M0 workspace and protocol

- Status — verified locally at af4e073, from a25f264.
- Owner — lead. Scope covers the Cargo workspace, CI, source pins and protocol. No writer dependencies.
- Checks — scripts/toolkit.sh checked out five pinned revisions. CrownUI Cargo metadata loaded. scripts/check.sh passed on Rust 1.100.0 with eight tests.
- Source review — all 295 inventory paths and blob IDs match the Git tree at 1b961e6398c3ed952794c395682431f7bb188429. No Zeron code or assets copied. Sibling pins use the latest default branch commits at the CrownUI commit time.
- Contract review — accept per-conversation sequence numbers and snapshot recovery. The memory journal cannot ensure durable receipts or global command uniqueness. W3 must enforce both before dispatch.
- Next — W1 and W2 own separate toolkit worktrees. W3 owns storage, W4 owns daemon and CLI, W5 owns providers and W6 owns capture comparison. The lead owns shared interfaces and lockfiles.
