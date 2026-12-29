"""Package the native comparison tool with its own dependency notices."""

import json
import os
from pathlib import Path
import subprocess
import tempfile

from package import PACKAGING, cargo, install_file, tagged_version, write_archive, write_notices


def build():
    root = PACKAGING.parent
    tag = os.environ.get("GITHUB_REF_NAME") if os.getenv("GITHUB_REF_TYPE") == "tag" else None
    host = next(line.split()[1] for line in subprocess.check_output(
        ["rustc", "-vV"], text=True).splitlines() if line.startswith("host:"))
    data = json.loads(cargo(root, "metadata", "--locked", "--format-version", "1",
                            "--filter-platform", host, capture=True))
    tool = next(p for p in data["packages"] if p["name"] == "rexcode-test")
    version = tagged_version(root, tag) if tag else tool["version"]
    data["workspace_members"] = [tool["id"]]
    cargo(root, "build", "--locked", "--release", "-p", "rexcode-test", "--bin", "rexcode-compare")
    target = Path(data["target_directory"])
    name = f"rexcode-compare-{version}-{host}"
    binary = "rexcode-compare.exe" if os.name == "nt" else "rexcode-compare"
    output = target / "dist"
    output.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output) as scratch:
        stage = Path(scratch) / name
        install_file(target / "release" / binary, stage / binary, 0o755)
        install_file(root / "crates/rexcode-test/README.md", stage / "README.md", 0o644)
        missing = write_notices([data], stage / "doc")
        if missing:
            raise RuntimeError(f"missing license texts for {missing}")
        result = subprocess.run([stage / binary], capture_output=True)
        if result.returncode != 2 or b"usage: rexcode-compare" not in result.stderr:
            raise RuntimeError(f"comparison tool failed startup check: {result.stderr!r}")
        print(write_archive(stage, output / f"{name}.tar.gz"))


if __name__ == "__main__":
    build()
