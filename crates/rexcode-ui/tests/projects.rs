//! Local projects: the saved list, and its view driven without a window,
//! through the semantic tree.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::ui::projects::{Hue, Registry};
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

/// A desktop showing the project list, with Atlas and Borealis in it.
struct Desktop {
    ui: Ui,
    timers: mpsc::Receiver<TaskId>,
    frames: u8,
    atlas: PathBuf,
    borealis: PathBuf,
    directory: tempfile::TempDir,
}

impl Desktop {
    fn start() -> anyhow::Result<Self> {
        let directory = tempfile::tempdir()?;
        let base = directory.path().canonicalize()?;
        let atlas = base.join("work-atlas");
        let borealis = base.join("srv-second");
        let index = Index::new(base.join("list.json"));
        let mut controller = Controller::new(Offline, index, None)?;
        for (root, name) in [(&atlas, "Atlas"), (&borealis, "Borealis")] {
            fs::create_dir(root)?;
            let path = root.to_str().context("not UTF-8")?;
            controller.change_projects(|r| r.add(path, name))?;
        }
        let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
            move || Ok(controller),
            rexcode_ui::ui::Store::in_memory(),
        ));
        let (sender, timers) = mpsc::channel();
        ui.set_task_executor(Box::new(Timers(sender)));
        let mut desktop = Self {
            ui,
            timers,
            frames: 0,
            atlas,
            borealis,
            directory,
        };
        desktop.tick()?;
        desktop.click("Files")?;
        desktop.click("Projects")?;
        Ok(desktop)
    }

    fn tick(&mut self) -> anyhow::Result<()> {
        let id = self.timers.try_recv().context("no timer is scheduled")?;
        self.ui.complete_task(id, Box::new(()));
        Ok(())
    }

    fn nodes(&mut self) -> Vec<(SemanticId, Role, String)> {
        // Without frames, a resize is what marks the semantic tree stale.
        self.frames ^= 1;
        let size = 1200.0 + f32::from(self.frames);
        self.ui.set_viewport(Size::new(size, size));
        let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
        let mut text = view::TextCache::new(graphics::RecordingTextSystem);
        for _ in 0..3 {
            self.ui.update(Duration::from_millis(16));
            self.ui.layout(&mut layout, &mut text);
            let _ = self.ui.take_frame();
            text.finish_frame();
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

    fn find(&mut self, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        self.nodes()
            .into_iter()
            .find(|node| node.1 == role && node.2 == name)
            .map(|node| node.0)
            .with_context(|| format!("no {name}"))
    }

    fn has(&mut self, part: &str) -> bool {
        self.nodes().iter().any(|node| node.2.contains(part))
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

    /// Presses a key wherever the focus is.
    fn press(&mut self, key: &str) -> anyhow::Result<()> {
        self.nodes();
        let focus = self.ui.focused_semantic_id().context("nothing has focus")?;
        let keybind = key.parse().map_err(|error| anyhow!("{error:?}"))?;
        self.ui.perform(focus, &UiAction::PressKey { keybind })?;
        Ok(())
    }

    fn focused(&mut self, role: Role, name: &str) -> anyhow::Result<bool> {
        let id = self.find(role, name)?;
        Ok(self.ui.focused_semantic_id() == Some(id))
    }

    fn saved(&self) -> anyhow::Result<Registry> {
        // The list is a file beside the chat list.
        let path = self.directory.path().join("list.projects");
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }

    fn names(&self) -> anyhow::Result<Vec<String>> {
        Ok(self.saved()?.projects.into_iter().map(|p| p.name).collect())
    }
}

#[test]
fn old_lists_load_and_colors_are_stable() -> anyhow::Result<()> {
    let old = r#"{"projects":[{"id":1,"name":"Atlas","root":"/work/atlas"}],"last":1}"#;
    let mut registry: Registry = serde_json::from_str(old)?;
    let atlas = registry.get(1).context("no project")?;
    assert_eq!(atlas.color, None);
    let default = atlas.hue();
    assert_eq!(default, Hue::for_root(Path::new("/work/atlas")));
    // Nothing is written that was not chosen.
    assert!(!serde_json::to_string(&registry)?.contains("color"));

    registry.set_color(1, Some(Hue::Amber))?;
    let saved = serde_json::to_string(&registry)?;
    assert!(saved.contains(r#""color":"amber""#));
    assert_eq!(serde_json::from_str::<Registry>(&saved)?, registry);
    // A color from another version does not lose the list.
    let unknown: Registry = serde_json::from_str(&saved.replace("amber", "mauve"))?;
    assert_eq!(unknown.get(1).context("no project")?.hue(), default);

    registry.set_color(1, None)?;
    assert_eq!(registry.get(1).context("no project")?.hue(), default);
    assert!(registry.set_color(9, None).is_err());
    Ok(())
}

#[test]
fn searches_names_and_folders_and_renames() -> anyhow::Result<()> {
    let old = r#"{"projects":[{"id":1,"name":"Atlas","root":"/srv/maps"}]}"#;
    let mut registry: Registry = serde_json::from_str(old)?;
    let atlas = registry.get(1).context("no project")?;
    for query in ["", "  ATL ", "srv/ma"] {
        assert!(atlas.matches(query), "{query}");
    }
    assert!(!atlas.matches("zzz"));
    registry.rename(1, "  Atlas Two ")?;
    assert!(registry.rename(1, "   ").is_err());
    let atlas = registry.get(1).context("no project")?;
    assert_eq!(atlas.name, "Atlas Two");
    assert_eq!(atlas.root, Path::new("/srv/maps"));
    Ok(())
}

#[test]
fn the_search_narrows_the_list_and_says_when_nothing_matches() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    desktop.type_into("Find a project", "SRV-sec")?;
    assert!(desktop.has("Open project Borealis"));
    assert!(!desktop.has("Open project Atlas"));
    desktop.type_into("Find a project", "zzz")?;
    assert!(desktop.has("No projects match"));
    assert!(!desktop.has("Open project Borealis"));
    Ok(())
}

#[test]
fn renames_in_place_with_enter_and_escape() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    desktop.click("Rename project Atlas")?;
    assert!(desktop.focused(Role::TextField, "Name for Atlas")?);
    desktop.press("Ctrl+A")?;
    desktop.type_into("Name for Atlas", "nope")?;
    desktop.press("Escape")?;
    assert!(!desktop.has("Name for Atlas"));
    assert!(desktop.focused(Role::Button, "Rename project Atlas")?);
    assert_eq!(desktop.names()?, ["Atlas", "Borealis"]);

    desktop.click("Rename project Atlas")?;
    desktop.press("Ctrl+A")?;
    desktop.type_into("Name for Atlas", "   ")?;
    desktop.press("Enter")?;
    assert!(desktop.has("Name for Atlas"));
    desktop.press("Ctrl+A")?;
    desktop.type_into("Name for Atlas", "  Atlas Two ")?;
    desktop.press("Enter")?;
    assert!(!desktop.has("Name for Atlas"));
    assert!(desktop.focused(Role::Button, "Rename project Atlas Two")?);
    assert_eq!(desktop.names()?, ["Atlas Two", "Borealis"]);
    Ok(())
}

#[test]
fn removal_asks_first_and_keeps_the_folder() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    let folder = format!("The folder {} stays", desktop.atlas.display());
    desktop.click("Remove project Atlas")?;
    assert!(desktop.has("Remove “Atlas”?"));
    assert!(desktop.has(&folder));
    desktop.press("Escape")?;
    assert!(!desktop.has(&folder));
    assert_eq!(desktop.names()?, ["Atlas", "Borealis"]);

    desktop.click("Remove project Atlas")?;
    desktop.click("Remove project")?;
    assert_eq!(desktop.names()?, ["Borealis"]);
    assert!(!desktop.has("Open project Atlas"));
    assert!(desktop.atlas.is_dir());
    Ok(())
}

#[test]
fn a_chosen_color_is_saved_and_a_missing_folder_is_reported() -> anyhow::Result<()> {
    let mut desktop = Desktop::start()?;
    desktop.click("Edit project Borealis")?;
    desktop.click("Use colour teal")?;
    desktop.click("Save project")?;
    let saved = desktop.saved()?;
    let colors: Vec<_> = saved.projects.iter().map(|p| p.color).collect();
    assert_eq!(colors, [None, Some(Hue::Teal)]);
    assert!(desktop.has("Borealis colour teal"));

    // With no folder, nothing is run.
    fs::remove_dir(&desktop.borealis)?;
    desktop.click("Show project Borealis in file manager")?;
    assert!(desktop.has("there is no folder at"));
    Ok(())
}
