//! Runs blocking daemon requests away from the UI thread.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use anyhow::Context;
use rexcode_cli::{Client, request};
use rexcode_protocol::{ConversationId, Request, Response, Sequence};

pub trait Transport: Send + 'static {
    fn send(&self, request: &Request) -> anyhow::Result<Response>;
}

impl Transport for Client {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        Client::send(self, request)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Submit {
        conversation: ConversationId,
        request: Request,
    },
    Poll {
        conversation: ConversationId,
        after: Sequence,
    },
}

/// The answer to one [`Job`]. `Err` means no response was received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Submitted {
        conversation: ConversationId,
        result: Result<Response, String>,
    },
    Polled {
        conversation: ConversationId,
        result: Result<Response, String>,
    },
}

/// One thread that handles jobs in order. It stops once the handle is dropped
/// and any request already in progress has returned.
pub struct Worker {
    jobs: Sender<Job>,
    updates: Receiver<Update>,
}

impl Worker {
    pub fn start(transport: impl Transport) -> anyhow::Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        thread::Builder::new()
            .name("daemon-client".into())
            .spawn(move || {
                for job in queue {
                    if sender.send(perform(&transport, job)).is_err() {
                        break;
                    }
                }
            })
            .context("cannot start the daemon client thread")?;
        Ok(Self { jobs, updates })
    }

    pub fn dispatch(&self, job: Job) -> anyhow::Result<()> {
        self.jobs.send(job).ok().context("daemon client stopped")
    }

    /// Returns a finished update, if any, without blocking.
    pub fn try_update(&self) -> Option<Update> {
        self.updates.try_recv().ok()
    }
}

fn perform(transport: &impl Transport, job: Job) -> Update {
    let send = |request: &Request| {
        transport
            .send(request)
            .map_err(|error| format!("{error:#}"))
    };
    match job {
        Job::Submit {
            conversation,
            request,
        } => Update::Submitted {
            conversation,
            result: send(&request),
        },
        Job::Poll {
            conversation,
            after,
        } => Update::Polled {
            conversation,
            result: send(&request::replay(conversation, after)),
        },
    }
}
