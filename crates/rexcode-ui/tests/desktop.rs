//! Drives the real views without a window, through their semantic tree. The
//! daemon is a test double behind the same transport the desktop uses.

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

/// The messages a chat titled "Long history" starts with.
const LONG_HISTORY: u32 = 60;

/// Accepts every command. A message starts a turn that stays running.
struct Daemon {
    events: Mutex<std::collections::BTreeMap<ConversationId, Vec<EventEnvelope>>>,
    commands: mpsc::Sender<Command>,
}

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.events.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
                self.commands.send(envelope.command.clone())?;
                let mut added = Vec::new();
                match &envelope.command {
                    Command::CreateConversation { title } => {
                        added.push(Event::ConversationCreated {
                            title: title.clone(),
                        });
                        if title == "Long history" {
                            for number in 1..=LONG_HISTORY {
                                added.push(Event::MessageAppended {
                                    message_id: format!("{:032x}", 0x100 + number).parse()?,
                                    text: format!("history {number}."),
                                });
                            }
                        }
                    }
                    Command::SendMessage { message_id, text } => {
                        added.push(Event::CommandAccepted {
                            command_id: envelope.id,
                            command: envelope.command.clone(),
                        });
                        added.push(Event::MessageAppended {
                            message_id: *message_id,
                            text: text.clone(),
                        });
                        added.push(Event::AssistantDelta {
                            command_id: envelope.id,
                            message_id: "0000000000000000000000000000000a".parse()?,
                            text: "# Example reply\n\n```rust\nlet n = 3;\n```".into(),
                        });
                    }
                    _ => {}
                }
                for event in added {
                    let sequence = Sequence(events.len() as u64 + 1);
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence,
                        event,
                    });
                }
                Ok(Response::Submitted(Submission::Accepted(Receipt {
                    command_id: envelope.id,
                    sequence: Sequence(events.len() as u64),
                })))
            }
            Request::Subscribe {
                conversation,
                after,
                ..
            } => {
                let events = chats.entry(*conversation).or_default();
                let new = events.iter().filter(|e| e.sequence > *after);
                Ok(Response::Replay(Replay::Events(new.cloned().collect())))
            }
        }
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    frames: u8,
}

impl Desktop {
    fn start(
        connect: impl FnOnce() -> anyhow::Result<Controller> + 'static,
    ) -> anyhow::Result<Self> {
        let store = rexcode_ui::ui::Store::in_memory();
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(connect, store));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            frames: 0,
        };
        desktop.tick()?;
        Ok(desktop)
    }

    /// Fires the view's pending timer.
    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    /// Every named node in reading order.
    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 800.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    found.push((id, node.role, name.clone()));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn shows(&mut self, text: &str) -> bool {
        self.nodes().iter().any(|(_, _, name)| name.contains(text))
    }

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label)| *found == role && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.find(Role::Button, name)?;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn type_into(&mut self, field: &str, text: &str) -> anyhow::Result<()> {
        let id = self.find(Role::TextField, field)?;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn wait_for(&mut self, text: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(text) {
            ensure!(Instant::now() < deadline, "never showed {text}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

#[test]
fn creates_a_chat_sends_and_offers_interrupt() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (commands, sent) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::default(),
        commands,
    };
    let mut desktop = Desktop::start(move || Controller::new(daemon, index, None))?;
    assert!(desktop.shows("No run loaded"));

    desktop.click("Chats")?;
    assert!(desktop.shows("Select a chat"));
    desktop.type_into("New chat title", "Parser work")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    assert!(desktop.shows("Parser work"));
    assert!(matches!(
        sent.recv_timeout(Duration::from_secs(5))?,
        Command::CreateConversation { title } if title == "Parser work"
    ));

    assert!(desktop.click("Send").is_err(), "an empty draft cannot send");
    desktop.type_into("Message", "hello there")?;
    desktop.click("Send")?;
    desktop.wait_for("Assistant is working… 0s")?;
    assert!(desktop.shows("hello there"));
    assert!(desktop.shows("Example reply"));
    assert!(!desktop.shows("# Example reply"));
    assert!(desktop.shows("let n = 3;"));
    desktop.click("Find")?;
    desktop.type_into("Find", "HELLO")?;
    desktop.wait_for("1 of 1")?;
    desktop.click("Next match")?;
    desktop.click("Clear")?;
    desktop.type_into("Find", "missing word")?;
    desktop.wait_for("No results")?;
    desktop.click("Close find")?;
    assert!(matches!(
        sent.recv_timeout(Duration::from_secs(5))?,
        Command::SendMessage { text, .. } if text == "hello there"
    ));

    desktop.click("Interrupt")?;
    assert!(matches!(
        sent.recv_timeout(Duration::from_secs(5))?,
        Command::Interrupt { .. }
    ));
    Ok(())
}

#[test]
fn attaches_a_chat_sends_its_link_and_follows_it() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (commands, sent) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::default(),
        commands,
    };
    let mut desktop = Desktop::start(move || Controller::new(daemon, index, None))?;
    for title in ["First", "Second"] {
        desktop.type_into("New chat title", title)?;
        desktop.click("New chat")?;
        desktop.wait_for(&format!("Tab: {title}"))?;
        desktop.wait_for("No messages yet.")?;
        sent.recv_timeout(Duration::from_secs(5))?;
    }

    desktop.click("Attach chat")?;
    desktop.click("Attach First")?;
    assert!(desktop.shows("Sent after your message:"));
    desktop.click("Remove attached chat First")?;
    assert!(!desktop.shows("Sent after your message:"));
    desktop.click("Attach chat")?;
    desktop.click("Attach First")?;
    desktop.type_into("Message", "compare")?;
    desktop.click("Send")?;
    desktop.wait_for("Open chat First")?;
    assert!(matches!(
        sent.recv_timeout(Duration::from_secs(5))?,
        Command::SendMessage { text, .. }
            if text.starts_with("compare\n\nChats attached:\n- [First](rexcode-chat:")
    ));
    assert!(
        desktop
            .find(Role::Button, "Open attached chat First")
            .is_err()
    );

    desktop.click("Open chat First")?;
    desktop.wait_for("No messages yet.")?;
    Ok(())
}

#[test]
fn goes_back_and_forward_and_closes_chat_tabs() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (commands, _sent) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::default(),
        commands,
    };
    let mut desktop = Desktop::start(move || Controller::new(daemon, index, None))?;
    assert!(desktop.click("Back").is_err(), "nowhere to go back to");

    desktop.type_into("New chat title", "First")?;
    desktop.click("New chat")?;
    desktop.wait_for("Tab: First")?;
    desktop.click("Files")?;
    desktop.click("Back")?;
    desktop.find(Role::TextField, "Message")?;
    desktop.click("Back")?;
    assert!(desktop.shows("No run loaded"));
    desktop.click("Forward")?;
    desktop.find(Role::TextField, "Message")?;
    desktop.click("Forward")?;
    desktop.find(Role::TextField, "Filter files")?;
    assert!(desktop.click("Forward").is_err());

    desktop.click("Next tab")?;
    desktop.find(Role::TextField, "Message")?;
    desktop.click("Close tab: First")?;
    assert!(desktop.find(Role::Tab, "Tab: First").is_err());
    assert!(desktop.shows("Select a chat"));
    desktop.click("Back")?;
    desktop.find(Role::Tab, "Tab: First")?;
    Ok(())
}

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
    }
}

#[test]
fn a_failed_submission_offers_retry_and_discard() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let mut desktop = Desktop::start(move || Controller::new(Offline, index, None))?;
    desktop.click("Chats")?;
    desktop.type_into("New chat title", "Lost")?;
    desktop.click("New chat")?;
    desktop.wait_for("Not confirmed: daemon offline")?;
    desktop.click("Retry")?;
    desktop.wait_for("Not confirmed: daemon offline")?;
    desktop.click("Discard")?;
    assert!(desktop.click("Retry").is_err());
    Ok(())
}

#[test]
fn edits_and_saves_a_project_file() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("notes.txt");
    std::fs::write(project.path().join("other.txt"), "")?;
    std::fs::write(&file, "")?;
    let index = Index::new(directory.path().join("list.json"));
    let root = project.path().to_owned();
    let mut desktop =
        Desktop::start(move || Ok(Controller::new(Offline, index, None)?.with_project(root)))?;
    desktop.click("Files")?;
    desktop.wait_for("notes.txt")?;
    desktop.type_into("Filter files", "NOTE")?;
    assert!(!desktop.shows("other.txt"));
    desktop.click("notes.txt")?;
    desktop.wait_for("Ctrl+Enter saves")?;
    assert!(desktop.click("Save").is_err(), "nothing to save yet");
    desktop.type_into("File contents", "remember")?;
    desktop.click("Toggle File Tree")?;
    desktop.click("Toggle File Tree")?;
    assert!(desktop.shows("Unsaved changes"));
    desktop.click("Save")?;
    desktop.wait_for("Saved notes.txt")?;
    assert_eq!(std::fs::read_to_string(&file)?, "remember");
    Ok(())
}

#[test]
fn expands_and_collapses_a_folder_in_the_tree() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    std::fs::create_dir(project.path().join("src"))?;
    std::fs::create_dir(project.path().join("docs"))?;
    std::fs::write(project.path().join("src/inner.txt"), "")?;
    let index = Index::new(directory.path().join("list.json"));
    let root = project.path().to_owned();
    let mut desktop =
        Desktop::start(move || Ok(Controller::new(Offline, index, None)?.with_project(root)))?;
    desktop.click("Files")?;
    desktop.wait_for("src/")?;
    let sibling = desktop.find(Role::Button, "Expand docs")?;
    desktop.click("Expand src")?;
    desktop.wait_for("inner.txt")?;
    assert_eq!(desktop.find(Role::Button, "Expand docs")?, sibling);
    desktop.click("Collapse src")?;
    assert!(!desktop.shows("inner.txt"));
    Ok(())
}

#[test]
fn lists_git_changes_and_shows_a_diff() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    // The least that Git accepts as an empty repository.
    let git = project.path().join(".git");
    std::fs::create_dir_all(git.join("objects"))?;
    std::fs::create_dir_all(git.join("refs/heads"))?;
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(project.path().join("notes.txt"), "remember\n")?;
    let index = Index::new(directory.path().join("list.json"));
    let root = project.path().to_owned();
    let mut desktop =
        Desktop::start(move || Ok(Controller::new(Offline, index, None)?.with_project(root)))?;
    desktop.click("Files")?;
    desktop.click("Show Changes")?;
    desktop.wait_for("notes.txt · untracked")?;
    desktop.click("notes.txt · untracked")?;
    desktop.wait_for("+remember")?;

    std::fs::write(project.path().join("notes.txt"), "forget\n")?;
    desktop.click("Refresh changes")?;
    desktop.wait_for("+forget")?;

    desktop.click("Show Files")?;
    assert!(!desktop.shows("+forget"));
    Ok(())
}

#[test]
fn stages_and_unstages_a_file_only_after_confirmation() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let git = project.path().join(".git");
    std::fs::create_dir_all(git.join("objects"))?;
    std::fs::create_dir_all(git.join("refs/heads"))?;
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(project.path().join("notes.txt"), "remember\n")?;
    let repository = rexcode_git::Repository::open(project.path())?;
    let staged =
        || -> anyhow::Result<bool> { Ok(repository.entries()?.iter().any(|e| e.staged.is_some())) };

    let index = Index::new(directory.path().join("list.json"));
    let root = project.path().to_owned();
    let mut desktop =
        Desktop::start(move || Ok(Controller::new(Offline, index, None)?.with_project(root)))?;
    desktop.click("Files")?;
    desktop.click("Show Changes")?;
    desktop.wait_for("notes.txt · untracked")?;
    desktop.click("notes.txt · untracked")?;

    desktop.click("Stage File…")?;
    desktop.wait_for("Confirm Stage")?;
    desktop.click("Cancel")?;
    assert!(!desktop.shows("Confirm Stage"));
    assert!(!staged()?);

    desktop.click("Stage File…")?;
    desktop.wait_for("Confirm Stage")?;
    assert!(!staged()?);
    desktop.click("Confirm Stage")?;
    desktop.wait_for("Staged notes.txt.")?;
    assert!(staged()?);

    desktop.wait_for("notes.txt · staged added")?;
    desktop.click("notes.txt · staged added")?;
    desktop.click("Unstage File…")?;
    desktop.wait_for("Confirm Unstage")?;
    assert!(staged()?);
    desktop.click("Confirm Unstage")?;
    desktop.wait_for("Unstaged notes.txt.")?;
    assert!(!staged()?);
    Ok(())
}

#[test]
fn browses_branches_as_they_change() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let git = project.path().join(".git");
    std::fs::create_dir_all(git.join("objects"))?;
    std::fs::create_dir_all(git.join("refs/heads"))?;
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n")?;
    std::fs::write(
        git.join("config"),
        "[user]\nname = Test\nemail = test@example.invalid\n\
         [commit]\ngpgsign = false\n[core]\nhooksPath = /dev/null\n",
    )?;
    std::fs::write(project.path().join("notes.txt"), "remember\n")?;
    let repository = rexcode_git::Repository::open(project.path())?;
    repository.stage(&["notes.txt".into()], None)?;
    repository.commit("first", &repository.revision()?)?;

    let index = Index::new(directory.path().join("list.json"));
    let root = project.path().to_owned();
    let mut desktop =
        Desktop::start(move || Ok(Controller::new(Offline, index, None)?.with_project(root)))?;
    desktop.click("Files")?;
    desktop.click("Show Changes")?;
    desktop.click("Show Branches")?;
    desktop.wait_for("main · local · current")?;

    repository.create_branch("topic", "HEAD")?;
    desktop.wait_for("topic · local")?;
    desktop.click("topic · local")?;
    desktop.wait_for("Commit ")?;
    desktop.wait_for("No tracked changes.")?;
    std::fs::write(project.path().join("notes.txt"), "different\n")?;
    desktop.click("Refresh comparison")?;
    desktop.wait_for("Tracked changes against working tree")?;
    let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
    let mut text = view::TextCache::new(graphics::RecordingTextSystem);
    desktop.ui.set_viewport(Size::new(1200.0, 1000.0));
    for _ in 0..4 {
        desktop.ui.update(Duration::from_millis(16));
        desktop.ui.layout(&mut layout, &mut text);
        let _ = desktop.ui.take_frame();
        text.finish_frame();
    }
    desktop.wait_for("-remember")?;

    desktop.click("Hide Branches")?;
    assert!(!desktop.shows("topic · local"));
    Ok(())
}

#[test]
fn switches_theme_and_reports_a_failed_start() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(|| bail!("no runtime directory"))?;
    assert!(desktop.shows("Rexcode could not start: no runtime directory"));
    desktop.click("Appearance")?;
    desktop.click("Dark")?;
    desktop.click("Light")?;
    Ok(())
}

#[test]
fn draft_transfer_preserves_the_destination_through_semantic_actions() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (commands, sent) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::default(),
        commands,
    };
    let mut desktop = Desktop::start(move || Controller::new(daemon, index, None))?;
    desktop.type_into("New chat title", "Transfer")?;
    desktop.click("New chat")?;
    desktop.wait_for("No messages yet.")?;
    sent.recv_timeout(Duration::from_secs(5))?;
    assert!(desktop.click("Move draft").is_err());
    desktop.type_into("Message", "Second")?;
    desktop.click("Move draft")?;
    desktop.type_into("Message", "First")?;
    desktop.click("Insert draft")?;
    let field = desktop.find(Role::TextField, "Message")?;
    desktop.ui.perform(field, &UiAction::Focus)?;
    desktop.ui.perform(
        field,
        &UiAction::PressKey {
            keybind: "Enter".parse().map_err(|e| anyhow!("{e:?}"))?,
        },
    )?;
    assert!(matches!(sent.recv_timeout(Duration::from_secs(5))?,
        Command::SendMessage { text, .. } if text == "First\n\nSecond"));
    Ok(())
}

impl Desktop {
    fn focus(&mut self, role: Role, name: &str) -> anyhow::Result<()> {
        let id = self.find(role, name)?;
        self.ui.perform(id, &UiAction::Focus)?;
        Ok(())
    }

    fn focused(&mut self, role: Role, name: &str) -> anyhow::Result<bool> {
        let id = self.find(role, name)?;
        Ok(self.ui.focused_semantic_id() == Some(id))
    }

    /// Presses `key` wherever the keyboard is.
    fn press(&mut self, key: &str) -> anyhow::Result<()> {
        let id = self.find(Role::TextField, "New chat title")?;
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.ui.perform(id, &UiAction::PressKey { keybind })?;
        Ok(())
    }

    fn new_chat(&mut self, title: &str) -> anyhow::Result<()> {
        self.type_into("New chat title", title)?;
        self.click("New chat")?;
        self.wait_for("No messages yet.")
    }
}

/// A connected desktop, and the commands its daemon receives.
fn connected() -> anyhow::Result<(Desktop, mpsc::Receiver<Command>, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (commands, sent) = mpsc::channel();
    let daemon = Daemon {
        events: Mutex::default(),
        commands,
    };
    let desktop = Desktop::start(move || Controller::new(daemon, index, None))?;
    Ok((desktop, sent, directory))
}

#[test]
fn going_to_a_chat_focuses_its_composer() -> anyhow::Result<()> {
    let (mut desktop, _sent, _directory) = connected()?;
    desktop.new_chat("First")?;
    assert!(desktop.focused(Role::TextField, "Message")?);

    desktop.click("Files")?;
    desktop.click("Back")?;
    assert!(desktop.focused(Role::TextField, "Message")?);

    desktop.new_chat("Second")?;
    assert!(desktop.focused(Role::TextField, "Message")?);

    desktop.press("Ctrl+K")?;
    // Search for the chat even when its row is outside the mounted list.
    desktop.type_into("Search chats and screens", "First")?;
    desktop.click("Open chat First")?;
    assert!(desktop.focused(Role::TextField, "Message")?);
    Ok(())
}

#[test]
fn ctrl_l_and_blank_room_focus_the_composer_but_its_buttons_do_not() -> anyhow::Result<()> {
    let (mut desktop, _sent, _directory) = connected()?;
    desktop.new_chat("Keys")?;
    assert!(desktop.shows("Ctrl+L to focus"));

    desktop.focus(Role::TextField, "New chat title")?;
    assert!(!desktop.focused(Role::TextField, "Message")?);
    desktop.press("Ctrl+L")?;
    assert!(desktop.focused(Role::TextField, "Message")?);

    desktop.focus(Role::TextField, "New chat title")?;
    let composer = desktop.find(Role::Group, "Composer")?;
    desktop.ui.perform(composer, &UiAction::Click)?;
    assert!(desktop.focused(Role::TextField, "Message")?);

    desktop.type_into("Message", "moved")?;
    desktop.click("Move draft")?;
    assert!(!desktop.focused(Role::TextField, "Message")?);
    Ok(())
}

#[test]
fn streamed_text_leaves_the_keyboard_where_it_is() -> anyhow::Result<()> {
    let (mut desktop, _sent, _directory) = connected()?;
    desktop.new_chat("Stream")?;
    desktop.type_into("Message", "hello")?;
    desktop.click("Send")?;
    desktop.click("Find")?;
    assert!(desktop.focused(Role::TextField, "Find")?);
    desktop.wait_for("Example reply")?;
    assert!(desktop.focused(Role::TextField, "Find")?);

    desktop.press("Ctrl+L")?;
    assert!(desktop.focused(Role::TextField, "Message")?);
    desktop.find(Role::TextField, "Find")?;
    Ok(())
}

#[test]
fn shift_enter_breaks_the_line_and_enter_sends() -> anyhow::Result<()> {
    let (mut desktop, sent, _directory) = connected()?;
    desktop.new_chat("Lines")?;
    sent.recv_timeout(Duration::from_secs(5))?;
    desktop.type_into("Message", "one")?;
    desktop.press("Shift+Enter")?;
    assert!(sent.try_recv().is_err(), "Shift+Enter must not send");
    desktop.type_into("Message", "two")?;
    desktop.press("Enter")?;
    assert!(matches!(sent.recv_timeout(Duration::from_secs(5))?,
        Command::SendMessage { text, .. } if text == "one\ntwo"));
    Ok(())
}

/// Lays out frames, which mounts virtualized rows and reveals the focused one.
struct Frames {
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
}

impl Frames {
    fn run(&mut self, desktop: &mut Desktop) {
        desktop.nodes();
        for _ in 0..8 {
            desktop.ui.update(Duration::from_millis(16));
            desktop.ui.layout(&mut self.layout, &mut self.text);
            let _ = desktop.ui.take_frame();
            self.text.finish_frame();
        }
    }
}

/// Every name in the focused message, checking that it is wholly between the
/// transcript's header and the composer.
fn focused_message(desktop: &mut Desktop) -> anyhow::Result<Vec<String>> {
    let header = desktop.find(Role::Button, "Find")?;
    let composer = desktop.find(Role::Group, "Composer")?;
    let focused = desktop
        .ui
        .focused_semantic_id()
        .context("nothing focused")?;
    let tree = desktop.ui.semantic_tree();
    let row = tree.get(focused).context("focused node")?;
    let top = tree.get(header).context("header")?.bounds.max_y();
    let bottom = tree.get(composer).context("composer")?.bounds.min_y();
    ensure!(
        row.bounds.min_y() >= top - 1.0 && row.bounds.max_y() <= bottom + 1.0,
        "{:?} at {:?} is outside {top}..{bottom}",
        row.name,
        row.bounds
    );
    let mut names = Vec::new();
    let mut unvisited = vec![focused];
    while let Some(id) = unvisited.pop() {
        if let Some(node) = tree.get(id) {
            names.extend(node.name.clone());
            unvisited.extend(node.children.iter().copied());
        }
    }
    Ok(names)
}

#[test]
fn tabbing_walks_long_virtualized_history_in_order_and_in_view() -> anyhow::Result<()> {
    let (mut desktop, _sent, _directory) = connected()?;
    let mut frames = Frames {
        layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
        text: view::TextCache::new(graphics::RecordingTextSystem),
    };
    desktop.type_into("New chat title", "Long history")?;
    desktop.click("New chat")?;
    let newest = format!("history {LONG_HISTORY}.");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        frames.run(&mut desktop);
        if desktop.shows(&newest) {
            break;
        }
        ensure!(Instant::now() < deadline, "never showed the history");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    assert!(!desktop.shows("history 1."), "old rows are not mounted");

    let last_row = desktop
        .nodes()
        .into_iter()
        .rfind(|(_, role, name)| *role == Role::Group && name == "Your message")
        .context("no message row")?
        .0;
    desktop.ui.perform(last_row, &UiAction::Focus)?;
    frames.run(&mut desktop);
    assert!(
        focused_message(&mut desktop)
            .context("focus on initial row")?
            .contains(&newest)
    );

    let up = (LONG_HISTORY - 30..LONG_HISTORY).rev();
    let down = LONG_HISTORY - 29..=LONG_HISTORY;
    for (key, number) in up
        .map(|number| ("Shift+Tab", number))
        .chain(down.map(|number| ("Tab", number)))
    {
        desktop.press(key)?;
        frames.run(&mut desktop);
        let control = focused_message(&mut desktop)
            .with_context(|| format!("{key} to Reply before {number}"))?;
        ensure!(
            control.iter().any(|s| s == "Reply")
                && !control.iter().any(|s| s.starts_with("history ")),
            "expected Reply, got {control:?}"
        );
        desktop.press(key)?;
        frames.run(&mut desktop);
        let names = focused_message(&mut desktop).with_context(|| format!("{key} to {number}"))?;
        assert!(
            names.contains(&format!("history {number}.")),
            "{key} should reach message {number}, not {names:?}"
        );
    }
    Ok(())
}

#[test]
fn all_duplicate_chat_titles_can_be_attached() -> anyhow::Result<()> {
    let (mut desktop, sent, _directory) = connected()?;
    for title in std::iter::repeat_n("Same", 9).chain(["Destination"]) {
        desktop.new_chat(title)?;
        sent.recv_timeout(Duration::from_secs(5))?;
        desktop.tick()?;
    }
    desktop.wait_for("Tab: Destination")?;
    desktop.click("Attach chat")?;
    let matches = |desktop: &mut Desktop| {
        desktop
            .nodes()
            .into_iter()
            .map(|(_, _, name)| name)
            .filter(|name| name.starts_with("Attach Same · "))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let first = matches(&mut desktop);
    assert_eq!(first.len(), 8);
    desktop.click("More chats")?;
    let second = matches(&mut desktop);
    assert_eq!(second.len(), 1);
    assert!(first.is_disjoint(&second));
    desktop.click(second.first().context("last chat")?)?;
    desktop.wait_for("Remove attached chat Same")?;
    Ok(())
}
