//! Appearance preferences: the file, and the real controls without a window.

use anyhow::{Context, bail};
use crownui::ext::Ui;
use crownui::prelude::{Color, ColorScheme, Size, rgb};
use rexcode_ui::ui::{Accent, Appearance, Preferences, Store, TextWeight, root_with_preferences};
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

struct Idle;

impl TaskExecutor for Idle {
    fn spawn(&mut self, _id: TaskId, _future: TaskFuture) {}
    fn cancel(&mut self, _id: TaskId) {}
}

fn open(store: Store) -> Ui {
    let mut ui = Ui::new(root_with_preferences(|| bail!("unused"), store));
    ui.set_task_executor(Box::new(Idle));
    ui.set_viewport(Size::new(1100.0, 760.0));
    ui
}

fn find(ui: &mut Ui, role: Role, name: &str) -> anyhow::Result<SemanticId> {
    let size = ui.viewport().width;
    // A resize marks the semantic tree stale.
    ui.set_viewport(Size::new(
        if size > 1100.0 { 1100.0 } else { 1101.0 },
        760.0,
    ));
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

/// The inherited text weight and whether anything is filled with `color`.
fn painted(ui: &mut Ui, color: Color) -> (Option<u16>, bool) {
    let tree = ui.cx().tree();
    let mut stack: Vec<_> = tree.root().into_iter().collect();
    let (mut weight, mut filled) = (None, false);
    while let Some(id) = stack.pop() {
        if let Some(node) = tree.get(id) {
            let style = node.style();
            // Parents come first: keep the outermost weight.
            weight = weight.or(style.text.font_weight.map(|weight| weight.0));
            filled |= style.visual.background == Some(color);
            stack.extend(node.children().iter().rev().copied());
        }
    }
    (weight, filled)
}

fn scheme(ui: &mut Ui) -> ColorScheme {
    let cx = ui.cx();
    cx.color_scheme().with_untracked(cx, |scheme| *scheme)
}

#[test]
fn colors_parse_and_choose_readable_text() -> anyhow::Result<()> {
    assert_eq!(Accent::parse(" #1D6fd6 ").map(Accent::rgb), Some(0x1d6fd6));
    assert_eq!(Accent::parse("e8791e").map(Accent::rgb), Some(0xe8791e));
    for bad in ["", "#fff", "#12345g", "+12345", "#1234567"] {
        assert_eq!(Accent::parse(bad), None, "{bad}");
    }
    let yellow = Accent::parse("#ffee00").context("yellow")?;
    let navy = Accent::parse("#001a66").context("navy")?;
    assert!(yellow.takes_dark_text());
    assert!(!navy.takes_dark_text());
    Ok(())
}

#[test]
fn a_damaged_file_is_reported_and_left_alone() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");
    std::fs::write(&path, r#"{"accent":"mauve"}"#)?;
    assert!(Store::at(&path).load().is_err());
    let mut ui = open(Store::at(&path));
    click(&mut ui, "Appearance")?;
    click(&mut ui, "Dark")?;
    assert_eq!(scheme(&mut ui), ColorScheme::Dark);
    assert_eq!(std::fs::read_to_string(&path)?, r#"{"accent":"mauve"}"#);
    Ok(())
}

#[test]
fn choices_apply_at_once_and_survive_a_relaunch() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state/appearance.json");
    let custom = rgb(0x123456);

    let mut ui = open(Store::at(&path));
    assert_eq!(painted(&mut ui, custom), (Some(400), false));
    click(&mut ui, "Appearance")?;
    click(&mut ui, "Dark")?;
    click(&mut ui, "Heavier")?;
    click(&mut ui, "Hide reply emails")?;
    let field = find(&mut ui, Role::TextField, "Custom accent color")?;
    ui.perform(
        field,
        &UiAction::TypeText {
            text: "#123456".into(),
        },
    )?;
    click(&mut ui, "Apply accent")?;
    assert_eq!(scheme(&mut ui), ColorScheme::Dark);
    assert_eq!(painted(&mut ui, custom), (Some(500), true));
    assert_eq!(
        Store::at(&path).load()?,
        Preferences {
            appearance: Appearance::Dark,
            accent: Accent::parse("#123456"),
            text_weight: TextWeight::Heavier,
            hide_emails: true,
        }
    );

    let mut again = open(Store::at(&path));
    assert_eq!(scheme(&mut again), ColorScheme::Dark);
    assert_eq!(painted(&mut again, custom), (Some(500), true));
    click(&mut again, "Appearance")?;
    find(&mut again, Role::Button, "Heavier, selected")?;
    find(&mut again, Role::Button, "Hide reply emails, selected")?;
    click(&mut again, "Default")?;
    assert_eq!(Store::at(&path).load()?.accent, None);
    assert!(!painted(&mut again, custom).1);
    Ok(())
}

#[test]
fn system_follows_the_window_and_returns_after_an_override() -> anyhow::Result<()> {
    let mut ui = open(Store::in_memory());
    ui.set_color_scheme(ColorScheme::Dark);
    assert_eq!(scheme(&mut ui), ColorScheme::Dark);
    click(&mut ui, "Appearance")?;
    click(&mut ui, "Light")?;
    assert_eq!(scheme(&mut ui), ColorScheme::Light);
    click(&mut ui, "System")?;
    assert_eq!(scheme(&mut ui), ColorScheme::Dark);
    Ok(())
}
