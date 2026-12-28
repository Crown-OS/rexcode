//! The path over the editor: its folders lead back to the tree, and those
//! shared by two files keep their semantic nodes.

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

struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    width: f32,
    start: Instant,
    layout: view::LayoutState<taffy_layout::TaffyEngine>,
    text: view::TextCache<graphics::RecordingTextSystem>,
    _directory: tempfile::TempDir,
}

impl Desktop {
    /// The Files view of a project named `zeron`.
    fn start(width: f32) -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let project = directory.path().join("zeron");
        std::fs::create_dir_all(project.join("src/ds/parts"))?;
        std::fs::write(project.join("src/ds/button.txt"), "")?;
        std::fs::write(project.join("src/ds/card.txt"), "")?;
        std::fs::write(project.join("src/ds/parts/leaf.txt"), "")?;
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
            width,
            start: Instant::now(),
            layout: view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            text: view::TextCache::new(graphics::RecordingTextSystem),
            _directory: directory,
        };
        desktop.tick()?;
        desktop.click("Files")?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        self.ui.set_viewport(Size::new(self.width, 900.0));
        for _ in 0..3 {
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
                    found.push((id, node.role, name.clone()));
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        found
    }

    fn shows(&mut self, text: &str) -> bool {
        self.nodes().iter().any(|(_, _, name)| name == text)
    }

    fn button(&mut self, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, role, label)| *role == Role::Button && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no button {name}"))
    }

    /// A node named `name` which is not a button, such as the header's text.
    fn caption(&mut self, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|(_, role, label)| *role != Role::Button && label == name)
            .map(|(id, _, _)| id)
            .with_context(|| format!("no text {name}"))
    }

    fn click(&mut self, name: &str) -> anyhow::Result<()> {
        let id = self.button(name)?;
        self.ui.perform(id, &UiAction::Click)?;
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

    fn expand(&mut self, path: &str, child: &str) -> anyhow::Result<()> {
        self.wait_for(&format!("Expand {path}"))?;
        self.click(&format!("Expand {path}"))?;
        self.wait_for(child)
    }
}

fn show(name: &str) -> String {
    format!("Show {name} in the tree")
}

#[test]
fn shared_folders_and_the_name_keep_their_nodes() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(1400.0)?;
    desktop.expand("src", "ds/")?;
    desktop.expand("src/ds", "button.txt")?;
    desktop.expand("src/ds/parts", "leaf.txt")?;
    desktop.click("button.txt")?;
    desktop.wait_for("src/ds/button.txt")?;
    let root = desktop.button(&show("zeron"))?;
    let src = desktop.button(&show("src"))?;
    let ds = desktop.button(&show("ds"))?;
    let name = desktop.caption("button.txt")?;

    desktop.click("leaf.txt")?;
    desktop.wait_for("src/ds/parts/leaf.txt")?;
    assert_eq!(desktop.button(&show("zeron"))?, root);
    assert_eq!(desktop.button(&show("src"))?, src);
    assert_eq!(desktop.button(&show("ds"))?, ds);
    assert_eq!(desktop.caption("leaf.txt")?, name);
    desktop.button(&show("parts"))?;

    desktop.click("card.txt")?;
    desktop.wait_for("src/ds/card.txt")?;
    assert_eq!(desktop.button(&show("ds"))?, ds);
    assert_eq!(desktop.caption("card.txt")?, name);
    assert!(desktop.button(&show("parts")).is_err());
    Ok(())
}

#[test]
fn a_folder_moves_the_tree_and_leaves_unsaved_edits() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(1400.0)?;
    desktop.expand("src", "ds/")?;
    desktop.expand("src/ds", "button.txt")?;
    desktop.click("button.txt")?;
    desktop.wait_for("Ctrl+Enter saves")?;
    let field = desktop
        .nodes()
        .into_iter()
        .find(|(_, role, name)| *role == Role::TextField && name == "File contents")
        .map(|(id, _, _)| id)
        .context("no editor")?;
    desktop
        .ui
        .perform(field, &UiAction::TypeText { text: "x".into() })?;

    desktop.click(&show("ds"))?;
    desktop.wait_for("./src/ds")?;
    assert!(desktop.shows("· Unsaved changes"));
    assert!(!desktop.shows("Discard changes"));
    desktop.wait_for("card.txt")?;
    desktop.click("card.txt")?;
    assert!(desktop.shows("Discard unsaved changes and open src/ds/card.txt?"));
    assert!(desktop.shows("src/ds/button.txt"));
    desktop.click("Keep editing")?;

    desktop.click(&show("zeron"))?;
    desktop.wait_for("./")?;
    assert!(desktop.shows("· Unsaved changes"));
    Ok(())
}

#[test]
fn a_narrow_view_opens_the_tree_for_a_folder() -> anyhow::Result<()> {
    let mut desktop = Desktop::start(640.0)?;
    desktop.expand("src", "ds/")?;
    desktop.expand("src/ds", "button.txt")?;
    desktop.click("button.txt")?;
    desktop.wait_for("Ctrl+Enter saves")?;
    assert!(!desktop.shows("Filter files"), "the editor covers the tree");

    desktop.click(&show("src"))?;
    desktop.wait_for("./src")?;
    assert!(desktop.shows("Filter files"));
    Ok(())
}
