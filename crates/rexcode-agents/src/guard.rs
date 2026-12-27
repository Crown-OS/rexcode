use crate::AgentError;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::process::{Child, ExitStatus};
/// Kills the process group and reaps the child on every exit path.
///
/// The group is only signalled while the child is unreaped, because until then
/// its process ID, which names the group, cannot be reused.
pub(crate) struct ChildGuard {
    pub(crate) child: Child,
    group: Pid,
    reaped: bool,
}

impl ChildGuard {
    pub(crate) fn new(child: Child) -> Self {
        let group = Pid::from_child(&child);
        Self {
            child,
            group,
            reaped: false,
        }
    }

    /// Checks for exit without reaping.
    pub(crate) fn has_exited(&self) -> Result<bool, AgentError> {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(self.group), options)
            .map(|status| status.is_some())
            .map_err(|error| AgentError::Failed(format!("could not wait: {error}")))
    }

    pub(crate) fn kill_group(&self) {
        // Fails harmlessly when nothing in the group is still running.
        let _ = kill_process_group(self.group, Signal::KILL);
    }

    pub(crate) fn reap(&mut self) -> std::io::Result<ExitStatus> {
        self.kill_group();
        // Covers a child that has left its group. Fails harmlessly otherwise.
        let _ = self.child.kill();
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            // A destructor has no way to report a failed wait.
            let _ = self.reap();
        }
    }
}
