#!/usr/bin/env python3
"""Run focused upstream examples and the related local regression tests."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "crates/rexcode-ui"
# Substrings of upstream test names and their related Rust tests. The assertions
# are independent. Passing these checks does not certify pixel or input parity.
CHECKS = [
    ("a running timer always shows its seconds", "running_timer_always_shows_seconds"),
    ("a draft put back over words already there", "draft_transfer_preserves_the_destination_through_semantic_actions"),
    ("acronym, scattered, and long non-matching queries", "queries_rank_prefixes_words_substrings_then_scattered_letters"),
    ("a reply parsed as it grows", "streaming_matches_reading_the_whole_reply"),
    ("a narrow pane opens a file", "narrow_shows_one_pane_at_a_time"),
    ("a file made or deleted on disk", "outside_changes_reach_the_listing"),
    ("a file changed on disk under unsaved edits", "an_outside_change_under_edits_keeps_them_and_conflicts"),
    ("a hunk's header says the code", "numbers_hunk_lines_and_separates_the_context"),
    ("Back goes more than 100 places back", "back_reaches_the_start_after_more_than_a_hundred_moves"),
    ("the Running tray stays folded", "lists_working_chats_jumps_and_interrupts_in_place"),
]


def run(command, directory, env):
    result = subprocess.run(command, cwd=directory, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=180, check=False)
    if result.returncode:
        raise RuntimeError(result.stdout[-2000:])
    return result.stdout


def check(reference, runner, title, test):
    with tempfile.TemporaryDirectory(prefix="rexcode-reference-") as profile:
        env = dict(HOME=profile, XDG_RUNTIME_DIR=profile, PATH="/usr/bin:/bin",
                   LANG="C.UTF-8", XDG_STATE_HOME=profile + "/state",
                   XDG_CONFIG_HOME=profile + "/config", XDG_CACHE_HOME=profile + "/cache")
        result = run([runner, "test", "ui", title], reference / "apps/zgx", env)
        if not re.search(r"^1 passed, 0 failed$", result, re.M):
            raise RuntimeError(f"Expected one upstream case for {title!r}\n{result[-500:]}")
        local = os.environ.copy()
        local["CROWN_CONFIG_DIR"] = profile + "/crown"
        output = run(["cargo", "test", "--locked", "--offline", test], DESKTOP, local)
        if len(re.findall(r"^test (?:.*::)?" + re.escape(test) + r" \.\.\. ok$", output, re.M)) != 1:
            raise RuntimeError(f"Expected one Rust case for {test!r}\n{output[-500:]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--zgx", required=True, type=Path, help="trusted local zgx executable")
    parser.add_argument("--reference", type=Path, default=ROOT.parent / "zeron")
    args = parser.parse_args()
    reference = args.reference.resolve()
    subprocess.run([sys.executable, ROOT / "scripts/check-reference.py", reference], check=True)
    failed = 0
    for title, test in CHECKS:
        try:
            check(reference, args.zgx.resolve(strict=True), title, test)
            print(f"ok  {test}", flush=True)
        except (RuntimeError, subprocess.TimeoutExpired) as error:
            print(f"FAILED  {test}\n{error}", file=sys.stderr)
            failed += 1
    print(f"{len(CHECKS) - failed}/{len(CHECKS)} behavior checks passed")
    return int(bool(failed))


if __name__ == "__main__":
    sys.exit(main())
