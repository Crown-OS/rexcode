//! Expanding and restoring the docked terminal panel, and fitting it into a
//! narrow window. Nothing here reaches a terminal server.

use std::path::Path;
use std::sync::{Mutex, mpsc};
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

const HANDLE: &str = "Resize terminal panel";
const EXPAND: &str = "Expand terminal panel";
const RESTORE: &str = "Restore terminal panel";

/// Accepts every command and creates the chats asked for.
#[derive(Default)]
struct Daemon(Mutex<Vec<EventEnvelope>>);

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let mut events = self.0.lock().map_err(|_| anyhow!("poisoned"))?;
        match request {
            Request::Submit(envelope) => {
                if let Command::CreateConversation { title } = &envelope.command {
                    let sequence = Sequence(events.len() as u64 + 1);
                    events.push(EventEnvelope {
                        version: PROTOCOL_VERSION,
                        conversation: envelope.conversation,
                        sequence,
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
            Request::Subscribe { after, .. } => {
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
    width: f32,
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
}

impl Desktop {
    fn launch(directory: &Path, width: f32) -> anyhow::Result<Self> {
        let index = Index::new(directory.join("list.json"));
        Self::mount(
            Ui::new(rexcode_ui::ui::root_with_preferences(
                move || Controller::new(Daemon::default(), index, None),
                rexcode_ui::ui::Store::at(directory.join("appearance.json")),
            )),
            width,
        )
    }

    fn workspace(directory: &Path, width: f32) -> anyhow::Result<Self> {
        let index = Index::new(directory.join("list.json"));
        Self::mount(
            Ui::new(rexcode_ui::ui::workspace_with_preferences(
                move || Controller::new(Daemon::default(), index, None),
                rexcode_ui::ui::Store::at(directory.join("appearance.json")),
            )),
            width,
        )
    }

    fn mount(mut ui: Ui, width: f32) -> anyhow::Result<Self> {
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            width,
            layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            text: view::TextCache::new(graphics::RecordingTextSystem),
        };
        desktop.tick()?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String, String)> {
        // Fit uses measured sizes published on the next frame.
        self.ui.set_viewport(Size::new(self.width, 900.0));
        for _ in 0..5 {
            self.ui.update(Duration::from_millis(16));
            self.ui.layout(&mut self.layout, &mut self.text);
            let _ = self.ui.take_frame();
            self.text.finish_frame();
        }
        let tree = self.ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if let Some(name) = &node.name {
                    let value = node.value.clone().unwrap_or_default();
                    found.push((id, node.role, name.clone(), value));
                }
                stack.extend(node.children.iter().copied());
            }
        }
        found
    }

    fn find(&mut self, role: Role, name: &str) -> Option<(SemanticId, String)> {
        self.nodes()
            .into_iter()
            .find(|(_, found, label, _)| *found == role && label == name)
            .map(|(id, _, _, value)| (id, value))
    }

    fn has(&mut self, role: Role, name: &str) -> bool {
        self.find(role, name).is_some()
    }

    fn panel_width(&mut self) -> Option<String> {
        self.find(Role::Separator, HANDLE).map(|(_, value)| value)
    }

    fn act(&mut self, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
        let (id, _) = self
            .find(role, name)
            .with_context(|| format!("no {name}"))?;
        self.ui.perform(id, action)?;
        Ok(())
    }

    fn shortcut(&mut self, key: &str) -> anyhow::Result<()> {
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.act(Role::TextField, "Message", &UiAction::PressKey { keybind })
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        self.act(Role::Button, name, &UiAction::Click)
    }

    /// Creates a chat and waits for its composer.
    fn new_chat(&mut self) -> anyhow::Result<()> {
        self.act(
            Role::TextField,
            "New chat title",
            &UiAction::TypeText {
                text: "Counting".into(),
            },
        )?;
        self.click("New chat")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.has(Role::TextField, "Message") {
            ensure!(Instant::now() < deadline, "the chat never appeared");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

#[test]
fn expanding_hides_the_chats_and_restoring_returns_them_as_they_were() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::launch(directory.path(), 1400.0)?;
    desktop.new_chat()?;
    desktop.act(
        Role::TextField,
        "Message",
        &UiAction::TypeText {
            text: "half a thought".into(),
        },
    )?;
    desktop.click("Show terminal panel")?;
    let keybind = "ArrowLeft".parse().map_err(|error| anyhow!("{error:?}"))?;
    desktop.act(Role::Separator, HANDLE, &UiAction::Focus)?;
    desktop.act(Role::Separator, HANDLE, &UiAction::PressKey { keybind })?;
    assert_eq!(desktop.panel_width().as_deref(), Some("436"));

    desktop.click(EXPAND)?;
    assert!(desktop.has(Role::Button, RESTORE));
    assert!(!desktop.has(Role::Button, EXPAND));
    assert!(!desktop.has(Role::TextField, "Message"));
    assert_eq!(desktop.panel_width(), None);

    desktop.click(RESTORE)?;
    assert_eq!(desktop.panel_width().as_deref(), Some("436"));
    let (_, draft) = desktop
        .find(Role::TextField, "Message")
        .context("the composer did not return")?;
    assert_eq!(draft, "half a thought");
    Ok(())
}

#[test]
fn closing_an_expanded_panel_restores_the_chats_and_its_width() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::launch(directory.path(), 1400.0)?;
    desktop.new_chat()?;
    desktop.click("Show terminal panel")?;
    for close in ["Close terminal panel", "Hide terminal panel"] {
        desktop.click(EXPAND)?;
        desktop.click(close)?;
        assert!(desktop.has(Role::TextField, "Message"), "{close}");
        desktop.click("Show terminal panel")?;
        assert!(desktop.has(Role::Button, EXPAND), "{close}");
        assert_eq!(desktop.panel_width().as_deref(), Some("420"), "{close}");
    }
    Ok(())
}

#[test]
fn an_expanded_panel_asks_only_its_own_least_of_a_narrow_window() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::launch(directory.path(), 800.0)?;
    desktop.click("Show terminal panel")?;
    // No room for the sidebar beside both the chats and the panel.
    assert!(desktop.has(Role::Button, "Show sidebar"));

    desktop.click(EXPAND)?;
    assert!(desktop.has(Role::Button, "Hide sidebar"));

    // Too narrow even for the sidebar and the panel: the panel stays.
    desktop.width = 500.0;
    assert!(desktop.has(Role::Button, "Show sidebar"));
    assert!(desktop.has(Role::Button, RESTORE));

    desktop.width = 1400.0;
    desktop.click(RESTORE)?;
    assert_eq!(desktop.panel_width().as_deref(), Some("420"));
    Ok(())
}

#[test]
fn navigating_to_chats_reveals_the_draft_behind_the_panel() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::launch(directory.path(), 1400.0)?;
    desktop.new_chat()?;
    desktop.click("Show terminal panel")?;
    desktop.click(EXPAND)?;
    desktop.click("Chats")?;
    assert!(desktop.has(Role::TextField, "Message"));
    assert!(desktop.has(Role::Button, EXPAND));
    Ok(())
}

#[test]
fn the_location_chip_compacts_and_returns_with_the_dock() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.)?;
    let width = |desktop: &mut Desktop| -> anyhow::Result<f32> {
        let (id, _) = desktop
            .find(Role::Button, "Open Files")
            .context("no location button")?;
        Ok(desktop
            .ui
            .semantic_tree()
            .get(id)
            .context("no location")?
            .bounds
            .size
            .width)
    };
    ensure!(width(&mut desktop)? > 24.);
    desktop.click("Show terminal panel")?;
    let compact = width(&mut desktop)?;
    ensure!((compact - 24.).abs() < 1., "compact width {compact}");
    desktop.click("Close terminal panel")?;
    ensure!(width(&mut desktop)? > 24.);
    Ok(())
}

#[test]
fn workspace_keeps_the_composer_in_bounds_and_opens_tools() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.0)?;
    for width in [960., 1400., 760., 480., 960.] {
        desktop.width = width;
        let (id, _) = desktop
            .find(Role::Group, "New chat composer")
            .context("no composer")?;
        let card = desktop
            .ui
            .semantic_tree()
            .get(id)
            .context("no card")?
            .bounds;
        ensure!(
            card.min_x() >= 0.
                && card.max_x() <= width
                && card.size.width > 160.
                && card.size.width <= 660.
                && card.size.height == 120.,
            "{width}: {card:?}"
        );
        if width == 960. {
            ensure!((card.min_x() - 313.).abs() <= 2., "{card:?}");
        }
    }
    desktop.click("Agent access. Show details")?;
    ensure!(desktop.has(Role::Button, "Close access details"));
    desktop.click("Close access details")?;
    ensure!(!desktop.has(Role::Button, "Close access details"));
    desktop.click("Dismiss GitHub link")?;
    ensure!(!desktop.has(Role::Button, "Star on GitHub"));
    desktop.click("Search")?;
    ensure!(desktop.has(Role::TextField, "Search chats and screens"));
    desktop.click("Close search")?;
    desktop.click("Settings")?;
    ensure!(desktop.has(Role::Button, "Dashboard"));
    desktop.click("Workspace menu")?;
    desktop.click("New chat")?;
    desktop.click("Choose agent and name chat")?;
    ensure!(desktop.has(Role::TextField, "Title for the new chat"));
    Ok(())
}

#[test]
fn workspace_submits_the_first_message_and_returns_to_a_clean_editor() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.0)?;
    desktop.act(
        Role::TextField,
        "Message",
        &UiAction::TypeText {
            text: "Fix the build".into(),
        },
    )?;
    desktop.click("Send message")?;
    ensure!(!desktop.has(Role::Group, "New chat composer"));
    ensure!(desktop.has(Role::Button, "Send"));
    ensure!(desktop.has(Role::Button, "Open Files"));
    ensure!(!desktop.has(Role::Button, "Attach chat"));
    ensure!(!desktop.has(Role::Button, "Move draft"));
    desktop.click("More actions")?;
    ensure!(desktop.has(Role::Button, "Move draft"));
    ensure!(desktop.has(Role::Button, "Attach chat"));
    desktop.click("More actions")?;
    ensure!(!desktop.has(Role::Button, "Move draft"));
    desktop.shortcut("Ctrl+N")?;
    ensure!(desktop.has(Role::Group, "New chat composer"));
    ensure!(
        desktop
            .find(Role::TextField, "Message")
            .context("missing message")?
            .1
            .is_empty()
    );
    Ok(())
}

#[test]
fn workspace_opens_file_search_before_creating_a_chat() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.)?;
    desktop.act(Role::TextField, "Message", &UiAction::Focus)?;
    desktop.act(
        Role::TextField,
        "Message",
        &UiAction::TypeText {
            text: "Check @lib".into(),
        },
    )?;
    ensure!(desktop.has(Role::Group, "File mentions"));
    desktop.click("Dismiss file list")?;
    ensure!(!desktop.has(Role::Group, "File mentions"));
    ensure!(
        desktop
            .find(Role::TextField, "Message")
            .context("missing editor")?
            .1
            == "Check @lib"
    );
    Ok(())
}

#[test]
fn scoped_search_keeps_the_query_when_switching_to_commands() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.)?;
    desktop.shortcut("Ctrl+K")?;
    desktop.click("Sessions")?;
    let field = "Search chats and screens";
    desktop.act(
        Role::TextField,
        field,
        &UiAction::TypeText {
            text: "files".into(),
        },
    )?;
    ensure!(!desktop.has(Role::Button, "Go to Files"));
    desktop.click("Commands")?;
    ensure!(desktop.has(Role::Button, "Go to Files"));
    ensure!(!desktop.has(Role::Button, "Go to Dashboard"));
    desktop.click("Go to Files")?;
    ensure!(!desktop.has(Role::TextField, field));
    Ok(())
}

#[test]
fn workspace_shortcuts_reach_search_and_the_named_chat_dialog() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.)?;
    desktop.shortcut("Ctrl+K")?;
    ensure!(desktop.has(Role::TextField, "Search chats and screens"));
    desktop.click("Close search")?;
    desktop.shortcut("Ctrl+Shift+N")?;
    ensure!(desktop.has(Role::TextField, "Title for the new chat"));
    Ok(())
}

/// Give only the child test process synthetic recorder and decoder binaries.
/// Never open the system microphone or change the environment of sibling tests.
#[test]
fn dictation_appends_only_to_the_unchanged_draft() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::{fs, process::Command};
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    if std::env::var_os("REXCODE_TEST_FAKE_AUDIO").is_none() {
        for (name, body) in [
            (
                "arecord",
                "/usr/bin/head -c 6400 /dev/zero; exec /usr/bin/sleep 20",
            ),
            ("whisper-cli", "echo '你好 🌎'"),
        ] {
            let file = root.join(name);
            fs::write(&file, format!("#!/bin/sh\n{body}\n"))?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
        }
        let output = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "dictation_appends_only_to_the_unchanged_draft",
                "--nocapture",
            ])
            .env("PATH", root)
            .env("REXCODE_TEST_FAKE_AUDIO", root)
            .env("REXCODE_WHISPER_MODEL", root.join("whisper-cli"))
            .output()?;
        ensure!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
    ensure!(std::env::var_os("PATH") == std::env::var_os("REXCODE_TEST_FAKE_AUDIO"));
    let mut desktop = Desktop::workspace(root, 960.)?;
    desktop.act(
        Role::TextField,
        "Message",
        &UiAction::TypeText {
            text: "Hello".into(),
        },
    )?;
    desktop.click("Dictate")?;
    desktop.click("Finish dictation")?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while !desktop.has(Role::Button, "Dictate") {
        ensure!(Instant::now() < deadline, "no dictation result");
        std::thread::sleep(Duration::from_millis(15));
        desktop.tick()?;
    }
    let draft = desktop
        .find(Role::TextField, "Message")
        .context("no draft")?
        .1;
    ensure!(draft == "Hello 你好 🌎", "unexpected draft {draft:?}");
    desktop.click("Dictate")?;
    desktop.act(
        Role::TextField,
        "Message",
        &UiAction::TypeText { text: "!".into() },
    )?;
    ensure!(!desktop.has(Role::Button, "Cancel dictation"));
    ensure!(desktop.has(Role::Group, "New chat composer"));
    desktop.click("Dictate")?;
    desktop.click("Cancel dictation")?;
    ensure!(desktop.has(Role::Button, "Dictate"));
    Ok(())
}

#[test]
fn the_first_message_grows_without_replacing_the_editor() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut desktop = Desktop::workspace(directory.path(), 960.)?;
    let field = desktop
        .find(Role::TextField, "Message")
        .context("no prompt")?
        .0;
    for (text, expected) in [
        ("one\ntwo\nthree\nfour".to_owned(), 144.),
        ("\nmore".repeat(30), 304.),
    ] {
        desktop.ui.perform(field, &UiAction::TypeText { text })?;
        let card = desktop
            .find(Role::Group, "New chat composer")
            .context("no composer")?
            .0;
        let bounds = desktop
            .ui
            .semantic_tree()
            .get(card)
            .context("missing bounds")?
            .bounds;
        ensure!(bounds.size.height == expected, "{bounds:?}");
        ensure!(
            desktop
                .find(Role::TextField, "Message")
                .context("no editor")?
                .0
                == field
        );
    }
    Ok(())
}
