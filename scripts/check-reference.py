#!/usr/bin/env python3
"""Verify the Zeron checkout without executing upstream code."""
import csv
import subprocess
import sys
from pathlib import Path

PIN = "1b961e6398c3ed952794c395682431f7bb188429"
ROOT = Path(__file__).resolve().parents[1]
source = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT.parent / "zeron"


def git(*args):
    return subprocess.check_output(["git", "-C", source, *args], text=True).strip()


if git("rev-parse", "HEAD") != PIN or git("status", "--porcelain", "--", "apps/zgx/ui"):
    sys.exit(f"Expected clean Zeron UI sources at {PIN}")
tree = {}
for line in git("ls-tree", "-r", PIN, "--", "apps/zgx/ui").splitlines():
    meta, path = line.split("\t", 1)
    tree[path] = meta.split()[-1]
with (ROOT / "plans/parity/inventory.csv").open(newline="") as inventory:
    rows = list(csv.DictReader(inventory))
if len({row["upstream_path"] for row in rows}) != 295 or len(rows) != 295:
    sys.exit("Expected 295 distinct reference files")
for row in rows:
    path = row["upstream_path"]
    if tree.get(path) != row["blob_sha"]:
        sys.exit(f"Reference mismatch for {path}")
print(f"Verified {len(rows)} inventory entries against Zeron {PIN}")
