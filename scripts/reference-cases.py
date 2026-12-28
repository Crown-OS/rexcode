#!/usr/bin/env python3
"""Produce a source-level index of included Zeron test declarations, without running them."""
import argparse
from collections import Counter
import csv
import hashlib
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


def _by_name(template, placeholder, cases, conditions=lambda values: {}):
    return [(template.replace(placeholder, values["case.name"]), values, conditions(values))
            for values in cases]


def _expansions():
    """Hand-transcribed from the pinned sources; no Luau is parsed or evaluated.

    Keys are (path, declaration line). Each entry holds the file's Git blob SHA,
    the raw title template, and (title, iteration values, conditions) per case.
    Conditions are the source's if-tests on iteration values, with their outcome.
    Any change to a file needs this table to be reviewed again.
    """
    tests = "apps/zgx/ui/tests/"
    result = {}

    result[tests + "composer_press.test.luau", 32] = (
        "cb08102fff2bebfb7878a57af4d45767a76d938e",
        "{go}: a press on the composer's blank room gives the draft the keys",
        [(f"{go}: a press on the composer's blank room gives the draft the keys",
          {"go": go}, {'go == "go_s2"': go == "go_s2"})
         for go in ("go_s2", "go_home")])

    result[tests + "panel_context.test.luau", 21] = (
        "14eb36d72b15ba7ea6f4f0e46ae0395c1b9f6799",
        'panel context: file and saved side-chat tabs attach to the {if side then "side" else "main"} composer',
        [(f"panel context: file and saved side-chat tabs attach to the {word} composer",
          {"side": side}, {"side": side})
         for side, word in ((False, "main"), (True, "side"))])

    result[tests + "sidebar_archived.test.luau", 35] = (
        "d94b4ec3cf1efad33a7462d597bebe5c978d7c60",
        "{where}: brought back, it can be archived again, and brought back again",
        [(f"{where}: brought back, it can be archived again, and brought back again",
          {"activity": activity, "where": where}, {"activity": activity})
         for activity, where in ((True, "Activity"), (False, "grouped"))])

    template = "a chat scrolled to its bottom by hand comes back at its bottom: {case.name}"
    reply = "Reply 20, paragraph 10"
    late = "Late reply 21, paragraph 12"
    result[tests + "transcript_return_end.test.luau", 91] = (
        "71950eabc2c9ed7e2fa5ae1123260b5c27a0e684", template,
        _by_name(template, "{case.name}", [
            {"case.name": name, "case.meanwhile": meanwhile, "case.last": last,
             "case.history": history}
            for name, meanwhile, last, history in (
                ("nothing came", [], reply, False),
                ("a reply landed", ["reply_away"], late, False),
                ("it opens with its newest rows first", ["tail_first"], reply, True),
                ("a reply landed and it opens with its newest rows first",
                 ["tail_first", "reply_away"], late, True),
            )], lambda values: {"case.history": values["case.history"]}))

    result[tests + "transcript_return_end.test.luau", 125] = (
        "71950eabc2c9ed7e2fa5ae1123260b5c27a0e684",
        "a chat scrolled to its bottom comes back at its bottom from {via} ({#meanwhile} things meanwhile)",
        [(f"a chat scrolled to its bottom comes back at its bottom from {via} ({count} things meanwhile)",
          {"via": via, "meanwhile": meanwhile},
          {"#meanwhile > 0": count > 0,
           'table.find(meanwhile, "tail_first")': "tail_first" in meanwhile})
         for via in ("go_new", "go_home")
         for count, meanwhile in ((0, []), (1, ["reply_away"]), (2, ["tail_first", "reply_away"]))])

    result[tests + "transcript_return_end.test.luau", 145] = (
        "71950eabc2c9ed7e2fa5ae1123260b5c27a0e684",
        'a chat scrolled to its bottom comes back at its bottom as the host opens it ({table.concat(meanwhile, ", ")})',
        [(f"a chat scrolled to its bottom comes back at its bottom as the host opens it ({joined})",
          {"meanwhile": meanwhile},
          {'table.find(meanwhile, "reply_away")': "reply_away" in meanwhile,
           'table.find(meanwhile, "tail_first")': "tail_first" in meanwhile})
         for joined, meanwhile in (
             ("slow_open", ["slow_open"]),
             ("slow_open, reply_away", ["slow_open", "reply_away"]),
             ("slow_open, tail_first, reply_away", ["slow_open", "tail_first", "reply_away"]))])

    template = "a long chat scrolled up from its end passes through every message: {case.name}"
    result[tests + "transcript_scroll_up.test.luau", 74] = (
        "878334c6f69dad8b760651ccaa0b64b5b606ff16", template,
        _by_name(template, "{case.name}", [
            {"case.name": "a trackpad's small steps", "case.dy": 8},
            {"case.name": "a trackpad's steps", "case.dy": 24},
            {"case.name": "a flick", "case.dy": 80}]))

    template = "a tall reply scrolled up from its end stays where it was taken: {case.name}"
    result[tests + "transcript_tall_reply_scroll.test.luau", 22] = (
        "278812ac94b997624d210d06d418560ef58e052c", template,
        _by_name(template, "{case.name}", [
            {"case.name": "a trackpad's steps", "case.dy": 24, "case.steps": 60},
            {"case.name": "a trackpad's small steps", "case.dy": 8, "case.steps": 120}]))
    return result


EXPANSIONS = _expansions()


def check_inputs(reference):
    """Reject malformed inventory records and sources that differ from them."""
    with (ROOT / "plans/parity/inventory.csv").open(newline="", encoding="utf-8") as stream:
        reader = csv.DictReader(stream, strict=True)
        required = {"upstream_path", "blob_sha", "status"}
        if not reader.fieldnames or not required <= set(reader.fieldnames):
            raise ValueError("Inventory lacks required columns")
        seen = set()
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"Malformed inventory record at line {reader.line_num}")
            path = row["upstream_path"]
            if (not path or path in seen or row["status"] not in ("mapped", "pending", "excluded", "failing", "passed")
                    or not re.fullmatch(r"[0-9a-f]{40}", row["blob_sha"])):
                raise ValueError(f"Malformed or duplicate inventory record at line {reader.line_num}")
            seen.add(path)
            if row["status"] == "excluded" or not path.endswith(".test.luau"):
                continue
            data = (reference / path).read_bytes()
            if hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest() != row["blob_sha"]:
                raise ValueError(f"Changed input: {path}")


def expand(cases):
    """Replace every template declaration with its pinned cases, or fail."""
    remaining = dict(EXPANSIONS)
    expanded = []
    for case in cases:
        if case["kind"] != "template":
            expanded.append({**case, "values": "", "conditions": ""})
            continue
        where = f"{case['path']}:{case['line']}"
        entry = remaining.pop((case["path"], case["line"]), None)
        if entry is None:
            raise ValueError(f"Unknown parameterized declaration at {where}")
        blob_sha, template, titles = entry
        if case["blob_sha"] != blob_sha or case["title"] != template:
            raise ValueError(f"Changed parameterized declaration at {where}")
        for title, values, conditions in titles:
            expanded.append({**case, "kind": "expanded", "title": title,
                             "values": json.dumps(values), "conditions": json.dumps(conditions)})
    if remaining:
        missing = ", ".join(f"{path}:{line}" for path, line in remaining)
        raise ValueError(f"Missing parameterized declarations: {missing}")
    titles = Counter(case["title"] for case in expanded)
    for case in expanded:
        if case["kind"] == "expanded" and titles[case["title"]] != 1:
            raise ValueError(f"Duplicate expanded title: {case['title']!r}")
    return expanded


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
        matches = [case for case in cases if case["kind"] != "template" and title in case["title"]]
        if len(matches) != 1:
            raise ValueError(f"Expected one included declaration for {title!r}, found {len(matches)}")
        case = matches[0]
        if case["rust_test"]:
            raise ValueError(f"Duplicate pairing for {case['path']}:{case['line']}")
        case["rust_test"] = test


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, default=ROOT.parent / "zeron")
    parser.add_argument("--expand", action="store_true",
                        help="list each pinned parameterized case; adds values and conditions columns")
    args = parser.parse_args()
    subprocess.run([sys.executable, SCRIPTS / "check-reference.py", args.reference],
                   check=True, stdout=sys.stderr)
    if args.expand:
        check_inputs(args.reference)
    cases = list(declarations(args.reference))
    if not cases:
        sys.exit("No included test declarations")
    if args.expand:
        cases = expand(cases)
    behavior = runpy.run_path(str(SCRIPTS / "check-behavior.py"))
    associate(cases, behavior["CHECKS" if args.expand else "LITERAL_CHECKS"])
    writer = csv.DictWriter(sys.stdout, fieldnames=list(cases[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(cases)


if __name__ == "__main__":
    main()
