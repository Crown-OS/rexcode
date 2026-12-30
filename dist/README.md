# Packaging

Releases ship the **zgx** desktop app (`apps/zgx`, built with `--features beta`)
alongside `rexcode-engine` built from the same commit (`.github/workflows/release.yml`
→ `.github/workflows/zgx-build.yml`). Each platform packages `ui/` and
`plugins-builtin/` beside the binary so templates inherit from Rexcode's scripts.
The engine must be built with `LUAU_CXXFLAGS=-DNDEBUG` (release scripts refuse
an engine compiled with Luau asserts).

## Linux

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p rexcode --bin rexcode-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/rexcode-engine" \
  scripts/package-linux.sh
```

Produces `target/package/rexcode-<version>-linux-<arch>.tar.gz` containing:

- `rexcode` — the ZGX desktop app and CLI dispatcher (`rexcode headless` and other
  engine subcommands hand off to `rexcode-engine` beside it)
- `rexcode-engine` — the background engine binary
- `ui/` and `plugins-builtin/` — Rexcode's Luau interface and built-in plugins
- `rexcode.desktop` — XDG desktop entry template (`Exec=rexcode` for packagers;
  the installers rewrite `Exec`, `TryExec`, and `Icon` to absolute paths under
  `~/.rexcode/app/current`, since `~/.local/bin` is often not on a desktop
  session's `PATH`)
- `rexcode.png` — 1024×1024 Rexcode app icon (`scripts/make-app-icons.py`)
- `install.sh` — installs into `~/.rexcode/app/<version>` behind a `current`
  symlink (the curl installer's layout, which the in-app updater manages),
  links `~/.local/bin/rexcode` to it, and writes the desktop entry and icon under
  `$XDG_DATA_HOME` (default `~/.local/share`). The curl installer does the same
  from the extracted tarball; `scripts/test-linux-desktop-entry.sh` checks both

Without `ZGX_VERSION` / `ZGX_ENGINE`, `scripts/package-linux.sh` packages the
standalone `apps/rexcode` CLI/engine binaries (`PROFILE=debug` for a fast CI
smoke package).

## macOS

Requires a macOS host (Apple silicon, macOS 13+ minimum) and **Zig 0.16**
(`brew install zig@0.16`, for Ghostty terminals in `apps/zgx`):

```sh
LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p rexcode --bin rexcode-engine
ZGX_VERSION="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')" \
ZGX_ENGINE="$PWD/target/release/rexcode-engine" \
  scripts/package-zgx-macos.sh
```

Produces, under `target/package-zgx/`:

- `Rexcode.app` — with `Contents/MacOS/rexcode` (the ZGX app),
  `Contents/MacOS/Rexcode Engine` (the engine helper), and
  `Contents/Resources/{ui,plugins-builtin,rexcode.icns,Assets.car,licenses}`
- `rexcode-<version>-macos-<arch>.dmg` — distributable disk image
- `rexcode-<version>-macos-<arch>-app.tar.gz` — auto-updater archive

The script runs `scripts/macos-app-icon.sh` (`Assets.car` from
`dist/macos/Rexcode.icon` on Xcode 26+, plus `rexcode.icns` from
`dist/macos/icon-1024.png`), ad-hoc signs by default, and signs/notarizes when
`CODESIGN_IDENTITY` and `NOTARY_KEY_PATH` / `NOTARY_KEY_ID` / `NOTARY_ISSUER_ID`
are set.

## Windows

Requires Inno Setup 6 (`winget install JRSoftware.InnoSetup`):

```powershell
$env:LUAU_CXXFLAGS = '-DNDEBUG'
cargo build --release --locked -p rexcode --bin rexcode
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
./scripts/package-windows.ps1 `
  -ReleasesUrl https://github.com/Crown-OS/rexcode/releases/latest/download `
  -ZgxVersion $version `
  -ZgxEngine "$PWD\target\release\rexcode.exe"
```

Produces, under `target/package/`:

- `rexcode-<version>-windows-<arch>-setup.exe` — the per-user installer built
  from `dist/windows/rexcode.iss` with Inno Setup 6
- `rexcode-<version>-windows-<arch>.zip` — the portable package containing
  `rexcode.exe`, `rexcode-update.json`, and `beta\<version>\{ui,plugins-builtin,engine\rexcode.exe}`
- `rexcode-<version>-windows-<arch>.exe` — the standalone executable for legacy
  in-place updaters (on first run it fetches the matching zip to populate its
  version folder; omitted on beta builds)

Omitting `-ZgxVersion` / `-ZgxEngine` packages the standalone `apps/rexcode`
CLI/engine binary (exercised by Windows CI installer/CLI smoke tests via
`scripts/test-windows-installer.ps1`).
