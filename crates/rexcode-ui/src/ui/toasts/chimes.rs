//! Desktop sound theme events, played away from the interface thread.

use std::io;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

/// The most chimes waiting behind the one playing. Later ones are dropped.
pub const MAX_PENDING: usize = 2;
/// A player still running after this long is stopped.
const TIMEOUT: Duration = Duration::from_secs(5);
const PROGRAM: &str = "canberra-gtk-play";

/// Ordered by urgency: of several due at once, only the greatest is played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Chime {
    Done,
    Attention,
}

impl Chime {
    /// The name in the freedesktop sound naming specification.
    pub fn event_id(self) -> &'static str {
        match self {
            Self::Done => "complete",
            Self::Attention => "dialog-error",
        }
    }
}

type Sink = Box<dyn FnMut(Chime) + Send>;

/// Hands chimes to one worker thread without ever waiting for it.
pub struct Player {
    /// Held until the first chime, so that no thread starts before then.
    idle: Option<Sink>,
    queue: Option<SyncSender<(u64, Chime)>>,
    /// Chimes queued before the latest [`Player::silence`] are skipped.
    epoch: Arc<AtomicU64>,
}

impl Player {
    /// A player that calls `sink` on its worker thread.
    pub fn new(sink: impl FnMut(Chime) + Send + 'static) -> Self {
        Self {
            idle: Some(Box::new(sink)),
            queue: None,
            epoch: Arc::default(),
        }
    }

    /// Plays through the desktop's sound theme.
    pub fn system() -> Self {
        let mut reported = false;
        Self::new(move |chime| {
            if let Err(error) = run(chime)
                && !reported
            {
                reported = true;
                eprintln!("cannot play notification sounds with {PROGRAM}: {error}");
            }
        })
    }

    /// Returns whether the chime was queued.
    pub fn play(&mut self, chime: Chime) -> bool {
        if let Some(sink) = self.idle.take() {
            self.queue = start(sink, self.epoch.clone())
                .map_err(|error| eprintln!("cannot start the sound worker: {error}"))
                .ok();
        }
        let epoch = self.epoch.load(Ordering::Relaxed);
        self.queue
            .as_ref()
            .is_some_and(|queue| queue.try_send((epoch, chime)).is_ok())
    }

    /// Drops the chimes still waiting. One already playing finishes.
    pub fn silence(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }
}

/// The worker ends once the player is dropped.
fn start(mut sink: Sink, current: Arc<AtomicU64>) -> io::Result<SyncSender<(u64, Chime)>> {
    let (sender, receiver) = mpsc::sync_channel(MAX_PENDING);
    thread::Builder::new()
        .name("chimes".into())
        .spawn(move || {
            for (epoch, chime) in receiver {
                if epoch == current.load(Ordering::Relaxed) {
                    sink(chime);
                }
            }
        })?;
    Ok(sender)
}

fn run(chime: Chime) -> io::Result<()> {
    let mut child = Command::new(PROGRAM)
        .args(["--id", chime.event_id()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(status.to_string()))
            };
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
