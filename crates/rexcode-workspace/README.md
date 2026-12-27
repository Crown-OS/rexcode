# rexcode-workspace

Project files, watches, approved actions and local previews, as a library and a Linux CLI. The desktop uses this library for browsing and conflict-aware editing.

## Command line

```sh
rexcode-workspace . list src
rexcode-workspace . search --ignore-case needle
rexcode-workspace . read src/lib.rs
rexcode-workspace . save src/lib.rs "$revision" < new-contents
rexcode-workspace . save notes.md --new < notes
rexcode-workspace . watch src
rexcode-workspace preview status http://localhost:3000
rexcode-workspace preview open http://localhost:3000
```

The first argument is the project root. Write `./preview` for a directory named `preview`. Results are JSON. A save that loses to another change exits with status 2 and leaves the file alone.

## Files

- Paths are relative to the root. `..`, absolute paths and `.git` are rejected.
- Symbolic links are listed but never followed, including links that stay inside the project.
- Files are limited to 4 MiB. Reading requires UTF-8.
- Listings stop at 10,000 entries, searches at 1,000 matches or about 64 MiB, and walks at 50,000 entries. Results say when they are truncated.
- Search and watches leave out `target` and `node_modules`. They do not read `.gitignore`.

A revision is the SHA-256 of the file contents. A save writes a temporary file, syncs it and renames it into place. It keeps permission bits and refuses read-only files. It does not keep ownership, ACLs, extended attributes or hard links. Saves through this library are serialized; another program can still write in the short interval between the last check and the rename. `"durable":false` means the change is visible but the directory sync failed. A crash can leave a `.rexcode-save-*` file.

Watches poll, so several changes between polls appear as their net effect. An in-place write of the same size within one filesystem timestamp tick can be missed. Use the revision check, not the watch, to protect a save.

## Actions

Declare actions in `.rexcode/actions.json`.

```json
{"actions": [{"name": "test", "argv": ["cargo", "test"], "directory": "", "timeout_seconds": 600}]}
```

Review the definition and its digest, then approve that digest.

```sh
rexcode-workspace . actions
rexcode-workspace . approve test "$digest"
rexcode-workspace . run test
rexcode-workspace . revoke test
```

Approvals are stored under `$XDG_STATE_HOME/rexcode/approvals` or `~/.local/state/rexcode/approvals`, and apply to one project root and one exact definition. The store cannot be inside the project, so actions are unavailable when the project contains it, such as when the root is your home directory.

**An action is not sandboxed.** It runs with your environment and permissions. Approval covers its definition, not the scripts, build files or programs it runs, which can change afterwards.

Each output stream is limited to 256 KiB and returned when the action ends. Exit, timeout, Ctrl+C, SIGTERM and SIGHUP kill its process group. A process that starts its own session can outlive it.

## Previews

A preview is an `http` or `https` URL that you supply, with an explicit port on `localhost`, `127.0.0.0/8` or `[::1]`. Status only checks that the port accepts a connection. Open passes the URL to `xdg-open`. Nothing is discovered or opened automatically, and the server can redirect the browser elsewhere.

## Not included

Server discovery, live action logs, PTYs, editor views, remote authorization and daemon integration.
