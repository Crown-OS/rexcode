//! Team runs: an approved task graph, isolated writers, read-only critiques and
//! a checked fast-forward of a local branch. See the crate README.

mod agents;
mod git;
mod plan;
mod process;
mod run;
mod state;

pub use plan::{Plan, Schedule, Task};
pub use run::{Config, Team};
pub use state::{Finding, Integration, Review, RunStatus, Severity, State, TaskState, TaskStatus};
