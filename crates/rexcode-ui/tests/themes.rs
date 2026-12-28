//! The named theme library, through the real controls without a window.

use anyhow::bail;
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_ui::ui::{Accent, Appearance, Preferences, Store, TextWeight, root_with_preferences};
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

struct Idle;

impl TaskExecutor for Idle {
    fn spawn(&mut self, _id: TaskId, _future: TaskFuture) {}
    fn cancel(&mut self, _id: TaskId) {}
}

fn open(store: Store) -> anyhow::Result<Ui> {
    let mut ui = Ui::new(root_with_preferences(|| bail!("unused"), store));
    ui.set_task_executor(Box::new(Idle));
    ui.set_viewport(Size::new(1100.0, 760.0));
    click(&mut ui, "Appearance")?;
    Ok(ui)
}

fn find(ui: &mut Ui, role: Role, name: &str) -> anyhow::Result<SemanticId> {
    // A resize marks the semantic tree stale.
    let width = if ui.viewport().width > 1100.0 {
        1100.0
    } else {
        1101.0
    };
    ui.set_viewport(Size::new(width, 760.0));
    let tree = ui.semantic_tree();
    let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
    while let Some(id) = stack.pop() {
        if let Some(node) = tree.get(id) {
            if node.role == role && node.name.as_deref() == Some(name) {
                return Ok(id);
            }
            stack.extend(node.children.iter().copied());
        }
    }
    bail!("no {name}")
}

fn click(ui: &mut Ui, name: &str) -> anyhow::Result<()> {
    let id = find(ui, Role::Button, name)?;
    ui.perform(id, &UiAction::Click)?;
    Ok(())
}

fn type_into(ui: &mut Ui, field: &str, text: &str) -> anyhow::Result<()> {
    let id = find(ui, Role::TextField, field)?;
    ui.perform(id, &UiAction::TypeText { text: text.into() })?;
    Ok(())
}

fn names(store: &Store) -> anyhow::Result<Vec<String>> {
    Ok(store.load()?.themes.into_iter().map(|t| t.name).collect())
}

#[test]
fn a_saved_theme_survives_a_relaunch_and_applies_with_undo() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");
    let start = Preferences {
        appearance: Appearance::Dark,
        accent: Accent::parse("#123456"),
        text_weight: TextWeight::Heavier,
        ..Preferences::default()
    };
    Store::at(&path).save(&start)?;

    let mut ui = open(Store::at(&path))?;
    type_into(&mut ui, "Theme name", "Dusk")?;
    click(&mut ui, "Save to library")?;
    assert_eq!(names(&Store::at(&path))?, ["Dusk"]);

    let mut ui = open(Store::at(&path))?;
    click(&mut ui, "Light")?;
    click(&mut ui, "Thin")?;
    click(&mut ui, "Default")?;
    let changed = Store::at(&path).load()?;
    click(&mut ui, "Use Dusk")?;
    let applied = Store::at(&path).load()?;
    assert_eq!(applied.appearance, start.appearance);
    assert_eq!(applied.accent, start.accent);
    assert_eq!(applied.text_weight, start.text_weight);

    click(&mut ui, "Undo template")?;
    assert_eq!(Store::at(&path).load()?, changed);
    Ok(())
}

#[test]
fn search_narrows_by_name_and_deleting_asks_first() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");
    for name in ["Dusk", "Paper"] {
        // Typing adds to what the field holds, so each launch starts empty.
        let mut ui = open(Store::at(&path))?;
        type_into(&mut ui, "Theme name", name)?;
        click(&mut ui, "Save to library")?;
    }
    assert_eq!(names(&Store::at(&path))?, ["Dusk", "Paper"]);
    let mut ui = open(Store::at(&path))?;

    type_into(&mut ui, "Search saved themes", "pAp")?;
    find(&mut ui, Role::Button, "Use Paper")?;
    assert!(find(&mut ui, Role::Button, "Use Dusk").is_err());

    click(&mut ui, "Delete Paper")?;
    click(&mut ui, "Cancel deletion")?;
    assert_eq!(names(&Store::at(&path))?, ["Dusk", "Paper"]);
    click(&mut ui, "Delete Paper")?;
    click(&mut ui, "Delete theme")?;
    assert_eq!(names(&Store::at(&path))?, ["Dusk"]);
    Ok(())
}

#[test]
fn a_name_is_never_replaced_and_a_bad_library_is_left_alone() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");
    let mut ui = open(Store::at(&path))?;
    click(&mut ui, "Save to library")?;
    let first = Store::at(&path).load()?;
    click(&mut ui, "Dark")?;
    click(&mut ui, "Save to library")?;
    assert_eq!(Store::at(&path).load()?.themes, first.themes);

    let theme = r#"{"name":" ","appearance":"dark","accent":null,"text_weight":"thin"}"#;
    let bad = format!(r#"{{"themes":[{theme}]}}"#);
    std::fs::write(&path, &bad)?;
    assert!(Store::at(&path).load().is_err());
    let mut ui = open(Store::at(&path))?;
    click(&mut ui, "Save to library")?;
    assert_eq!(std::fs::read_to_string(&path)?, bad);
    Ok(())
}
