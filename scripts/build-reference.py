#!/usr/bin/env python3
"""Prepare one local, standalone Zeron UI fixture from the verified Git tree."""

import argparse
import csv
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
UI = "apps/zgx/ui/"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", help="top-level fixture filename such as editor_menu_fixture.luau")
    parser.add_argument("--reference", type=Path, default=ROOT.parent / "zeron")
    parser.add_argument("--zgx", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True, help="matching local zgx-app binary")
    parser.add_argument("--out", type=Path, required=True, help="new private output directory")
    parser.add_argument("--with-fonts", action="store_true",
                        help="export the reference application's fonts into OUT/data/fonts")
    args = parser.parse_args()
    source = args.reference.resolve(strict=True)
    output = args.out.resolve()
    if output.exists():
        parser.error("choose a new output directory")
    with (ROOT / "plans/parity/inventory.csv").open(newline="") as stream:
        rows = {row["upstream_path"]: row for row in csv.DictReader(stream)}
    entry = rows.get(UI + args.fixture)
    if not entry or "/" in args.fixture or not args.fixture.endswith("_fixture.luau"):
        parser.error("expected a fixture filename from the parity inventory")
    if entry["status"] == "excluded":
        parser.error("this fixture is outside the comparison plan")
    # Read tracked files only. Local ignored resources must never enter a bundle.
    revision = subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip()
    subprocess.run([sys.executable, ROOT / "scripts/check-reference.py", source], check=True)
    if subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip() != revision:
        parser.error("reference changed during verification")
    with tempfile.TemporaryDirectory(prefix="rexcode-fixture-") as tmp:
        scratch = Path(tmp)
        archive = scratch / "ui.tar"
        subprocess.run(["git", "-C", source, "archive", "--format=tar", "-o", archive,
                        revision + ":apps/zgx/ui"], check=True)
        app = scratch / args.fixture.removesuffix("_fixture.luau")
        with tarfile.open(archive) as tar:
            if any(not (member.isfile() or member.isdir()) for member in tar):
                parser.error("unexpected link or special file in reference")
            tar.extractall(app, filter="data")
        shutil.copyfile(app / args.fixture, app / "app.luau")
        subprocess.run([args.zgx.resolve(strict=True), "build", "--standalone", "--runtime",
                        args.runtime.resolve(strict=True), "--out", output, app],
                       check=True, cwd=scratch)
        if args.with_fonts:
            # The generic runtime does not embed the desktop's fonts. Keep them
            # outside the bundle and opt in per process via XDG_DATA_HOME.
            fonts = output / "data" / "fonts"
            fonts.mkdir(parents=True)
            subprocess.run(["git", "-C", source, "archive", "--format=tar", "-o", archive,
                            revision + ":apps/zgx/fonts"], check=True)
            with tarfile.open(archive) as tar:
                for member in tar:
                    if (not member.isfile() or "/" in member.name
                            or not member.name.endswith((".ttf", "-OFL.txt"))):
                        parser.error("unexpected entry in the reference font directory")
                    tar.extract(member, fonts, filter="data")
            print(f"Font data directory: {fonts.parent}")
    print(f"Reference {revision} · {args.fixture} · {entry['blob_sha']}")
    print(output / app.name)


if __name__ == "__main__":
    main()
