//! Private directories, the exclusive daemon lock and the listening socket.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use rexcode_cli::paths;

const LOCK_NAME: &str = "daemon.lock";

/// Ownership of the runtime and state directories for as long as it lives.
#[derive(Debug)]
pub struct Instance {
    socket: PathBuf,
    locks: [File; 2],
}

impl Drop for Instance {
    fn drop(&mut self) {
        // A concurrent fork can keep a reference to the open file description
        // until exec. Release ownership now, even if that child has yet to run.
        for file in &self.locks {
            let _ = file.unlock();
        }
    }
}

impl Instance {
    /// Both directories are locked: one protects the socket, the other the data.
    pub fn acquire(runtime_dir: &Path, state_dir: &Path) -> anyhow::Result<Self> {
        ensure!(
            runtime_dir != state_dir,
            "runtime and state directories must differ"
        );
        Ok(Self {
            socket: paths::socket_path(runtime_dir),
            locks: [lock(runtime_dir)?, lock(state_dir)?],
        })
    }

    /// Listens on the socket, replacing one left by a stopped daemon.
    ///
    /// The returned listener must not outlive this instance.
    pub fn bind(&self) -> anyhow::Result<UnixListener> {
        match std::fs::symlink_metadata(&self.socket) {
            Ok(metadata) => {
                ensure!(
                    metadata.file_type().is_socket(),
                    "{} exists and is not a socket",
                    self.socket.display()
                );
                std::fs::remove_file(&self.socket).context("cannot remove the stale socket")?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("cannot inspect the socket path"),
        }
        let listener = UnixListener::bind(&self.socket)
            .with_context(|| format!("cannot listen on {}", self.socket.display()))?;
        std::fs::set_permissions(&self.socket, Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

fn lock(directory: &Path) -> anyhow::Result<File> {
    make_private(directory)
        .with_context(|| format!("cannot use directory {}", directory.display()))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join(LOCK_NAME))
        .context("cannot open the lock file")?;
    file.try_lock().with_context(|| {
        format!(
            "cannot lock {}; is rexcoded already running?",
            directory.display()
        )
    })?;
    Ok(file)
}

fn make_private(directory: &Path) -> anyhow::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let metadata = std::fs::symlink_metadata(directory)?;
    ensure!(metadata.is_dir(), "not a real directory");
    ensure!(
        metadata.uid() == rustix::process::geteuid().as_raw(),
        "owned by another user"
    );
    std::fs::set_permissions(directory, Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> io::Result<u32> {
        Ok(std::fs::symlink_metadata(path)?.permissions().mode() & 0o777)
    }

    #[test]
    fn closing_an_instance_releases_locks_even_with_inherited_handles() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let runtime = root.path().join("run");
        let state = root.path().join("state");
        let owner = Instance::acquire(&runtime, &state)?;
        let inherited = [owner.locks[0].try_clone()?, owner.locks[1].try_clone()?];
        assert!(Instance::acquire(&runtime, &state).is_err());
        drop(owner);
        let next = Instance::acquire(&runtime, &state)?;
        drop(inherited);
        assert!(Instance::acquire(&runtime, &state).is_err());
        drop(next);
        Ok(())
    }

    #[test]
    fn creates_private_directories_and_socket() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let runtime = root.path().join("run");
        let state = root.path().join("state");
        let instance = Instance::acquire(&runtime, &state)?;
        let _listener = instance.bind()?;
        assert_eq!(mode(&runtime)?, 0o700);
        assert_eq!(mode(&state)?, 0o700);
        assert_eq!(mode(&paths::socket_path(&runtime))?, 0o600);
        Ok(())
    }

    #[test]
    fn only_one_instance_may_use_either_directory() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let runtime = root.path().join("run");
        let state = root.path().join("state");
        let first = Instance::acquire(&runtime, &state)?;
        assert!(Instance::acquire(&runtime, &root.path().join("other")).is_err());
        assert!(Instance::acquire(&root.path().join("other-run"), &state).is_err());
        drop(first);
        Instance::acquire(&runtime, &state)?;
        Ok(())
    }

    #[test]
    fn replaces_a_stale_socket_but_no_other_file() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let runtime = root.path().join("run");
        let instance = Instance::acquire(&runtime, &root.path().join("state"))?;
        drop(instance.bind()?);
        drop(instance.bind()?);
        let socket = paths::socket_path(&runtime);
        std::fs::remove_file(&socket)?;
        std::fs::write(&socket, "keep")?;
        assert!(instance.bind().is_err());
        assert_eq!(std::fs::read_to_string(&socket)?, "keep");
        Ok(())
    }

    #[test]
    fn rejects_a_symlinked_directory() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let link = root.path().join("run");
        std::os::unix::fs::symlink(root.path(), &link)?;
        assert!(Instance::acquire(&link, &root.path().join("state")).is_err());
        Ok(())
    }
}
