//! The per-user daemon: one engine behind a same-user Unix socket.

pub mod instance;
pub mod options;
pub mod server;

use std::path::Path;

use anyhow::Context;
use rexcode_engine::Engine;

pub use instance::Instance;
pub use options::Provider;
pub use server::{Limits, serve};

const JOURNAL_NAME: &str = "journal.sqlite3";

/// Claims the directories, opens the engine and serves until the process ends.
pub fn run(provider: Provider, runtime_dir: &Path, state_dir: &Path) -> anyhow::Result<()> {
    let instance = Instance::acquire(runtime_dir, state_dir)?;
    let mut engine = Engine::open(state_dir.join(JOURNAL_NAME), provider.name())
        .context("cannot open the engine")?;
    let listener = instance.bind()?;
    serve(listener, Limits::default(), move |request| {
        engine.handle(request)
    })
}
