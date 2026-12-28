//! Review comments open and land between the rows of a local diff.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

const BODY: &str = "Should this follow the theme?";

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

struct Node {
    id: SemanticId,
    role: Role,
    name: String,
    focusable: bool,
    focused: bool,
    disabled: bool,
}

struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    start: Instant,
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
    file: PathBuf,
    _directory: tempfile::TempDir,
}

fn content(changed: &str) -> String {
    (1..=12)
        .map(|n| match n {
            7 => format!("{changed}\n"),
            _ => format!("line {n}\n"),
        })
        .collect()
}

impl Desktop {
    /// The open diff of one untracked file.
    fn start() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let project = directory.path().join("project");
        // The least that Git takes for an empty repository.
        std::fs::create_dir_all(project.join(".git/objects"))?;
        std::fs::create_dir_all(project.join(".git/refs/heads"))?;
        std::fs::write(project.join(".git/HEAD"), "ref: refs/heads/main\n")?;
        let file = project.join("notes.txt");
        std::fs::write(&file, content("line 7"))?;
        let index = Index::new(directory.path().join("list.json"));
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Ok(Controller::new(Offline, index, None)?.with_project(project)),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            start: Instant::now(),
            layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            text: view::TextCache::new(graphics::RecordingTextSystem),
            file,
            _directory: directory,
        };
        desktop.tick()?;
        desktop.click("Files")?;
        desktop.click("Show Changes")?;
        desktop.wait_for("notes.txt · untracked")?;
        desktop.click("notes.txt · untracked")?;
        desktop.wait_for("+line 7")?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<Node> {
        self.ui.set_viewport(Size::new(1300.0, 900.0));
        for _ in 0..4 {
            self.ui.update(self.start.elapsed());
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
                    found.push(Node {
                        id,
                        role: node.role,
                        name: name.clone(),
                        focusable: node.states.focusable,
                        focused: node.states.focused,
                        disabled: node.states.disabled,
                    });
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn shows(&mut self, text: &str) -> bool {
        self.nodes().iter().any(|node| node.name == text)
    }

    fn find(&mut self, what: &str, wanted: impl Fn(&Node) -> bool) -> anyhow::Result<Node> {
        self.nodes()
            .into_iter()
            .find(|node| wanted(node))
            .with_context(|| format!("no {what}"))
    }

    fn button(&mut self, name: &str) -> anyhow::Result<Node> {
        self.find(name, |n| n.role == Role::Button && n.name == name)
    }

    fn line(&mut self, name: &str) -> anyhow::Result<SemanticId> {
        Ok(self.find(name, |n| n.name == name)?.id)
    }

    fn field(&mut self) -> anyhow::Result<Node> {
        self.find("comment field", |n| {
            n.role != Role::Button && n.focusable && n.name == "Comment"
        })
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.button(name)?.id;
        self.ui.perform(id, &UiAction::Click)?;
        Ok(())
    }

    fn write(&mut self, text: &str) -> anyhow::Result<()> {
        let id = self.field()?.id;
        self.ui
            .perform(id, &UiAction::TypeText { text: text.into() })?;
        Ok(())
    }

    fn wait_for(&mut self, name: &str) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.shows(name) {
            ensure!(Instant::now() < deadline, "never showed {name}");
            std::thread::sleep(Duration::from_millis(5));
            self.tick()?;
        }
        Ok(())
    }
}

#[test]
fn a_comment_opens_and_lands_in_place() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    let line = desktop.line("+line 7")?;
    let next = desktop.line("+line 8")?;

    desktop.click("Comment on line 7")?;
    assert!(desktop.field()?.focused);
    desktop.button("Cancel")?;
    assert_eq!(desktop.line("+line 7")?, line);
    assert_eq!(desktop.line("+line 8")?, next);

    desktop.write(BODY)?;
    desktop.click("Comment")?;
    assert!(desktop.shows(BODY));
    assert!(!desktop.shows("Cancel"));
    desktop.button("Remove comment on line 7")?;
    assert_eq!(desktop.line("+line 7")?, line);
    assert_eq!(desktop.line("+line 8")?, next);

    desktop.click("Remove comment on line 7")?;
    assert!(!desktop.shows(BODY));
    Ok(())
}

#[test]
fn a_reloaded_diff_moves_or_outdates_a_comment() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    desktop.click("Comment on line 7")?;
    desktop.write(BODY)?;
    desktop.click("Comment")?;

    std::fs::write(&desktop.file, format!("first\n{}", content("line 7")))?;
    desktop.click("Refresh changes")?;
    desktop.wait_for("+first")?;
    desktop.button("Remove comment on line 8")?;

    std::fs::write(&desktop.file, content("rewritten"))?;
    desktop.click("Refresh changes")?;
    desktop.wait_for("+rewritten")?;
    desktop.button("Remove outdated comment on line 7")?;
    assert!(desktop.shows(BODY));
    Ok(())
}

#[test]
fn a_draft_cannot_land_on_a_changed_line() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    desktop.click("Comment on line 7")?;
    desktop.write(BODY)?;

    std::fs::write(&desktop.file, content("rewritten"))?;
    desktop.click("Refresh changes")?;
    desktop.wait_for("+rewritten")?;
    assert!(desktop.button("Comment")?.disabled);

    // The text is kept for a line chosen again.
    desktop.click("Comment on line 7")?;
    assert!(!desktop.button("Comment")?.disabled);
    desktop.click("Comment")?;
    assert!(desktop.shows(BODY));
    desktop.button("Remove comment on line 7")?;
    Ok(())
}
