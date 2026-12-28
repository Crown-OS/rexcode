//! The sidebar chat filter and archive, driven through the semantic tree of the
//! real views.

use std::collections::BTreeMap;
use std::num::NonZeroU128;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

/// Records created chats, each with its own history.
#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<BTreeMap<ConversationId, Vec<EventEnvelope>>>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut chats = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                let events = chats.entry(envelope.conversation).or_default();
                if let Command::CreateConversation { title } = &envelope.command {
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence: Sequence(events.len() as u64 + 1),
                        event: Event::ConversationCreated {
                            title: title.clone(),
                        },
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
                let new = chats
                    .get(conversation)
                    .into_iter()
                    .flatten()
                    .filter(|e| e.sequence > *after);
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
    fn start(index: Index) -> anyhow::Result<Self> {
        Self::connect(Daemon::default(), index)
    }

    fn connect(daemon: Daemon, index: Index) -> anyhow::Result<Self> {
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Controller::new(daemon, index, None),
            rexcode_ui::ui::Store::in_memory(),
        ));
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

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn lay_out(&mut self, size: Size) {
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        self.ui.set_viewport(size);
        let start = Instant::now();
        // Measured sizes reach the views on the following update.
        for _ in 0..4 {
            self.ui.update(start.elapsed());
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
        }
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
        self.nodes()
            .iter()
            .any(|(_, _, name)| name.trim_end() == text)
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

    fn create(&mut self, title: &str) -> anyhow::Result<()> {
        self.type_into("New chat title", title)?;
        self.click("New chat")?;
        // Loaded, with its title in both the heading and the sidebar.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(self.shows("No messages yet.") && self.shows(title)) {
            ensure!(Instant::now() < deadline, "never created {title}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

#[test]
fn filters_by_title_and_clears() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    desktop.create("Parser work")?;
    desktop.create("Release notes")?;
    // The Dashboard heading does not repeat a chat title.
    desktop.click("Dashboard")?;
    assert!(desktop.click("Clear search").is_err());

    desktop.type_into("Filter chats", "PARS")?;
    assert!(desktop.shows("Parser work"));
    assert!(!desktop.shows("Release notes"));
    assert!(!desktop.shows("No matching chats"));

    desktop.type_into("Filter chats", "zzz")?;
    assert!(!desktop.shows("Parser work"));
    assert!(desktop.shows("No matching chats"));

    desktop.click("Clear search")?;
    assert!(desktop.shows("Parser work"));
    assert!(desktop.shows("Release notes"));
    assert!(!desktop.shows("No matching chats"));
    Ok(())
}

#[test]
fn hiding_the_selected_chat_keeps_it_selected() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    desktop.create("Parser work")?;
    desktop.create("Release notes")?;
    desktop.type_into("Message", "unsent words")?;

    desktop.type_into("Filter chats", "parser")?;
    // Still the heading of the open chat, and its draft can still be sent.
    assert!(desktop.shows("Release notes"));
    desktop.find(Role::Button, "Send")?;
    desktop.click("Move draft")?;
    desktop.find(Role::Button, "Insert draft")?;
    desktop.click("Dashboard")?;
    assert!(!desktop.shows("Release notes"));
    Ok(())
}

#[test]
fn archiving_hides_a_chat_and_restoring_keeps_its_draft() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    desktop.create("Parser work")?;
    desktop.create("Release notes")?;
    desktop.type_into("Message", "unsent words")?;

    desktop.click("Archive Release notes")?;
    // Still open and sendable, only gone from the list.
    desktop.find(Role::Button, "Send")?;
    desktop.click("Dashboard")?;
    assert!(desktop.shows("Parser work"));
    assert!(!desktop.shows("Release notes"));

    desktop.click("Show archived")?;
    assert!(desktop.shows("Release notes"));
    assert!(!desktop.shows("Parser work"));
    desktop.click("Restore Release notes")?;
    assert!(desktop.shows("Nothing archived"));

    desktop.click("Show active")?;
    assert!(desktop.shows("Parser work"));
    desktop.find(Role::Button, "Archive Release notes")?;
    // Sending is possible only if the draft survived.
    desktop.click("Chats")?;
    desktop.click("Move draft")?;
    desktop.find(Role::Button, "Insert draft")?;
    Ok(())
}

#[test]
fn the_archive_survives_a_restart() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let daemon = Daemon::default();
    let mut desktop = Desktop::connect(daemon.clone(), index.clone())?;
    desktop.create("Parser work")?;
    desktop.create("Release notes")?;
    desktop.click("Archive Release notes")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while index.load_archived()?.is_empty() {
        ensure!(Instant::now() < deadline, "the archive was never written");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(desktop);
    // Nothing is removed from the chat list.
    assert_eq!(index.load()?.len(), 2);

    let mut desktop = Desktop::connect(daemon, index)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !desktop.shows("Parser work") {
        ensure!(Instant::now() < deadline, "the chats never loaded");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    assert!(!desktop.shows("Release notes"));
    desktop.click("Show archived")?;
    // Each chat loads by its own request, so this one may still be on the way.
    while !desktop.shows("Release notes") {
        ensure!(Instant::now() < deadline, "the archived chat never loaded");
        std::thread::sleep(Duration::from_millis(5));
        desktop.tick()?;
    }
    Ok(())
}

#[test]
fn archive_changes_from_two_windows_are_merged() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("list.json");
    let (first, second) = (Index::new(&path), Index::new(&path));
    let a = ConversationId::new(NonZeroU128::MIN);
    let b = ConversationId::new(NonZeroU128::MAX);
    first.set_archived(a, true)?;
    second.set_archived(b, true)?;
    assert_eq!(first.load_archived()?, vec![a, b]);
    first.set_archived(a, false)?;
    assert_eq!(second.load_archived()?, vec![b]);
    Ok(())
}

#[test]
fn a_failed_write_is_undone_and_reported() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    // A directory in the way makes the archive unreadable and unwritable.
    std::fs::create_dir(directory.path().join("list.archive"))?;
    let mut controller = Controller::new(Daemon::default(), index, None)?;
    assert!(controller.error().is_some());
    controller.create("Parser work");
    let id = controller.model().selected().context("no chat")?;
    controller.set_archived(id, true);
    assert!(controller.archived().contains(&id));
    assert!(!controller.flush_archive());
    assert!(controller.archived().is_empty());
    assert!(controller.error().is_some());
    Ok(())
}

#[test]
fn a_long_list_shows_more_and_less() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    for n in 1..=7 {
        desktop.create(&format!("Chat {n}"))?;
    }
    // The Dashboard heading does not repeat a chat title.
    desktop.click("Dashboard")?;
    // The list mounts only the rows that fit, so it needs a real height.
    desktop.lay_out(Size::new(1200.0, 2000.0));
    assert!(desktop.shows("Chat 3"));
    assert!(!desktop.shows("Chat 2"));

    desktop.click("Show 2 more")?;
    assert!(desktop.shows("Chat 1"));
    desktop.click("Show less")?;
    assert!(!desktop.shows("Chat 1"));

    // A search reaches past the cut.
    desktop.type_into("Filter chats", "chat 1")?;
    assert!(desktop.shows("Chat 1"));
    Ok(())
}

/// Presses a window shortcut. The Dashboard button is only where it is sent from.
fn press(desktop: &mut Desktop, keys: &str) -> anyhow::Result<()> {
    let id = desktop.find(Role::Button, "Dashboard")?;
    let keybind = keys.parse().map_err(|error| anyhow!("{error:?}"))?;
    desktop.ui.perform(id, &UiAction::PressKey { keybind })?;
    Ok(())
}

/// The title of the open chat, from its tab.
fn open_chat(desktop: &mut Desktop) -> Option<String> {
    let tabs = desktop.nodes();
    let tree = desktop.ui.semantic_tree();
    tabs.into_iter()
        .filter(|(_, role, _)| *role == Role::Tab)
        .find(|(id, _, _)| {
            tree.get(*id)
                .and_then(|node| node.value.as_deref())
                .is_some_and(|value| value.contains("selected"))
        })
        .map(|(_, _, name)| name.replacen("Tab: ", "", 1))
}

#[test]
fn ctrl_digits_open_chats_in_the_listed_order() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    for n in 1..=7 {
        desktop.create(&format!("Chat {n}"))?;
    }
    // The list mounts only the rows that fit, and the fold button is clicked.
    desktop.lay_out(Size::new(1200.0, 2000.0));
    // Newest first: the third listed is Chat 5.
    press(&mut desktop, "Ctrl+3")?;
    assert_eq!(open_chat(&mut desktop).as_deref(), Some("Chat 5"));

    // Chats 2 and 1 are folded away, so there is no sixth jump.
    press(&mut desktop, "Ctrl+6")?;
    assert_eq!(open_chat(&mut desktop).as_deref(), Some("Chat 5"));
    desktop.click("Show 2 more")?;
    press(&mut desktop, "Ctrl+6")?;
    assert_eq!(open_chat(&mut desktop).as_deref(), Some("Chat 2"));

    desktop.type_into("Filter chats", "chat 1")?;
    press(&mut desktop, "Ctrl+1")?;
    assert_eq!(open_chat(&mut desktop).as_deref(), Some("Chat 1"));
    Ok(())
}

#[test]
fn a_new_chat_clears_the_filter() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::start(Index::new(directory.path().join("list.json")))?;
    desktop.create("Parser work")?;
    desktop.type_into("Filter chats", "zzz")?;
    desktop.create("Release notes")?;
    desktop.click("Dashboard")?;
    assert!(desktop.shows("Parser work"));
    assert!(desktop.shows("Release notes"));
    assert!(desktop.click("Clear search").is_err());
    Ok(())
}
