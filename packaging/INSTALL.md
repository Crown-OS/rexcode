# Install Rexcode

Packages run on Linux with systemd and need `bash`, `flock` (util-linux) and coreutils. They are built against the build machine's glibc, so the target needs the same version or newer. Agent CLIs such as `claude` are not included.

Check the download, unpack it and install for the current user.

```sh
sha256sum -c rexcode-*.tar.gz.sha256
tar -xzf rexcode-*.tar.gz
cd rexcode-*/
./install.sh
systemctl --user daemon-reload
systemctl --user enable --now rexcoded
```

A checksum from the same place as the archive detects damage, not tampering.

Files go under `~/.local`, or `--prefix DIR`. The service uses the offline mock provider unless you pass `--provider claude`, which can incur provider charges. Upgrades keep that choice. Unit edits are overwritten by upgrades, so put changes in a drop-in (`systemctl --user edit rexcoded`). Add the directory of `claude` to `PATH` there if the service cannot find it.

## Upgrade and roll back

Stop the daemon, then run `install.sh` from the new package. The installer refuses to run while it holds the state lock. It first saves the replaced files and a copy of the state directory under `<prefix>/lib/rexcode-install/backups`. A failed install restores the saved files.

```sh
systemctl --user stop rexcoded
~/.local/lib/rexcode-install/install.sh --rollback
systemctl --user daemon-reload
systemctl --user start rexcoded
```

Rollback keeps your current messages. If the older version cannot read them, add `--restore-state`. This returns the state from before the upgrade and moves the current state to `rexcode.replaced-*` beside it. Messages written since the upgrade are only in that directory.

If you already rolled back the programs, stop the daemon and use
`~/.local/lib/rexcode-install/install.sh --state-from 000002` with the backup
number printed by the rollback. This restores only the matching data and
keeps the displaced state beside the state directory.

## Remove

```sh
systemctl --user disable --now rexcoded
~/.local/lib/rexcode-install/uninstall.sh
systemctl --user daemon-reload
```

Messages and backups stay. Backups hold unencrypted messages and are never pruned, so delete `<prefix>/lib/rexcode-install` and the state directory when you no longer need them.

Licenses and notices are in `share/doc` in the package and `<prefix>/share/doc/rexcode` after installation.
