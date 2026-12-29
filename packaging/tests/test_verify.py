import hashlib
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from verify import verify


class Distribution(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for kind, host in [
            ("desktop", "linux-x86_64"),
            ("headless", "linux-x86_64"),
            ("headless", "linux-aarch64"),
            ("compare", "aarch64-apple-darwin"),
            ("compare", "x86_64-pc-windows-msvc"),
        ]:
            self.archive = self.root / f"rexcode-{kind}-1.2.3-{host}.tar.gz"
            self.archive.write_bytes(host.encode())
            self.checksum = self.root / (self.archive.name + ".sha256")
            digest = hashlib.sha256(host.encode()).hexdigest()
            self.checksum.write_bytes(f"{digest}  {self.archive.name}\n".encode())

    def test_complete(self):
        verify(self.root, "1.2.3")

    def test_wrong_version(self):
        with self.assertRaises(ValueError):
            verify(self.root, "1.2.4")

    def test_extra_file(self):
        (self.root / "unrelated").touch()
        with self.assertRaises(ValueError):
            verify(self.root, "1.2.3")

    def test_missing_checksum(self):
        self.checksum.unlink()
        with self.assertRaises(ValueError):
            verify(self.root, "1.2.3")

    def test_corrupt_archive(self):
        self.archive.write_bytes(b"damaged")
        with self.assertRaises(ValueError):
            verify(self.root, "1.2.3")
