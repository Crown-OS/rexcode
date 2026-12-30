use std::path::PathBuf;
use std::process::Command;

fn rexcode(dir: &std::path::Path) -> PathBuf {
    let link = dir.join("rexcode");
    #[cfg(unix)]
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rexcode"), &link).unwrap();
    #[cfg(not(unix))]
    std::fs::copy(env!("CARGO_BIN_EXE_rexcode"), &link).unwrap();
    link
}

#[cfg(unix)]
#[test]
fn every_subcommand_s_help_is_the_shared_command_line_s() {
    let dir = tempfile::tempdir().unwrap();
    let rexcode = rexcode(dir.path());
    let version = env!("CARGO_PKG_VERSION");
    for path in rexcode_cli::subcommand_paths(version) {
        let out = Command::new(&rexcode)
            .args(&path)
            .arg("--help")
            .env("REXCODE_DATA_DIR", dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{path:?}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim_end(),
            rexcode_cli::help_for(version, &path).trim_end(),
            "rexcode {} --help",
            path.join(" ")
        );
    }
}

#[test]
fn version_is_rexcode_and_the_workspace_s() {
    let out = Command::new(env!("CARGO_BIN_EXE_rexcode"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("rexcode {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_bad_argument_exits_as_clap_does() {
    let out = Command::new(env!("CARGO_BIN_EXE_rexcode"))
        .arg("--no-such-flag")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--no-such-flag"));
}
