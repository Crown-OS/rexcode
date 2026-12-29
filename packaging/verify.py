"""Check the complete set of native archives before publication."""

import hashlib
import os
from pathlib import Path
import sys

from package import PACKAGING, tagged_version


def verify(directory, version):
    names = {
        f"rexcode-headless-{version}-linux-x86_64.tar.gz",
        f"rexcode-headless-{version}-linux-aarch64.tar.gz",
        f"rexcode-desktop-{version}-linux-x86_64.tar.gz",
        f"rexcode-compare-{version}-aarch64-apple-darwin.tar.gz",
        f"rexcode-compare-{version}-x86_64-pc-windows-msvc.tar.gz",
    }
    expected = names | {name + ".sha256" for name in names}
    actual = {path.name for path in directory.iterdir()}
    if actual != expected:
        raise ValueError(f"missing {expected - actual}, unexpected {actual - expected}")
    for name in sorted(names):
        with (directory / name).open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if (directory / (name + ".sha256")).read_bytes() != f"{digest}  {name}\n".encode():
            raise ValueError(f"invalid checksum for {name}")
        print(f"Verified {name}")


if __name__ == "__main__":
    import tomllib

    root = PACKAGING.parent
    if os.getenv("GITHUB_REF_TYPE") == "tag":
        version = tagged_version(root, os.environ["GITHUB_REF_NAME"])
    else:
        version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    verify(Path(sys.argv[1]), version)
