#!/usr/bin/env python3
"""Builds a standalone Linux tarball and its SHA256 file. Publishes nothing."""

import argparse
import gzip
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent
OPTIONAL_BINARIES = {"rexcode-compare"}
UI_MANIFEST = Path("crates/rexcode-ui/Cargo.toml")
UI_BINARY = "rexcode"
IMPELLER = Path(".impeller_cache/linux_x64/lib/libimpeller.so")
LICENSE_FILE = re.compile(r"^(licen[sc]e|copying|notice|copyright|unlicense)", re.IGNORECASE)


class PackageError(Exception):
    pass


def cargo(root, *arguments, capture=False):
    command = [os.environ.get("CARGO", "cargo"), *arguments]
    result = subprocess.run(command, cwd=root, stdout=subprocess.PIPE if capture else None)
    if result.returncode != 0:
        raise PackageError(f"{' '.join(command)} failed with status {result.returncode}")
    return result.stdout


def metadata(root, manifest):
    arguments = ["metadata", "--format-version", "1", "--locked", "--manifest-path", str(manifest)]
    # Without this, crates for other platforms would appear in the notices.
    target = f"{platform.machine()}-unknown-linux-gnu"
    arguments += ["--filter-platform", target]
    return json.loads(cargo(root, *arguments, capture=True))


def workspace_binaries(data, with_compare):
    members = set(data["workspace_members"])
    names = {
        target["name"]
        for package in data["packages"]
        if package["id"] in members
        for target in package["targets"]
        if "bin" in target["kind"]
    }
    if not with_compare:
        names -= OPTIONAL_BINARIES
    return sorted(names)


def shipped_packages(data):
    """Packages reachable from the workspace through non-dev dependencies."""
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    pending = list(data["workspace_members"])
    seen = set()
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in nodes[current]["deps"]:
            if any(kind["kind"] != "dev" for kind in dependency["dep_kinds"]):
                pending.append(dependency["pkg"])
    return [package for package in data["packages"] if package["id"] in seen]


def license_files(package):
    directory = Path(package["manifest_path"]).parent
    found = {path for path in directory.iterdir() if path.is_file() and LICENSE_FILE.match(path.name)}
    if package.get("license_file"):
        declared = directory / package["license_file"]
        if declared.is_file():
            found.add(declared)
    if not found and directory.parent.name == "crownui" and (directory.parent / "Cargo.toml").exists():
        found.update(directory.parent.glob("LICENSE-*"))
    if not found:
        # Exact crate revisions from Cargo's .cargo_vcs_info.json.
        source = {
            ("accesskit", "0.25.2"): "accesskit-f3026222",
            ("accesskit_atspi_common", "0.21.2"): "accesskit-6d0a5fef",
            ("accesskit_unix", "0.24.2"): "accesskit-6d0a5fef",
            ("accesskit_consumer", "0.39.3"): "accesskit-6d0a5fef",
            ("blinc_icons", "0.5.1"): "Blinc-4e0cfe76",
            ("taffy", "0.14.0"): "taffy-77f38568",
            ("impellers", "0.4.3"): "impellers-4aa4d8d6",
        }.get((package["name"], package["version"]))
        if source:
            found.add(PACKAGING / "licenses" / f"{source}.txt")
    return sorted(found)


def write_notices(datasets, destination):
    """Writes NOTICES.txt and copies license texts. Returns packages lacking a text."""
    destination.mkdir(parents=True, exist_ok=True)
    packages = {}
    own = set()
    for data in datasets:
        members = set(data["workspace_members"])
        for package in shipped_packages(data):
            key = (package["name"], package["version"])
            if package["id"] in members:
                own.add(key)
            else:
                packages[key] = package
    lines = ["Third-party software in this package", ""]
    missing = []
    for (name, version), package in sorted(packages.items()):
        if (name, version) in own:
            continue
        expression = package.get("license") or "see license files"
        lines.append(f"{name} {version}: {expression}")
        if package.get("repository"):
            lines.append(f"  {package['repository']}")
        files = license_files(package)
        if not files:
            missing.append(f"{name} {version}")
            lines.append("  No license text in the crate source.")
            continue
        target = destination / "licenses" / f"{name}-{version}"
        target.mkdir(parents=True, exist_ok=True)
        for path in files:
            shutil.copyfile(path, target / path.name)
            lines.append(f"  licenses/{name}-{version}/{path.name}")
    (destination / "NOTICES.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
    return missing


def add_extra_notices(directories, destination):
    """Copies notices that Cargo cannot see, such as those of libimpeller.so."""
    with (destination / "NOTICES.txt").open("a", encoding="utf-8") as notices:
        for directory in directories:
            directory = Path(directory)
            files = sorted(path for path in directory.iterdir() if path.is_file()) if directory.is_dir() else []
            if not files:
                raise PackageError(f"no notice files in {directory}")
            target = destination / "licenses" / "extra" / directory.resolve().name
            target.mkdir(parents=True)
            for path in files:
                shutil.copyfile(path, target / path.name)
                notices.write(f"{target.relative_to(destination).as_posix()}/{path.name}\n")


def install_file(source, destination, mode):
    if not source.is_file():
        raise PackageError(f"missing file {source}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    destination.chmod(mode)


def normalized(member):
    member.uid = member.gid = 0
    member.uname = member.gname = "root"
    member.mtime = int(os.environ.get("SOURCE_DATE_EPOCH", "0"))
    member.mode = 0o755 if member.isdir() or member.mode & 0o100 else 0o644
    return member


def write_archive(stage, archive):
    with archive.open("wb") as raw, gzip.GzipFile("", "wb", fileobj=raw, mtime=0) as zipped:
        with tarfile.open(fileobj=zipped, mode="w") as tar:
            tar.add(stage, arcname=stage.name, filter=normalized)
    digest = hashlib.sha256()
    with archive.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    checksum = archive.with_name(archive.name + ".sha256")
    checksum.write_text(f"{digest.hexdigest()}  {archive.name}\n", encoding="ascii", newline="\n")
    return checksum


def tagged_version(root, tag):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise PackageError("expected a release tag like v1.2.3")

    def git(*args):
        result = subprocess.run(["git", *args], cwd=root, stdout=subprocess.PIPE)
        if result.returncode:
            raise PackageError("could not verify the release checkout")
        return result.stdout.strip()

    if git("rev-parse", "--show-prefix") or git("status", "--porcelain", "--untracked-files=normal"):
        raise PackageError("release builds require a clean repository root")
    if tag.encode() not in git("tag", "--points-at", "HEAD").splitlines():
        raise PackageError(f"{tag} does not point at HEAD")
    return tag[1:]


def build(options):
    root = options.root.resolve()
    desktop = options.kind == "desktop"
    profile = "debug" if options.debug else "release"
    profile_flag = [] if options.debug else ["--release"]
    ui_manifest = root / UI_MANIFEST
    if desktop and not ui_manifest.is_file():
        raise PackageError(f"desktop packages need {UI_MANIFEST}")

    if options.release_tag and options.debug:
        raise PackageError("release tags cannot be used with --debug")
    if options.release_tag and desktop and not options.notices:
        raise PackageError("desktop releases require --notices for Impeller")
    tagged = tagged_version(root, options.release_tag) if options.release_tag else None
    workspace = metadata(root, root / "Cargo.toml")
    binaries = workspace_binaries(workspace, options.with_compare)
    if "rexcoded" not in binaries:
        raise PackageError("the workspace has no rexcoded binary")
    versions = {package["name"]: package["version"] for package in workspace["packages"]}
    version = tagged or versions["rexcoded"]

    cargo(root, "build", "--workspace", *profile_flag, "--locked")
    datasets = [workspace]
    ui_target = None
    if desktop:
        ui = metadata(root, ui_manifest)
        datasets.append(ui)
        cargo(root, "build", "--manifest-path", str(ui_manifest), "--bin", UI_BINARY, *profile_flag, "--locked")
        ui_target = Path(ui["target_directory"])

    name = f"rexcode-{options.kind}-{version}-linux-{platform.machine()}"
    if options.debug:
        name += "-debug"
    out = (options.out or Path(workspace["target_directory"]) / "packages").resolve()
    out.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(dir=out) as scratch:
        stage = Path(scratch) / name
        built = Path(workspace["target_directory"]) / profile
        for binary in binaries:
            install_file(built / binary, stage / "bin" / binary, 0o755)
        for script in ("install.sh", "uninstall.sh"):
            install_file(PACKAGING / script, stage / script, 0o755)
        install_file(PACKAGING / "INSTALL.md", stage / "INSTALL.md", 0o644)
        install_file(PACKAGING / "rexcoded.service", stage / "share/rexcoded.service", 0o644)
        documents = stage / "share/doc"
        missing = write_notices(datasets, documents)
        add_extra_notices(options.notices, documents)
        for path in sorted(root.iterdir()):
            if path.is_file() and LICENSE_FILE.match(path.name):
                install_file(path, documents / path.name, 0o644)
        if desktop:
            install_file(ui_target / profile / UI_BINARY, stage / "bin" / UI_BINARY, 0o755)
            install_file(ui_manifest.parent / "fonts/Geist-OFL.txt", documents / "Geist-OFL.txt", 0o644)
            install_file(PACKAGING / "licenses/Zeron-MIT.txt", documents / "Zeron-MIT.txt", 0o644)
            impeller = options.impeller or ui_target / IMPELLER
            install_file(impeller, stage / "lib/libimpeller.so", 0o755)
            install_file(PACKAGING / "rexcode.desktop", stage / "share/rexcode.desktop", 0o644)
            if not options.notices:
                print("warning: no --notices directory covers libimpeller.so", file=sys.stderr)
        (stage / "VERSION").write_text(f"{version}\n", encoding="ascii")
        for item in missing:
            print(f"warning: no license text for {item}", file=sys.stderr)
        archive = out / f"{name}.tar.gz"
        write_archive(stage, archive)
    return archive


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=["headless", "desktop"])
    parser.add_argument("--release-tag", help="use the exact vMAJOR.MINOR.PATCH tag at HEAD")
    parser.add_argument("--debug", action="store_true", help="debug profile, for smoke tests")
    parser.add_argument("--with-compare", action="store_true", help="include rexcode-compare")
    parser.add_argument("--root", type=Path, default=PACKAGING.parent)
    parser.add_argument("--out", type=Path, help="default: <target>/packages")
    parser.add_argument("--impeller", type=Path, help="path to libimpeller.so")
    parser.add_argument("--notices", type=Path, action="append", default=[],
                        help="directory of extra license files; repeatable")
    try:
        print(build(parser.parse_args(arguments)))
    except (PackageError, OSError) as error:
        print(f"package: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
