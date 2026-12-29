# Zeron v3 comparison loop

The [inventory](inventory.csv) lists 100 top-level UI fixtures and 195 top-level UI test files at [Zeron 0.3.39](https://github.com/zeronsh/zeron/tree/1b961e6398c3ed952794c395682431f7bb188429/apps/zgx/ui). Each row identifies the original path and Git blob SHA. A source file can contain many scenarios. Track those separately before marking the row complete.

Use pending, mapped, failing, passed or excluded. Record scenario IDs and a sanitized evidence reference or the precise reason for exclusion. A mixed file needs coverage for every included case. Track the new Dashboard with independent interaction and regression baselines.

## Repeat per screen and state

1. Run pinned Zeron fixtures with isolated profiles, mock providers and synthetic repositories in nested Crownpositor. Never load a personal account or production session. Fix fonts, clock, content, wallpaper, scale and animation checkpoints.
2. Render the equivalent native CrownUI state. Capture real rendered pixels, semantic nodes and bounds. Use crowntest for deterministic actions and real Wayland input for pointer, keyboard, focus, clipboard, IME and accessibility checks.
3. Compare layout, typography, focus, hover, pressed, selected, loading, empty, error and recovery states. Exercise transitions and actual actions. Include normal, narrow and wide windows at 1× and 2× in both light and dark appearance.
4. Codex reviews the paired captures, regional differences and behavior results. Claude corrects the implementation. Repeat on the changed revision and rerun adjacent scenarios. Never replace a reference merely to pass a check.
5. Require two consecutive passing captures. Pause after three iterations without measurable progress. Preserve the evidence and continue independent work.
6. Record the accepted revision and baseline digest. Store large artifacts privately. Rerun affected scenarios on subsequent changes.

## Acceptance defaults

- Structural similarity of at least 0.99 on deterministic captures and element geometry within two logical pixels.
- No missing controls, clipped content, broken focus, unexplained visual differences or incorrect interactions.
- Document intentional differences for Rexcode branding, Dashboard and excluded functionality. Check adapted controls against their own approved scenarios.
- Validate the reference harness with a deliberate offset and a missing control. A screenshot score alone cannot establish interaction parity.

## CrownUI work

Contribute reusable multiline editing, IME, selection, caret layout, rich selectable text, variable-height virtualization, anchored scrolling, split panes, draggable tabs, terminal primitives and capture support upstream. Keep application behavior in Rexcode. Verify existing CrownUI applications before consuming a new toolkit revision.

## Verify the reference

Keep the source tree outside Rexcode and run the inventory check before capture.

```sh
git clone --filter=blob:none https://github.com/zeronsh/zeron.git ../zeron
git -C ../zeron checkout --detach 1b961e6398c3ed952794c395682431f7bb188429
python3 scripts/check-reference.py
```

This verifies the 295 tracked paths and blob IDs. It does not run the scenarios.
The desktop draft transfer test follows the empty and append cases in
`apps/zgx/ui/tests/chat_draft_lift.test.luau`. Rich chat references and paired
captures remain open. The Rust transcript uses local indexes for IDs and replies,
informed by the lookup tables in `crates/client/src/session/transcript.rs`.

## Run the focused behavior checks

After building the desktop, use a trusted local zgx executable and the clean
reference checkout above. The checks were exercised on Linux with zgx 0.4.1.

```sh
python3 scripts/check-behavior.py --zgx /path/to/zgx
```

The runner launches two isolated Zeron processes at a time. Set `--jobs 1`
to serialize captures or raise it up to eight on a larger machine. Results
stay in declaration order and include both test names.

Each pair runs one named Zeron example and one related Rust regression test.
The runner rejects missing or ambiguous matches. Zeron receives a temporary
profile and a minimal environment. Only use trusted code as the profile does
not isolate filesystem access. The assertions differ between products. A
passing pair provides behavioral evidence and leaves visual acceptance open.

## Standalone reference windows

For local captures, use a verified Linux zgx CLI and matching zgx-app runtime
(tested with 0.4.1). Keep the runtime and the generated bundle outside Git.
Use Python 3.12 or later. The destination must be new.

```sh
python3 scripts/build-reference.py editor_menu_fixture.luau \
  --zgx /path/to/zgx --runtime /path/to/zgx-app --out /tmp/rex-editor-reference
```

The builder verifies the pin and inventory, exports the tracked UI tree and
uses the selected fixture as the entry point. It rejects excluded fixtures.
Only run a trusted fixture in an isolated test profile on a nested display.
The example executable is `/tmp/rex-editor-reference/editor_menu`. Some
fixtures need additional mock host state. A successful build or a single
window capture does not establish a passing comparison. Do not redistribute
the reference bundle or include it in Rexcode packages.

The generic runtime omits the fonts embedded by Zeron’s desktop. Add
`--with-fonts` to export the pinned fonts and their licenses. In the isolated
profile, set `XDG_DATA_HOME` to the new bundle’s `data` directory for the
reference process. Verify the resolved file with `fc-match -f '%{file}' Geist`.
Keep this capture separate from any earlier system-font reference and record
the font paths alongside the comparison.

## Index individual test declarations

Run `python3 scripts/reference-cases.py > /tmp/rexcode-cases.csv` with the pinned
checkout beside Rexcode. The index records each included test declaration by
source path, Git blob and line number. It lists the associated Rust test from
`check-behavior.py` where one exists. Duplicate or ambiguous pairings fail the
export.

For one row per case, run
`python3 scripts/reference-cases.py --expand > /tmp/rexcode-expanded.csv`.
The eight templates at this revision produce 24 cases. Together with the
1,283 literal names, that gives 1,307 cases. The extra columns record loop
values and branch conditions as JSON. Expansion uses a reviewed table keyed
by the file, Git blob and line. A changed or unknown template stops the
export. When updating the pin, check the loop values against the new source
and run `python3 scripts/tests/test_reference_cases.py`.

The index records associations only. Use the behavior runner and paired
capture reviews for results.

The zgx test filter uses substrings. For example, the hand-scrolled
transcript case ending in “a reply landed” also selects the longer case
ending in “a reply landed and it opens with its newest rows first”. Count
those as two distinct cases even when the longer one runs twice. The
single-case behavior runner rejects a filter that matches both.
