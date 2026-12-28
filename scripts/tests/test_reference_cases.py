import contextlib
import csv
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
SCRIPTS = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("reference_cases", SCRIPTS / "reference-cases.py")
script = importlib.util.module_from_spec(spec)
spec.loader.exec_module(script)

PATH = "apps/zgx/ui/tests/sample.test.luau"
SOURCE = 'test(`{x}: works`, function() end)\ntest("plain", function() end)\n'
HEADER = "upstream_path,blob_sha,status,scenario,evidence_or_exclusion\n"
REFERENCE = SCRIPTS.parents[1] / "zeron"


def blob(text):
    data = text.encode()
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def table(titles=("a: works", "b: works"), sha=None, template="{x}: works"):
    return {(PATH, 1): (sha or blob(SOURCE), template,
                        [(title, {"x": title[0]}, {}) for title in titles])}


class SyntheticTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "plans/parity").mkdir(parents=True)
        (self.root / PATH).parent.mkdir(parents=True)
        (self.root / PATH).write_bytes(SOURCE.encode())
        self.inventory(f"{PATH},{blob(SOURCE)},pending,,\n")
        for patch in (mock.patch.object(script, "ROOT", self.root),
                      mock.patch.object(script, "EXPANSIONS", table())):
            patch.start()
            self.addCleanup(patch.stop)

    def inventory(self, rows, header=HEADER):
        (self.root / "plans/parity/inventory.csv").write_text(header + rows, encoding="utf-8")

    def cases(self):
        return list(script.declarations(self.root))

    def test_expands_in_order_without_changing_literals(self):
        script.check_inputs(self.root)
        result = script.expand(self.cases())
        self.assertEqual([c["title"] for c in result], ["a: works", "b: works", "plain"])
        self.assertEqual([c["kind"] for c in result], ["expanded", "expanded", "literal"])
        self.assertEqual(json.loads(result[0]["values"]), {"x": "a"})
        self.assertEqual(result[2]["values"], "")

    def test_rejects_unknown_missing_changed_and_duplicate(self):
        for expansions, message in (
                ({}, "Unknown"),
                ({**table(), (PATH, 9): table()[PATH, 1]}, "Missing"),
                (table(sha="0" * 40), "Changed"),
                (table(template="{y}: works"), "Changed"),
                (table(titles=("a: works", "a: works")), "Duplicate"),
                (table(titles=("plain",)), "Duplicate")):
            with self.subTest(message=message), mock.patch.object(script, "EXPANSIONS", expansions):
                with self.assertRaisesRegex(ValueError, message):
                    script.expand(self.cases())

    def test_rejects_changed_source(self):
        (self.root / PATH).write_text(SOURCE + "-- edit\n", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Changed input"):
            script.check_inputs(self.root)

    def test_rejects_malformed_records(self):
        good = f"{PATH},{blob(SOURCE)},pending,,\n"
        for rows in (good + good,
                     f"{PATH},{blob(SOURCE)},pending\n",
                     good.rstrip("\n") + ",extra\n",
                     f"{PATH},{blob(SOURCE)},unknown,,\n",
                     f"{PATH},abc,pending,,\n",
                     f",{blob(SOURCE)},pending,,\n"):
            with self.subTest(rows=rows):
                self.inventory(rows)
                with self.assertRaisesRegex(ValueError, "Malformed"):
                    script.check_inputs(self.root)
        self.inventory("", header="upstream_path,status\n")
        with self.assertRaisesRegex(ValueError, "columns"):
            script.check_inputs(self.root)

    def test_checks_match_expanded_cases_and_reject_ambiguity(self):
        cases = script.expand(self.cases())
        script.associate(cases, [("a: works", "rust")])
        self.assertEqual(cases[0]["rust_test"], "rust")
        with self.assertRaisesRegex(ValueError, "found 2"):
            script.associate(cases, [("works", "rust")])
        with self.assertRaisesRegex(ValueError, "Duplicate pairing"):
            script.associate(cases, [("a: works", "other")])

    def test_default_checks_ignore_templates(self):
        with self.assertRaisesRegex(ValueError, "found 0"):
            script.associate(self.cases(), [("works", "rust")])

    def test_command_line_formats(self):
        behavior = {"LITERAL_CHECKS": [("plain", "single")],
                    "CHECKS": [("plain", "single"), ("b: works", "variant")]}
        for flags, columns, count in (([], 6, 2), (["--expand"], 8, 3)):
            output = io.StringIO()
            argv = ["reference-cases.py", "--reference", str(self.root), *flags]
            with self.subTest(flags=flags), mock.patch.object(sys, "argv", argv), \
                    mock.patch.object(script.subprocess, "run"), \
                    mock.patch.object(script.runpy, "run_path", return_value=behavior), \
                    contextlib.redirect_stdout(output):
                script.main()
                rows = list(csv.DictReader(io.StringIO(output.getvalue())))
                self.assertEqual(len(rows), count)
                self.assertEqual(len(rows[0]), columns)
                names = [row["rust_test"] for row in rows]
                self.assertEqual(names, ["", "variant", "single"] if flags else ["", "single"])


@unittest.skipUnless(REFERENCE.is_dir(), "pinned Zeron sources are not available")
class PinnedSourceTest(unittest.TestCase):
    """Reads upstream files as text only; does not run Git or upstream code."""

    def test_expands_all_eight_declarations(self):
        script.check_inputs(REFERENCE)
        declared = list(script.declarations(REFERENCE))
        result = script.expand(declared)
        self.assertEqual(sum(c["kind"] == "template" for c in declared), 8)
        self.assertEqual(sum(c["kind"] == "expanded" for c in result), 24)
        self.assertEqual(len(result), len(declared) - 8 + 24)
        script.associate(result, runpy.run_path(str(SCRIPTS / "check-behavior.py"))["CHECKS"])


if __name__ == "__main__":
    unittest.main()
