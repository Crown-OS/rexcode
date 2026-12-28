#!/usr/bin/env python3
"""Produce a source-level index of included Zeron test declarations, without running them."""
import argparse
import csv
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
# The pinned sources put each title on one line. Refuse unrecognised declarations
# instead of silently dropping them. Template titles can expand to many cases.
START = re.compile(r'^\s*test\s*\(')
TITLE = re.compile(r'^\s*test\s*\(\s*("(?:[^"\\]|\\.)*"|`(?:[^`\\]|\\.)*`)\s*,')


def declarations(reference):
    with (ROOT / "plans/parity/inventory.csv").open(newline="", encoding="utf-8") as stream:
        for row in csv.DictReader(stream):
            path = row["upstream_path"]
            if row["status"] == "excluded" or not path.endswith(".test.luau"):
                continue
            for number, line in enumerate((reference / path).read_text(encoding="utf-8").splitlines(), 1):
                if not START.match(line):
                    continue
                match = TITLE.match(line)
                if not match:
                    raise ValueError(f"Unrecognised test declaration at {path}:{number}")
                literal = match[1]
                template = literal.startswith("`")
                yield {
                    "path": path,
                    "blob_sha": row["blob_sha"],
                    "line": number,
                    "kind": "template" if template else "literal",
                    "title": literal[1:-1] if template else json.loads(literal),
                    "rust_test": "",
                }


def associate(cases, checks):
    for title, test in checks:
        matches = [case for case in cases if case["kind"] == "literal" and title in case["title"]]
        if len(matches) != 1:
            raise ValueError(f"Expected one included declaration for {title!r}, found {len(matches)}")
        case = matches[0]
        if case["rust_test"]:
            raise ValueError(f"Duplicate pairing for {case['path']}:{case['line']}")
        case["rust_test"] = test


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, default=ROOT.parent / "zeron")
    args = parser.parse_args()
    subprocess.run([sys.executable, SCRIPTS / "check-reference.py", args.reference],
                   check=True, stdout=sys.stderr)
    cases = list(declarations(args.reference))
    if not cases:
        sys.exit("No included test declarations")
    associate(cases, runpy.run_path(str(SCRIPTS / "check-behavior.py"))["CHECKS"])
    writer = csv.DictWriter(sys.stdout, fieldnames=list(cases[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(cases)


if __name__ == "__main__":
    main()
