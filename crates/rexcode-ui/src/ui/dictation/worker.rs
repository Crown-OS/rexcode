//! Local-only dictation: `arecord` into a private WAV, then `whisper-cli`.
//!
//! All blocking work happens on a background thread. The UI only sets flags and
//! takes coalesced events, so nothing here queues without bound.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MODEL_VARIABLE: &str = "REXCODE_WHISPER_MODEL";
const SAMPLE_RATE: u32 = 16_000;
const BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * 2;
const MAX_SECONDS: u64 = 60;
const MAX_PCM: usize = BYTES_PER_SECOND * MAX_SECONDS as usize;
const MAX_TEXT: usize = 64 * 1024;
const MAX_DIAGNOSTIC: usize = 4 * 1024;
const TICK: Duration = Duration::from_millis(20);
/// Capture continues this long after `finish`, so the last word is not clipped.
const TAIL: Duration = Duration::from_millis(200);
const DRAIN: Duration = Duration::from_millis(500);

pub(super) enum Event {
    Listening,
    Level(f32),
    Finalizing,
    Done(Result<String, String>),
}

/// Events not yet polled. Levels overwrite one another.
#[derive(Default)]
struct Pending {
    listening: bool,
    level: Option<f32>,
    finalizing: bool,
    done: Option<Result<String, String>>,
}

#[derive(Default)]
struct Shared {
    finish: AtomicBool,
    cancel: AtomicBool,
    pending: Mutex<Pending>,
}

impl Shared {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn check_cancelled(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err("Dictation was cancelled.".into())
        } else {
            Ok(())
        }
    }
}

struct Tools {
    recorder: PathBuf,
    whisper: PathBuf,
    model: PathBuf,
    startup: Duration,
    transcription: Duration,
}

pub(super) struct Session {
    shared: Arc<Shared>,
}

impl Session {
    pub(super) fn start() -> Result<Self, String> {
        let model = std::env::var_os(MODEL_VARIABLE)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                format!("Set {MODEL_VARIABLE} to a local Whisper model file to use dictation.")
            })?;
        Self::spawn(Tools {
            recorder: "arecord".into(),
            whisper: "whisper-cli".into(),
            model: model.into(),
            startup: Duration::from_secs(5),
            transcription: Duration::from_secs(180),
        })
    }

    fn spawn(tools: Tools) -> Result<Self, String> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("dictation".into())
            .spawn(move || {
                let result = run(&tools, &worker);
                let mut pending = worker.pending();
                pending.level = None;
                pending.done = Some(result);
            })
            .map_err(|error| format!("Could not start dictation: {error}"))?;
        Ok(Self { shared })
    }

    pub(super) fn finish(&self) {
        self.shared.finish.store(true, Ordering::Relaxed);
    }

    pub(super) fn poll(&self) -> Option<Event> {
        let mut pending = self.shared.pending();
        if std::mem::take(&mut pending.listening) {
            Some(Event::Listening)
        } else if let Some(level) = pending.level.take() {
            Some(Event::Level(level))
        } else if std::mem::take(&mut pending.finalizing) {
            Some(Event::Finalizing)
        } else {
            pending.done.take().map(Event::Done)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

/// Kills and reaps the child on every way out.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        // Both are harmless if the child has already been reaped.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn storage_error(error: io::Error) -> String {
    format!("Could not save the recording: {error}")
}

fn run(tools: &Tools, shared: &Shared) -> Result<String, String> {
    shared.check_cancelled()?;
    if !tools.model.is_file() {
        return Err(format!(
            "The Whisper model {} is not a file. Check {MODEL_VARIABLE}.",
            tools.model.display()
        ));
    }
    let scratch = tempfile::Builder::new()
        .prefix("rexcode-dictation-")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .map_err(storage_error)?;
    let wav = scratch.path().join("speech.wav");
    record(tools, shared, &wav)?;
    shared.check_cancelled()?;
    {
        let mut pending = shared.pending();
        pending.level = None;
        pending.finalizing = true;
    }
    transcribe(tools, shared, &wav)
}

fn launch(command: &mut Command, name: &str) -> Result<Process, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(Process(child)),
            // ETXTBSY: the program is momentarily open for writing.
            Err(error) if error.raw_os_error() == Some(26) && attempts < 50 => {
                attempts += 1;
                thread::sleep(TICK);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(format!(
                    "{name} was not found. Install it to use dictation."
                ));
            }
            Err(error) => return Err(format!("Could not run {name}: {error}")),
        }
    }
}

/// The last `limit` bytes of a pipe, and whether more than that arrived.
/// The pipe is always drained, so a chatty child never stalls.
fn collect(
    mut pipe: impl Read + Send + 'static,
    limit: usize,
    overflow: Arc<AtomicBool>,
) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => return kept,
                Ok(count) => kept.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return kept,
            }
            if kept.len() > limit {
                overflow.store(true, Ordering::Relaxed);
                kept.drain(..kept.len() - limit);
            }
        }
    })
}

/// Waits briefly for a collector. A pipe held open elsewhere is abandoned.
fn collected(handle: JoinHandle<Vec<u8>>) -> Option<Vec<u8>> {
    let deadline = Instant::now() + DRAIN;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(2));
    }
    handle.join().ok()
}

fn failure(what: &str, diagnostics: JoinHandle<Vec<u8>>) -> String {
    let bytes = collected(diagnostics).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    match text.lines().rev().find(|line| !line.trim().is_empty()) {
        Some(line) => {
            let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
            format!("{what}: {line}")
        }
        None => format!("{what}."),
    }
}

/// Forwards the pipe in chunks of whole samples through a bounded channel.
fn samples(mut pipe: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::sync_channel(8);
    thread::spawn(move || {
        let mut buffer = [0; 3200];
        let mut held = 0;
        loop {
            match pipe.read(&mut buffer[held..]) {
                Ok(0) => return,
                Ok(count) => {
                    let filled = held + count;
                    let whole = filled & !1;
                    if whole > 0 && sender.send(buffer[..whole].to_vec()).is_err() {
                        return;
                    }
                    held = filled - whole;
                    if held == 1 {
                        buffer[0] = buffer[whole];
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    });
    receiver
}

/// Loudness of a chunk from 0 to 1, boosted so ordinary speech is visible.
fn level(pcm: &[u8]) -> f32 {
    let (sum, count) = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .fold((0.0_f32, 0_u32), |(sum, n), pair| {
            let sample = f32::from(i16::from_le_bytes(*pair)) / 32768.0;
            (sum + sample * sample, n + 1)
        });
    if count == 0 {
        0.0
    } else {
        ((sum / count as f32).sqrt() * 4.0).min(1.0)
    }
}

fn wav_header(length: u32) -> [u8; 44] {
    let mut header = [0; 44];
    let fields: [(usize, &[u8]); 13] = [
        (0, b"RIFF"),
        (4, &(36 + length).to_le_bytes()),
        (8, b"WAVE"),
        (12, b"fmt "),
        (16, &16_u32.to_le_bytes()),
        (20, &1_u16.to_le_bytes()), // PCM
        (22, &1_u16.to_le_bytes()), // mono
        (24, &SAMPLE_RATE.to_le_bytes()),
        (28, &(BYTES_PER_SECOND as u32).to_le_bytes()),
        (32, &2_u16.to_le_bytes()),
        (34, &16_u16.to_le_bytes()),
        (36, b"data"),
        (40, &length.to_le_bytes()),
    ];
    for (at, bytes) in fields {
        header[at..at + bytes.len()].copy_from_slice(bytes);
    }
    header
}

fn record(tools: &Tools, shared: &Shared, path: &Path) -> Result<(), String> {
    let mut file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(storage_error)?;
    file.write_all(&wav_header(0)).map_err(storage_error)?;

    shared.check_cancelled()?;
    let mut command = Command::new(&tools.recorder);
    // `-d` is a backstop should this process die before it can stop the recorder.
    command.args([
        "-q", "-t", "raw", "-f", "S16_LE", "-c", "1", "-r", "16000", "-d", "61",
    ]);
    let mut recorder = launch(&mut command, "arecord")?;
    let (Some(output), Some(errors)) = (recorder.0.stdout.take(), recorder.0.stderr.take()) else {
        return Err("Could not read from arecord.".into());
    };
    let chunks = samples(output);
    let errors = collect(errors, MAX_DIAGNOSTIC, Arc::default());

    let started = Instant::now();
    let mut heard = None;
    let mut finishing = None;
    let mut length = 0;
    while length < MAX_PCM {
        shared.check_cancelled()?;
        if finishing.is_none() && shared.finish.load(Ordering::Relaxed) {
            finishing = Some(Instant::now() + TAIL);
        }
        let now = Instant::now();
        if finishing.is_some_and(|deadline| now >= deadline)
            || heard.is_some_and(|at| now - at >= Duration::from_secs(MAX_SECONDS))
        {
            break;
        }
        if heard.is_none() && now - started >= tools.startup {
            return Err("The microphone did not start in time. Check your input device.".into());
        }
        match chunks.recv_timeout(TICK) {
            Ok(chunk) => {
                let chunk = &chunk[..chunk.len().min(MAX_PCM - length)];
                file.write_all(chunk).map_err(storage_error)?;
                length += chunk.len();
                let mut pending = shared.pending();
                if heard.is_none() {
                    heard = Some(Instant::now());
                    pending.listening = true;
                }
                pending.level = Some(level(chunk));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if finishing.is_some() {
                    break;
                }
                drop(recorder);
                return Err(failure("The microphone stopped unexpectedly", errors));
            }
        }
    }
    if length == 0 {
        return Err("No audio was captured.".into());
    }
    file.seek(SeekFrom::Start(0)).map_err(storage_error)?;
    file.write_all(&wav_header(length as u32))
        .map_err(storage_error)
}

fn transcribe(tools: &Tools, shared: &Shared, wav: &Path) -> Result<String, String> {
    let mut command = Command::new(&tools.whisper);
    command
        .arg("-m")
        .arg(&tools.model)
        .arg("-f")
        .arg(wav)
        .args(["-nt", "-np"]);
    let mut whisper = launch(&mut command, "whisper-cli")?;
    let (Some(output), Some(errors)) = (whisper.0.stdout.take(), whisper.0.stderr.take()) else {
        return Err("Could not read from whisper-cli.".into());
    };
    let overflow = Arc::new(AtomicBool::new(false));
    let output = collect(output, MAX_TEXT, Arc::clone(&overflow));
    let errors = collect(errors, MAX_DIAGNOSTIC, Arc::default());

    let deadline = Instant::now() + tools.transcription;
    let status = loop {
        shared.check_cancelled()?;
        if overflow.load(Ordering::Relaxed) {
            return Err("The transcription was too long and was discarded.".into());
        }
        if let Some(status) = whisper
            .0
            .try_wait()
            .map_err(|error| format!("Could not wait for whisper-cli: {error}"))?
        {
            break status;
        }
        if Instant::now() >= deadline {
            return Err("Transcription took too long. Try a smaller model.".into());
        }
        thread::sleep(TICK);
    };
    if !status.success() {
        return Err(failure("whisper-cli could not transcribe", errors));
    }
    let bytes = collected(output).ok_or("Could not read the transcription.")?;
    if overflow.load(Ordering::Relaxed) {
        return Err("The transcription was too long and was discarded.".into());
    }
    let text = String::from_utf8_lossy(&bytes)
        .replace("[BLANK_AUDIO]", " ")
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        Err("No speech was heard.".into())
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    const SPEAKING: &str = "head -c 6400 /dev/zero; exec sleep 30";

    fn script(directory: &TempDir, name: &str, body: &str) -> io::Result<PathBuf> {
        let path = directory.path().join(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)
            .and_then(|mut file| write!(file, "#!/bin/sh\n{body}\n"))?;
        Ok(path)
    }

    fn fake(directory: &TempDir, recorder: &str, whisper: &str) -> anyhow::Result<Session> {
        let model = directory.path().join("model.bin");
        fs::write(&model, b"model")?;
        Session::spawn(Tools {
            recorder: script(directory, "arecord", recorder)?,
            whisper: script(directory, "whisper", whisper)?,
            model,
            startup: Duration::from_secs(2),
            transcription: Duration::from_secs(2),
        })
        .map_err(anyhow::Error::msg)
    }

    fn wait<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = ready() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(TICK);
        }
    }

    /// Polls to the end, finishing as soon as the session is listening.
    fn complete(session: &Session) -> Result<String, String> {
        wait(|| match session.poll() {
            Some(Event::Listening) => {
                session.finish();
                None
            }
            Some(Event::Done(result)) => Some(result),
            _ => None,
        })
    }

    #[test]
    fn records_then_transcribes() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let session = fake(
            &directory,
            SPEAKING,
            r#"test "$(wc -c < "$4")" -eq 6444 || exit 1; echo ' hello'; echo 'world '; echo noise >&2"#,
        )?;
        assert_eq!(complete(&session), Ok("hello world".into()));
        Ok(())
    }

    #[test]
    fn reports_tool_errors() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let session = fake(&directory, "echo 'device busy' >&2; exit 1", "exit 0")?;
        assert!(complete(&session).is_err_and(|e| e.ends_with("device busy")));

        let directory = tempfile::tempdir()?;
        let session = fake(&directory, SPEAKING, "echo 'bad model' >&2; exit 2")?;
        assert!(complete(&session).is_err_and(|e| e.ends_with("bad model")));
        Ok(())
    }

    #[test]
    fn bounds_the_output() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let session = fake(&directory, SPEAKING, "head -c 100000 /dev/zero")?;
        assert!(complete(&session).is_err_and(|e| e.contains("too long")));
        Ok(())
    }

    #[test]
    fn times_out_a_silent_recorder() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let session = fake(&directory, "exec sleep 30", "exit 0")?;
        assert!(complete(&session).is_err_and(|e| e.contains("in time")));
        Ok(())
    }

    #[test]
    fn dropping_kills_and_reaps_the_recorder() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let pid = directory.path().join("pid");
        let body = format!("echo $$ > '{}'; exec sleep 30", pid.display());
        let session = fake(&directory, &body, "exit 0")?;
        let process = wait(|| {
            let text = fs::read_to_string(&pid).ok()?;
            text.ends_with('\n')
                .then(|| format!("/proc/{}", text.trim()))
        });
        drop(session);
        wait(|| (!Path::new(&process).exists()).then_some(()));
        Ok(())
    }

    #[test]
    fn measures_levels_and_describes_the_wav() {
        assert_eq!(level(&[0; 64]), 0.0);
        assert_eq!(level(&i16::MIN.to_le_bytes()), 1.0);
        let header = wav_header(8);
        assert_eq!(&header[..4], b"RIFF");
        assert_eq!(header[4..8], 44_u32.to_le_bytes());
        assert_eq!(header[40..], 8_u32.to_le_bytes());
    }
}
