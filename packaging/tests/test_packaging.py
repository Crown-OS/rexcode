import fcntl
import hashlib
import os
import platform
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent.parent

# Stands in for Cargo: answers `metadata` and writes placeholder binaries for `build`.
FAKE_CARGO = r'''
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
manifest = Path(args[args.index("--manifest-path") + 1]) if "--manifest-path" in args else Path("Cargo.toml").resolve()
root = manifest.parent
ui = root.name == "rexcode-ui"
binaries = ["rexcode"] if ui else ["rexcoded", "rexcode-cli", "rexcode-compare"]

def package(name, directory):
    bins = binaries if name == "member" else []
    return {"id": name, "name": "rexcoded" if name == "member" else name,
            "version": "1.2.3", "license": "MIT", "manifest_path": str(directory / "Cargo.toml"),
            "targets": [{"name": b, "kind": ["bin"]} for b in bins]}

if args[0] == "metadata":
    vendor = Path(os.environ["FAKE_VENDOR"])
    deps = [{"pkg": "shipped", "dep_kinds": [{"kind": None}]},
            {"pkg": "devonly", "dep_kinds": [{"kind": "dev"}]}]
    print(json.dumps({
        "workspace_members": ["member"],
        "target_directory": str(root / "target"),
        "packages": [package("member", root)] + [package(n, vendor / n) for n in ("shipped", "devonly")],
        "resolve": {"nodes": [{"id": "member", "deps": deps},
                              {"id": "shipped", "deps": []}, {"id": "devonly", "deps": []}]},
    }))
else:
    output = root / "target" / ("release" if "--release" in args else "debug")
    output.mkdir(parents=True, exist_ok=True)
    for name in binaries:
        (output / name).write_text("#!/bin/sh\necho " + os.environ.get("FAKE_BUILD", "one") + "\n")
    if ui:
        lib = root / "target/.impeller_cache/linux_x64/lib"
        lib.mkdir(parents=True, exist_ok=True)
        (lib / "libimpeller.so").write_text("library")
'''


class PackagingTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.root = self.scratch / "root"
        ui = self.root / "crates/rexcode-ui"
        ui.mkdir(parents=True)
        (self.root / "Cargo.toml").write_text("")
        (ui / "Cargo.toml").write_text("")
        (ui / "fonts").mkdir()
        (ui / "fonts/Geist-OFL.txt").write_text("font license")
        for name in ("shipped", "devonly"):
            directory = self.scratch / "vendor" / name
            directory.mkdir(parents=True)
            (directory / "LICENSE").write_text(f"{name} license")
        cargo = self.scratch / "cargo"
        cargo.write_text(f"#!{sys.executable}\n{FAKE_CARGO}")
        cargo.chmod(0o755)
        self.home = self.scratch / "home with space"
        self.home.mkdir()
        self.environment = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "CARGO": str(cargo),
            "FAKE_VENDOR": str(self.scratch / "vendor"),
        }
        self.prefix = self.home / ".local"
        self.meta = self.prefix / "lib/rexcode-install"
        self.unit = self.home / ".config/systemd/user/rexcoded.service"
        self.state = self.prefix / "state/rexcode"

    def run_command(self, *command, ok=True, **extra):
        result = subprocess.run(
            [str(part) for part in command],
            env=self.environment | extra,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode == 0, ok, result.stdout + result.stderr)
        return result

    def package(self, kind, *options, build="one"):
        out = self.scratch / f"out-{build}"
        result = self.run_command(
            sys.executable, PACKAGING / "package.py", kind,
            "--root", self.root, "--out", out, *options, FAKE_BUILD=build,
        )
        return Path(result.stdout.strip())

    def test_release_uses_exact_clean_tag(self):
        def git(*args):
            self.run_command("git", "-C", self.root, *args)

        git("init", "-q")
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "fixture")
        git("tag", "v2.3.4")
        command = [sys.executable, PACKAGING / "package.py", "headless", "--root", self.root,
                   "--release-tag"]
        for tag in ("v2.3.5", "v02.3.4", "../v2.3.4"):
            self.run_command(*command, tag, ok=False)
        self.run_command(*command, "v2.3.4", "--debug", ok=False)
        archive = self.package("headless", "--release-tag", "v2.3.4")
        self.assertIn("headless-2.3.4-", archive.name)
        with tarfile.open(archive) as tar:
            self.assertEqual(tar.extractfile(archive.name[:-7] + "/VERSION").read(), b"2.3.4\n")
        (self.root / "Cargo.toml").write_text("# modified")
        self.assertIn("clean", self.run_command(*command, "v2.3.4", ok=False).stderr)

    def unpack(self, kind, build="one"):
        archive = self.package(kind, build=build)
        destination = self.scratch / f"unpacked-{kind}-{build}"
        destination.mkdir()
        # The archive was made by this test.
        with tarfile.open(archive) as tar:
            tar.extractall(destination, filter="data")
        return destination / archive.name.removesuffix(".tar.gz")

    def install(self, package, *options, ok=True):
        return self.run_command("bash", package / "install.sh", *options, ok=ok)

    def installed(self, *options, ok=True):
        return self.run_command("bash", self.meta / "install.sh", *options, ok=ok)

    def version(self):
        return self.run_command(self.prefix / "bin/rexcoded").stdout.strip()

    def test_headless_archive_and_checksum(self):
        archive = self.package("headless")
        stem = f"rexcode-headless-1.2.3-linux-{platform.machine()}"
        self.assertEqual(archive.name, f"{stem}.tar.gz")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        checksum = archive.with_name(archive.name + ".sha256").read_text()
        self.assertEqual(checksum, f"{digest}  {archive.name}\n")
        with tarfile.open(archive) as tar:
            names = set(tar.getnames())
        for path in ("bin/rexcoded", "bin/rexcode-cli", "install.sh", "uninstall.sh",
                     "share/rexcoded.service", "share/doc/licenses/shipped-1.2.3/LICENSE"):
            self.assertIn(f"{stem}/{path}", names)
        self.assertNotIn(f"{stem}/bin/rexcode-compare", names)
        self.assertNotIn(f"{stem}/bin/rexcode", names)
        self.assertFalse([name for name in names if "devonly" in name])

    def test_debug_and_compare_options(self):
        archive = self.package("headless", "--debug", "--with-compare")
        self.assertTrue(archive.name.endswith("-debug.tar.gz"))
        with tarfile.open(archive) as tar:
            self.assertTrue(any(name.endswith("bin/rexcode-compare") for name in tar.getnames()))

    def test_desktop_install_runs_through_wrapper(self):
        package = self.unpack("desktop")
        self.assertEqual((package / "share/doc/Geist-OFL.txt").read_text(), "font license")
        self.assertIn("2026 Wing", (package / "share/doc/Zeron-MIT.txt").read_text())
        self.install(package)
        wrapper = self.prefix / "bin/rexcode"
        self.assertEqual(self.run_command(wrapper).stdout, "one\n")
        self.assertTrue((self.prefix / "lib/rexcode/libimpeller.so").is_file())
        desktop = self.prefix / "share/applications/rexcode.desktop"
        self.assertIn(f'Exec="{wrapper}"', desktop.read_text())
        # Replacing it with a headless package removes the desktop files.
        self.install(self.unpack("headless"))
        self.assertFalse(wrapper.exists())
        self.assertFalse(desktop.exists())
        self.assertFalse((self.prefix / "lib/rexcode").exists())

    def test_upgrade_rollback_and_uninstall(self):
        first = self.unpack("headless", "one")
        second = self.unpack("headless", "two")
        self.install(first, "--provider", "claude")
        self.state.mkdir(parents=True)
        (self.state / "journal").write_text("before")

        self.install(second)
        self.assertEqual(self.version(), "two")
        self.assertIn("--provider claude", self.unit.read_text())
        (self.state / "journal").write_text("after")

        self.installed("--rollback", "--restore-state")
        self.assertEqual(self.version(), "one")
        self.assertEqual((self.state / "journal").read_text(), "before")
        kept = list(self.state.parent.glob("rexcode.replaced-*"))
        self.assertEqual([(path / "journal").read_text() for path in kept], ["after"])

        self.run_command("bash", self.meta / "uninstall.sh")
        self.assertFalse((self.prefix / "bin/rexcoded").exists())
        self.assertFalse(self.unit.exists())
        self.assertTrue((self.state / "journal").exists())

        self.installed("--rollback")
        self.assertEqual(self.version(), "one")

    def test_license_batches_preserve_foreign_files_modes_and_links(self):
        package = self.unpack("headless")
        source = package / "share/doc/licenses"
        names = [f"notice {n}" for n in range(136)]
        for name in names:
            (source / name).write_text(name)
        docs = self.prefix / "share/doc/rexcode/licenses"
        docs.mkdir(parents=True)
        original = docs / "local"
        original.write_text("local")
        link = docs / names[0]
        link.symlink_to(original)
        self.install(package)
        self.assertEqual(original.read_text(), "local")
        for name in names:
            self.assertEqual((docs / name).read_text(), name)
            self.assertEqual((docs / name).stat().st_mode & 0o777, 0o644)
        self.installed("--rollback")
        self.assertTrue(link.is_symlink())
        self.assertEqual(link.read_text(), "local")
        self.assertFalse(any((docs / name).exists() for name in names[1:]))

    def test_rollback_of_first_install_restores_foreign_file(self):
        foreign = self.prefix / "bin/rexcoded"
        foreign.parent.mkdir(parents=True)
        foreign.write_text("mine")
        self.install(self.unpack("headless"))
        self.installed("--rollback")
        self.assertEqual(foreign.read_text(), "mine")
        self.assertFalse(self.unit.exists())
        self.installed("--rollback", ok=False)

    def test_failed_upgrade_restores_previous_files(self):
        self.install(self.unpack("headless", "one"))
        broken = self.unpack("headless", "two")
        (broken / "share/rexcoded.service").unlink()
        self.install(broken, ok=False)
        self.assertEqual(self.version(), "one")
        self.assertTrue(self.unit.exists())

    def test_failed_upgrade_restores_manager_scripts(self):
        self.install(self.unpack("headless", "one"))
        old = (self.meta / "install.sh").read_bytes()
        broken = self.unpack("headless", "two")
        with (broken / "install.sh").open("a") as script:
            script.write("\n# new manager\n")
        (broken / "uninstall.sh").unlink()
        self.install(broken, ok=False)
        self.assertEqual((self.meta / "install.sh").read_bytes(), old)
        self.assertTrue((self.meta / "uninstall.sh").is_file())

    def test_restore_matching_state_after_rollback(self):
        self.install(self.unpack("headless", "one"))
        self.state.mkdir(parents=True)
        data = self.state / "journal"
        data.write_text("old")
        self.install(self.unpack("headless", "two"))
        data.write_text("new")
        self.installed("--rollback")
        self.assertEqual(data.read_text(), "new")
        self.installed("--state-from", "000002")
        self.assertEqual(data.read_text(), "old")
        self.assertEqual(self.version(), "one")

    def test_refuses_while_daemon_holds_the_lock(self):
        package = self.unpack("headless")
        state = self.home / ".local/state/rexcode"
        state.mkdir(parents=True)
        with (state / "daemon.lock").open("w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            result = self.install(package, ok=False)
        self.assertIn("rexcoded is running", result.stderr)
        self.assertFalse((self.prefix / "bin/rexcoded").exists())

    def test_rejects_unsafe_prefix(self):
        package = self.unpack("headless")
        for prefix in ("relative", f"{self.home}/a$b", f"{self.home}/a:b"):
            self.install(package, "--prefix", prefix, ok=False)


if __name__ == "__main__":
    unittest.main()
