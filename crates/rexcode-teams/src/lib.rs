//! Team runs: an approved task graph, isolated writers, read-only critiques and
//! a checked fast-forward of a local branch. See the crate README.

mod agents;
mod git;
pub mod inbox;
mod plan;
mod process;
mod run;
mod state;
pub mod tracker_fetch;
pub mod workflow;
pub mod workflow_store;

pub use plan::{Plan, Schedule, Task};
pub use run::{Config, Team};
pub use state::{Finding, Integration, Review, RunStatus, Severity, State, TaskState, TaskStatus};
