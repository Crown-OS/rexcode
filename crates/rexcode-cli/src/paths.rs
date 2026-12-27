//! XDG locations shared by the daemon and its clients.

use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::Context;

const APPLICATION: &str = "rexcode";
const SOCKET_NAME: &str = "daemon.sock";

/// Reads an environment variable. Tests substitute their own values.
pub type Lookup<'a> = dyn Fn(&str) -> Option<OsString> + 'a;

pub fn process_environment(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// XDG requires relative values to be ignored.
fn absolute(lookup: &Lookup<'_>, name: &str) -> Option<PathBuf> {
    lookup(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub fn runtime_dir(lookup: &Lookup<'_>) -> anyhow::Result<PathBuf> {
    let base = absolute(lookup, "XDG_RUNTIME_DIR")
        .context("XDG_RUNTIME_DIR must be set to an absolute path")?;
    Ok(base.join(APPLICATION))
}

pub fn state_dir(lookup: &Lookup<'_>) -> anyhow::Result<PathBuf> {
    let base = absolute(lookup, "XDG_STATE_HOME")
        .or_else(|| absolute(lookup, "HOME").map(|home| home.join(".local/state")))
        .context("XDG_STATE_HOME or HOME must be set to an absolute path")?;
    Ok(base.join(APPLICATION))
}

pub fn socket_path(runtime_dir: &std::path::Path) -> PathBuf {
    runtime_dir.join(SOCKET_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn uses_xdg_locations() -> anyhow::Result<()> {
        let environment = lookup(&[("XDG_RUNTIME_DIR", "/run/u"), ("XDG_STATE_HOME", "/s")]);
        assert_eq!(runtime_dir(&environment)?, PathBuf::from("/run/u/rexcode"));
        assert_eq!(state_dir(&environment)?, PathBuf::from("/s/rexcode"));
        Ok(())
    }

    #[test]
    fn ignores_relative_values() -> anyhow::Result<()> {
        let environment = lookup(&[
            ("XDG_RUNTIME_DIR", "run"),
            ("XDG_STATE_HOME", "state"),
            ("HOME", "/home/u"),
        ]);
        assert!(runtime_dir(&environment).is_err());
        assert_eq!(
            state_dir(&environment)?,
            PathBuf::from("/home/u/.local/state/rexcode")
        );
        Ok(())
    }
}
