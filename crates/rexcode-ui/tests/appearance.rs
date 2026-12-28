//! Appearance preferences: the file, and the real controls without a window.

use anyhow::{Context, bail};
use crownui::ext::Ui;
use crownui::prelude::{Color, ColorScheme, Size, rgb};
use rexcode_ui::ui::{
    Accent, Appearance, Preferences, Store, TextSize, TextWeight, root_with_preferences,
};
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
            ..Preferences::default()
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

/// The least of an OpenType file that names a family.
fn font(family: &str, monospace: bool) -> anyhow::Result<Vec<u8>> {
    let name: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let length = u16::try_from(name.len())?;
    let mut names = Vec::new();
    // Version, one record, strings after it; Windows, Unicode, US English, family.
    for field in [0, 1, 18, 3, 1, 0x409, 1, length, 0] {
        names.extend(u16::to_be_bytes(field));
    }
    names.extend(name);
    let mut post = [0; 16];
    post[15] = u8::from(monospace);

    let mut bytes = vec![0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
    let start = 12 + 2 * 16;
    for (tag, offset, length) in [
        (b"name", start, names.len()),
        (b"post", start + names.len(), post.len()),
    ] {
        bytes.extend(tag);
        bytes.extend([0; 4]);
        bytes.extend(u32::try_from(offset)?.to_be_bytes());
        bytes.extend(u32::try_from(length)?.to_be_bytes());
    }
    bytes.extend(names);
    bytes.extend(post);
    Ok(bytes)
}

/// The font sizes and families that nodes set.
fn typography(ui: &mut Ui) -> (Vec<f32>, Vec<String>) {
    let tree = ui.cx().tree();
    let mut stack: Vec<_> = tree.root().into_iter().collect();
    let (mut sizes, mut families) = (Vec::new(), Vec::new());
    while let Some(id) = stack.pop() {
        if let Some(node) = tree.get(id) {
            let text = &node.style().text;
            sizes.extend(text.font_size);
            families.extend(text.font_family.clone());
            stack.extend(node.children().iter().copied());
        }
    }
    (sizes, families)
}

fn has_size(ui: &mut Ui, wanted: f32) -> bool {
    typography(ui)
        .0
        .iter()
        .any(|size| (size - wanted).abs() < 0.01)
}

#[test]
fn installed_fonts_are_searched_applied_and_kept() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let fonts = directory.path().join("fonts");
    std::fs::create_dir_all(fonts.join("nested"))?;
    std::fs::write(fonts.join("sans.ttf"), font("Test Sans", false)?)?;
    std::fs::write(fonts.join("nested/mono.OTF"), font("Test Mono", true)?)?;
    std::fs::write(fonts.join("damaged.ttf"), b"not a font")?;
    let path = directory.path().join("appearance.json");
    let store = || Store::at(&path).with_font_directories(vec![fonts.clone()]);

    let mut ui = open(store());
    click(&mut ui, "Appearance")?;
    click(&mut ui, "Interface font: Default")?;
    find(&mut ui, Role::Button, "Use Test Mono as interface font")?;
    let search = find(&mut ui, Role::TextField, "Search fonts")?;
    ui.perform(
        search,
        &UiAction::TypeText {
            text: "SANS".into(),
        },
    )?;
    assert!(find(&mut ui, Role::Button, "Use Test Mono as interface font").is_err());
    click(&mut ui, "Use Test Sans as interface font")?;
    find(&mut ui, Role::Button, "Interface font: Test Sans")?;
    assert!(typography(&mut ui).1.contains(&"Test Sans".to_owned()));
    click(&mut ui, "Interface font: Test Sans")?;

    // Code is offered monospaced families only.
    click(&mut ui, "Code font: Default")?;
    assert!(find(&mut ui, Role::Button, "Use Test Sans as code font").is_err());
    click(&mut ui, "Use Test Mono as code font")?;
    let saved = Store::at(&path).load()?;
    assert_eq!(saved.interface_font.as_deref(), Some("Test Sans"));
    assert_eq!(saved.code_font.as_deref(), Some("Test Mono"));

    let mut again = open(store());
    assert!(typography(&mut again).1.contains(&"Test Sans".to_owned()));
    click(&mut again, "Appearance")?;
    find(&mut again, Role::Button, "Code font: Test Mono")?;
    click(&mut again, "Interface font: Test Sans")?;
    click(&mut again, "Use Default as interface font")?;
    assert!(!typography(&mut again).1.contains(&"Test Sans".to_owned()));
    assert_eq!(Store::at(&path).load()?.interface_font, None);
    Ok(())
}

#[test]
fn a_font_that_is_no_longer_installed_is_still_named() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");
    std::fs::write(&path, r#"{"code_font":"Gone Mono"}"#)?;
    let mut ui = open(Store::at(&path));
    click(&mut ui, "Appearance")?;
    find(&mut ui, Role::Button, "Code font: Gone Mono")?;
    Ok(())
}

#[test]
fn text_size_and_reduced_motion_apply_and_are_kept() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("appearance.json");

    let mut ui = open(Store::at(&path));
    assert!(has_size(&mut ui, 20.0));
    click(&mut ui, "Appearance")?;
    click(&mut ui, "130%")?;
    assert!(has_size(&mut ui, 26.0));
    assert!(!has_size(&mut ui, 20.0));
    click(&mut ui, "Reduce motion")?;
    let saved = Store::at(&path).load()?;
    assert_eq!(saved.text_size, TextSize::Larger);
    assert!(saved.reduce_motion);

    let mut again = open(Store::at(&path));
    assert!(has_size(&mut again, 26.0));
    click(&mut again, "Appearance")?;
    find(&mut again, Role::Button, "130%, selected")?;
    click(&mut again, "Reduce motion, selected")?;
    assert!(!Store::at(&path).load()?.reduce_motion);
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

#[test]
fn the_editor_and_diff_size_is_saved_independently() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::at(dir.path().join("appearance.json"));
    let mut ui = open(Store::at(dir.path().join("appearance.json")));
    click(&mut ui, "Appearance")?;
    find(&mut ui, Role::Button, "Code & diff font size · 13 pt")?;
    click(&mut ui, "Code & diff font size · 13 pt")?;
    let item = find(&mut ui, Role::MenuItem, "15 pt")?;
    ui.perform(item, &UiAction::Click)?;
    assert_eq!(store.load()?.code_size, Some(15));
    let mut restored = open(store);
    click(&mut restored, "Appearance")?;
    find(&mut restored, Role::Button, "Code & diff font size · 15 pt")?;
    Ok(())
}

#[test]
fn conversation_width_obeys_home_end_and_survives_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("appearance.json");
    let mut ui = open(Store::at(&path));
    click(&mut ui, "Appearance")?;
    find(&mut ui, Role::Text, "Conversation width · 660")?;
    let slider = find(&mut ui, Role::Slider, "Conversation width")?;
    ui.perform(slider, &UiAction::Focus)?;
    for (key, width) in [("End", 1200), ("Home", 560)] {
        let keybind = key.parse().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        ui.perform(slider, &UiAction::PressKey { keybind })?;
        assert_eq!(Store::at(&path).load()?.conversation_width, Some(width));
    }
    let mut restored = open(Store::at(&path));
    click(&mut restored, "Appearance")?;
    find(&mut restored, Role::Text, "Conversation width · 560")?;
    Ok(())
}

#[test]
fn settings_search_focuses_the_matching_control_without_changing_it() -> anyhow::Result<()> {
    let mut ui = open(Store::in_memory());
    for (terms, name) in [
        ("task completed", "Completion sound"),
        ("reduce motion", "Reduce motion"),
    ] {
        click(&mut ui, "Appearance")?;
        let input = find(&mut ui, Role::TextField, "Search settings")?;
        ui.perform(input, &UiAction::Focus)?;
        ui.perform(input, &UiAction::TypeText { text: terms.into() })?;
        find(&mut ui, Role::Button, &format!("Go to {name}"))?;
        let keybind = "Enter".parse().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        ui.perform(input, &UiAction::PressKey { keybind })?;
        let expected = if terms == "task completed" {
            "Completion sound: on"
        } else {
            name
        };
        let target = find(&mut ui, Role::Button, expected)?;
        assert_eq!(ui.focused_semantic_id(), Some(target));
        assert!(find(&mut ui, Role::Button, &format!("Go to {name}")).is_err());
        click(&mut ui, "Appearance")?;
    }
    Ok(())
}
