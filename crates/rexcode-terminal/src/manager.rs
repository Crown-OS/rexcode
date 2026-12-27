//! The set of sessions owned by one process.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Context, ensure};

use crate::protocol::{SessionInfo, SpawnSpec};
use crate::session::Session;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Includes finished sessions that have not been removed.
    pub max_sessions: usize,
    /// Output retained per session.
    pub replay_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_sessions: 32,
            replay_bytes: 4 << 20,
        }
    }
}

/// `None` once shut down.
type Sessions = Option<BTreeMap<String, Arc<Session>>>;

pub struct Manager {
    limits: Limits,
    sessions: Mutex<Sessions>,
}

impl Default for Manager {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Manager {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            sessions: Mutex::new(Some(BTreeMap::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn spawn(&self, spec: SpawnSpec) -> anyhow::Result<Arc<Session>> {
        let mut guard = self.lock();
        let sessions = guard.as_mut().context("shutting down")?;
        ensure!(
            sessions.len() < self.limits.max_sessions,
            "session limit reached; remove a session first"
        );
        // Random IDs keep a client from reattaching to a restarted server's
        // unrelated session.
        let mut random = [0; 8];
        getrandom::fill(&mut random)
            .map_err(|error| anyhow::anyhow!("cannot generate a session ID: {error}"))?;
        let id = format!("{:016x}", u64::from_ne_bytes(random));
        let session = Arc::new(Session::spawn(id.clone(), spec, self.limits.replay_bytes)?);
        sessions.insert(id, Arc::clone(&session));
        Ok(session)
    }

    pub fn session(&self, id: &str) -> anyhow::Result<Arc<Session>> {
        self.lock()
            .as_ref()
            .and_then(|sessions| sessions.get(id))
            .cloned()
            .with_context(|| format!("no session {id}"))
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        self.lock()
            .iter()
            .flat_map(BTreeMap::values)
            .map(|session| session.info())
            .collect()
    }

    /// Terminates and forgets a session. It is kept if termination fails.
    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        let session = self.session(id)?;
        session.terminate()?;
        session.detach();
        if let Some(sessions) = self.lock().as_mut() {
            sessions.remove(id);
        }
        Ok(())
    }

    /// Terminates every session and refuses new ones.
    pub fn shutdown(&self) {
        let sessions = self.lock().take();
        for session in sessions.iter().flat_map(BTreeMap::values) {
            if let Err(error) = session.terminate() {
                eprintln!("rexcode-terminal: session {}: {error:#}", session.id());
            }
            session.detach();
        }
    }
}
