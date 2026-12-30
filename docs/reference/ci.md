# CI and releases

| Workflow | Runs | Does |
| --- | --- | --- |
| [`ci.yml`](../../.github/workflows/ci.yml) | pull requests, pushes to `main`, releases, by hand | tests every platform |
| [`release.yml`](../../.github/workflows/release.yml) | tags `v*`, by hand | tests, builds and publishes |
| [`weekly-tests.yml`](../../.github/workflows/weekly-tests.yml) | Mondays, by hand | the slow tests, and what CI leaves out |
| [`cursor-sdk-update.yml`](../../.github/workflows/cursor-sdk-update.yml) | by hand | opens a pull request for a newer Cursor SDK |

`zgx-build.yml` (desktop packages), `android.yml` and `cursor-compatibility.yml`
are parts the others call.

## CI

| Job | Linux x64 | Linux ARM64 | macOS | Windows |
| --- | --- | --- | --- | --- |
| Core: engine, harness, updater, command line | full suite | updater, command line | updater, preview, text, plugins, command line | harness, engine, updater, command line |
| Desktop app | unit, integration and interface tests | | the same | compiles, packages, installs, uninstalls |

**iOS** runs the mobile core's tests, checks the generated bindings and runs the
app's tests in a simulator. **Android** builds the APK. **Edge services** and
**Cursor SDK** run their own suites.

A pull request runs only what its files can break:
[`scripts/ci/changes.sh`](../../scripts/ci/changes.sh) decides, and a path it
doesn't know runs everything. `main` and releases always run everything.

**CI result** passes when no job failed. Require that one check in `main`'s
branch rules; the others are skipped at times.

[`scripts/ci/zgx-known-failures.txt`](../../scripts/ci/zgx-known-failures.txt)
lists desktop interface tests allowed to fail. CI uses nextest's `ci` profile
([`nextest.toml`](../../scripts/ci/nextest.toml)), which leaves the slowest
tests to the weekly run.

## Releasing

```sh
scripts/bump-version.sh 0.4.0
git commit -am "Release 0.4.0"
git push origin main
git tag v0.4.0
git push origin v0.4.0
```

`release.yml` stops unless the tag matches `Cargo.toml`, is on `main` and is
newer than the latest release. It then runs CI and builds the packages side by
side. If all of it passes, it publishes them as the latest GitHub release, with
notes generated from the merged pull requests. Installed apps offer the update
the next time they open. If anything fails nothing is published: rerun the
failed jobs, or fix it and tag the next version.

| File | For |
| --- | --- |
| `rexcode-<version>-macos-arm64.dmg` | macOS |
| `rexcode-<version>-macos-arm64-app.tar.gz` | macOS updates |
| `rexcode-<version>-windows-x86_64-setup.exe`, `.zip`, `.exe` | Windows: installer, portable, updates |
| `rexcode-<version>-linux-{x86_64,aarch64}.tar.gz` | Linux, and its updates |
| `rexcode-<version>-android-arm64.apk` | Android, when signed |
| `install.sh`, `latest.txt` | the Linux installer |
| `manifest.json` | the updater: the version and each file's SHA-256 |
| `SHA256SUMS` | checking a download |

`gh attestation verify <file> --repo Crown-OS/rexcode` shows that a file was
built by this workflow.

To try the packages without releasing, run **Release** by hand and download the
run's artifacts.

## Signing

Releases work without any of these secrets, with the drawback in the last column.

| Secrets | Without them |
| --- | --- |
| `MACOS_CERT_P12` (base64), `MACOS_CERT_PASSWORD`: a Developer ID Application certificate | macOS refuses the downloaded app until it's allowed in System Settings → Privacy & Security |
| `AC_API_KEY_P8`, `AC_API_KEY_ID`, `AC_API_ISSUER_ID`: an App Store Connect key, to notarize | the same |
| `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` | the release has no Android app |

Set them for the repository, or in the environments `apple-release` and
`android-release` to limit them to releases. Windows packages aren't signed, so
SmartScreen warns on first launch.

`testflight.yml` (iOS) and `deploy.yml` (the inherited edge services) run only by
hand, and need accounts this repository doesn't have yet.

## Locally

```sh
scripts/ci/test-core.sh           # core, as on Linux
scripts/ci/test-zgx.sh rust       # desktop: `rust`, `tests` or `ui <path to zgx>`
scripts/ci/lint-workflows.sh      # after editing a workflow
```
