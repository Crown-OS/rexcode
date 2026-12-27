#!/usr/bin/env python3
"""Exercise a locally built archive in a fresh, isolated home. No systemd needed."""
import concurrent.futures
import contextlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def exercise(archive, root):
    root = Path(root)
    subprocess.run(["sha256sum", "-c", archive.name + ".sha256"],
                   cwd=archive.parent, check=True)
    with tarfile.open(archive) as bundle:
        bundle.extractall(root, filter="data")
    package = root / archive.name.removesuffix(".tar.gz")
    home = root / "home"
    home.mkdir(mode=0o700)
    env = dict(os.environ, HOME=str(home))
    for name in ("STATE", "CONFIG", "DATA", "CACHE"):
        env[f"XDG_{name}_HOME"] = str(home / name.lower())
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    env["XDG_RUNTIME_DIR"] = str(runtime)
    prefix = home / ".local"
    binaries = prefix / "bin"

    def run(*command):
        return subprocess.check_output(command, cwd=home, env=env, text=True, timeout=60, stderr=subprocess.PIPE)

    def cli(*args):
        return run(binaries / "rexcode-cli", *args)

    @contextlib.contextmanager
    def daemon():
        with subprocess.Popen([binaries / "rexcoded", "--provider", "mock"],
                              cwd=home, env=env) as proc:
            try:
                until = time.monotonic() + 10
                while True:
                    check(proc.poll() is None, "daemon exited during startup")
                    if (runtime / "rexcode/daemon.sock").is_socket():
                        try:
                            cli("replay", f"{1:032x}", "0")
                            break
                        except subprocess.CalledProcessError:
                            pass
                    check(time.monotonic() < until, "no daemon socket")
                    time.sleep(0.05)
                yield
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()

    def stream(number):
        chat = f"{number:032x}"
        text = f"pane {number} " + "delta " * 128
        cli("create", "--command-id", chat, f"pane {number}")
        cli("send", chat, text)
        through = 3
        chunks = []
        until = time.monotonic() + 45
        while time.monotonic() < until:
            batch = json.loads(cli("replay", chat, str(through)))["Replay"]["Events"]
            for entry in batch:
                through += 1
                check(entry["sequence"] == through, "gap or duplicate")
                event = entry["event"]
                if "AssistantDelta" in event:
                    chunks.append(event["AssistantDelta"]["text"])
                if "OutcomeRecorded" in event:
                    check(event["OutcomeRecorded"]["outcome"] == "Succeeded", "failed turn")
                    check("".join(chunks) == "Mock reply: " + text, "mixed streams")
                    return chat, through
            time.sleep(0.02)
        raise TimeoutError(chat)

    installer = package / "install.sh"
    run(installer)
    check((home / "config/systemd/user/rexcoded.service").exists(), "missing service")
    if (package / "bin/rexcode").exists():
        check((home / "data/applications/rexcode.desktop").exists(), "missing desktop entry")
        lib = prefix / "lib/rexcode"
        linked = run("env", f"LD_LIBRARY_PATH={lib}", "ldd", lib / "rexcode")
        check("not found" not in linked, linked)
    backup = home / "saved.db"
    recovery = binaries / "rexcode-recovery"
    with daemon(), concurrent.futures.ThreadPoolExecutor(max_workers=6) as workers:
        streams = list(workers.map(stream, range(1, 7)))
        run(recovery, "backup", backup)
    run(recovery, "verify", backup)
    run(installer)
    run(prefix / "lib/rexcode-install/install.sh", "--rollback", "--restore-state")
    run(recovery, "restore", backup)
    with daemon():
        for chat, end in streams:
            replay = json.loads(cli("replay", chat, "0"))["Replay"]["Events"]
            check(replay[-1]["sequence"] == end, "restore lost messages")
    run(prefix / "lib/rexcode-install/uninstall.sh")
    check(not (binaries / "rexcoded").exists(), "uninstall left the daemon installed")
    check((home / "state/rexcode/journal.sqlite3").exists(), "uninstall deleted user data")
    print("Passed install, six concurrent streams, backup, reinstall, rollback, restore and uninstall")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rx-smoke-") as directory:
        exercise(Path(sys.argv[1]).resolve(), directory)
