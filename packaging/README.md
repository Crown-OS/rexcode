# Packaging

Build standalone tarballs on Linux. Requires Python 3 and Cargo. Nothing is published or installed.

```sh
python3 packaging/package.py headless
python3 packaging/package.py desktop --notices path/to/impeller-licenses
python3 packaging/package.py headless --debug   # smoke test
```

The archive and its `.sha256` file go to `target/packages`, or `--out DIR`.

- **headless** runs `cargo build --workspace --release --locked` and ships every workspace binary except `rexcode-compare` (`--with-compare` adds it).
- **desktop** also builds `rexcode` from `crates/rexcode-ui/Cargo.toml` and ships `libimpeller.so` from that build's `target/.impeller_cache/linux_x64/lib`, or `--impeller FILE`. Prepare sources with `scripts/toolkit.sh --desktop` first.

## Notices

`share/doc/NOTICES.txt` lists every non-dev dependency of the built workspaces, with the license files found in each crate. The builder warns about crates that carry none. Cargo cannot see `libimpeller.so`, bundled C sources inside crates, fonts or copied code, so pass their license files with `--notices DIR` (repeatable). Review the warnings and the notices before any release. The list can include build-only dependencies.

## Test

```sh
python3 -m unittest discover -s packaging/tests -v
```

The tests use a fake Cargo and temporary home directories. They do not build Rust, call systemd or touch your installation.

See [INSTALL.md](INSTALL.md) for installation, backup and rollback.

## Verify a real build

Run `python3 packaging/smoke.py target/packages/rexcode-headless-0.0.0-linux-x86_64.tar.gz`
with Python 3.12 or newer. Substitute the desktop archive to check its entry and
dynamic library dependencies. Use a locally built archive. The smoke test runs
its installer in a temporary home, starts six concurrent mock chats, backs up
the live store, reinstalls, rolls back, restores, checks all six histories and
uninstalls. It never registers a service or contacts a provider.

The desktop builder uses the CrownUI workspace license files and supplemental
texts in `packaging/licenses` where crates omit them. AccessKit, Blinc and
Taffy texts are from the Git revisions recorded in their crates. The Impellers
crate declares MIT but omits a license file, so its notice identifies the
source and reproduces the standard terms. Review attribution before publishing.
Include the matching Flutter engine's `sky_engine/LICENSE` from the URL in
`target/.impeller_cache/linux_x64/LICENSE.sdk.md` under the desktop workspace.

## Tagged builds

Merge the reviewed changes into main and check CI on that revision before
tagging. For a release, use a clean checkout of the exact tag and pass
`--release-tag vMAJOR.MINOR.PATCH` to each package command. This uses the
tag for the archive name and VERSION file. Debug builds reject this flag.
Desktop releases also require `--notices`. Keep supplemental files outside
the checkout. Review the notices, verify the checksums and smoke-test both
archives before attaching them to the GitHub release.
