# M1 foundations

- Status — review. The lead owns shared manifests, wire encoding, streaming and integration tests. The base is d903dcd. See the six writer records for scope and revisions.
- Rexcode — 87f4577 passed scripts/check.sh. The 83 tests include a daemon restart with mock replay. A local CLI test with Claude Code returned two text deltas and a successful outcome.
- CrownUI — [cbf1b51](https://github.com/Crown-OS/crownui/commit/cbf1b515a64fe740899b2b32522875b17696bb11) on rexcode-foundations. The API baseline update in 286d3d5 records existing changes at 3808373. Widget additions have separate commits.
- Toolkit checks — cargo xtask check widgets, cargo xtask check crownui, cargo xtask layers, cargo xtask api --check and cargo xtask bench --sizes 256,1000,10000 --iterations 3 passed. The camera API check used TurboJPEG 3.
- Native smoke test — the notes example ran with GLES in Crownpositor 0.9.0 nested under Weston. The 16 incremental frames from 10 through 25 matched their full repaints. The SHA-256 digest of frame 25 was `6668c5b382b4c31611a632d08c5d2f8b3f6b589707062cc2c80806c2e5288e01`. This test did not compare Zeron screens.
- Decision — independent review is pending. Do not integrate these branches yet. Run the three read-only critiques against the candidate commits and check real input. Land accepted toolkit changes upstream before updating crownui.lock.
