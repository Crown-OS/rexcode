//! Theme templates: a few appearance values in a small local JSON file that
//! can be exported, previewed, applied and undone. A template is only data.

mod library;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, ensure};
use crownui::prelude::*;
use serde::{Deserialize, Serialize};

use super::controls::{Settings, heading, row};
use super::preferences::{Accent, Appearance, Preferences, TextWeight};
use super::{Look, palette, tone};
use crate::ui::accented;

const FORMAT: &str = "rexcode-theme";
const VERSION: u32 = 1;
const MAX_BYTES: usize = 4096;
const MAX_NAME_CHARS: usize = 48;
const DEFAULT_NAME: &str = "My theme";

/// The preferences a template carries. Privacy and other settings are not part
/// of a theme and are never touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Values {
    appearance: Appearance,
    accent: Option<Accent>,
    text_weight: TextWeight,
}

impl Values {
    fn of(preferences: &Preferences) -> Self {
        Self {
            appearance: preferences.appearance,
            accent: preferences.accent,
            text_weight: preferences.text_weight,
        }
    }

    fn write(self, preferences: &mut Preferences) {
        preferences.appearance = self.appearance;
        preferences.accent = self.accent;
        preferences.text_weight = self.text_weight;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Theme {
    name: String,
    values: Values,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    version: u32,
    name: String,
    appearance: Appearance,
    #[serde(default)]
    accent: Option<Accent>,
    text_weight: TextWeight,
}

/// What an applied template replaced, and what it put there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Undo {
    before: Values,
    after: Values,
}

/// A trimmed name that is short and cannot disguise the text around it.
pub(super) fn checked_name(name: &str) -> anyhow::Result<&str> {
    let name = name.trim();
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    ensure!(
        !name.is_empty() && name.chars().count() <= MAX_NAME_CHARS && !name.contains(hidden),
        "a theme name is 1 to {MAX_NAME_CHARS} visible characters"
    );
    Ok(name)
}

fn parse(bytes: &[u8]) -> anyhow::Result<Theme> {
    ensure!(bytes.len() <= MAX_BYTES, "the theme file is too large");
    // The parser's own message may quote the file, so only report the place.
    let document: Document = serde_json::from_slice(bytes).map_err(|error| {
        anyhow!(
            "not a valid theme file (line {}, column {})",
            error.line(),
            error.column()
        )
    })?;
    ensure!(document.format == FORMAT, "not a Rexcode theme file");
    ensure!(document.version == VERSION, "unsupported theme version");
    Ok(Theme {
        name: checked_name(&document.name)?.to_owned(),
        values: Values {
            appearance: document.appearance,
            accent: document.accent,
            text_weight: document.text_weight,
        },
    })
}

/// An absolute path, or one under the home directory written as `~/`.
fn resolve(text: &str) -> anyhow::Result<PathBuf> {
    let text = text.trim();
    let path = match text.strip_prefix("~/") {
        Some(rest) => {
            PathBuf::from(std::env::var_os("HOME").context("there is no home directory")?)
                .join(rest)
        }
        None => PathBuf::from(text),
    };
    ensure!(path.is_absolute(), "give a full path, or one starting ~/");
    Ok(path)
}

fn import(path: &Path) -> anyhow::Result<Theme> {
    // Opening a pipe would block, so look before opening.
    let metadata = fs::metadata(path).context("cannot find the file")?;
    ensure!(metadata.is_file(), "not a regular file");
    let mut bytes = Vec::new();
    File::open(path)
        .context("cannot open the file")?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("cannot read the file")?;
    parse(&bytes)
}

/// Writes a new file. An existing one is never replaced.
fn export(path: &Path, theme: &Theme) -> anyhow::Result<()> {
    let document = Document {
        format: FORMAT.to_owned(),
        version: VERSION,
        name: checked_name(&theme.name)?.to_owned(),
        appearance: theme.values.appearance,
        accent: theme.values.accent,
        text_weight: theme.values.text_weight,
    };
    let parent = path.parent().context("the path has no directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).context("cannot write there")?;
    file.write_all(&serde_json::to_vec_pretty(&document)?)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)
        .map_err(|error| error.error)
        .context("cannot create the file")?;
    Ok(())
}

fn swatches(look: Look, values: Values, scheme: ColorScheme) -> impl View {
    let colors = palette(Look {
        scheme,
        accent: values.accent.map(|a| (a, a.takes_dark_text())),
        weight: values.text_weight,
        ..look
    });
    let swatch = |color: Color| vstack(()).size(18.0).rounded(3.0).bg(color);
    row((
        swatch(colors.window),
        swatch(colors.surface),
        swatch(colors.text),
        swatch(colors.accent),
        swatch(colors.on_accent),
        swatch(colors.own),
    ))
}

/// Wears `values`, remembering what they replaced, and says what happened.
fn apply(cx: &mut Cx, settings: &Settings, name: &str, values: Values) -> String {
    let before = settings.current(cx, Values::of);
    if before == values {
        return format!("{name} is already in use");
    }
    settings.change(cx, |p| values.write(p));
    settings.undo.set(
        cx,
        Some(Undo {
            before,
            after: values,
        }),
    );
    format!("Applied {name}")
}

/// The values "Apply template" will use, drawn from the held [`Theme`] rather
/// than the file, which may have changed since it was read.
fn preview(
    settings: &Settings,
    staged: Signal<Option<Theme>>,
    notice: Signal<String>,
    theme: Theme,
) -> impl View + use<> {
    let look = settings.look;
    let settings = settings.clone();
    component(move |cx| {
        let current = look.with_untracked(cx, |look| *look);
        let values = theme.values;
        let schemes: &[(&str, ColorScheme)] = match values.appearance {
            Appearance::System => &[("Light", ColorScheme::Light), ("Dark", ColorScheme::Dark)],
            Appearance::Light => &[("Light", ColorScheme::Light)],
            Appearance::Dark => &[("Dark", ColorScheme::Dark)],
        };
        let colors = schemes
            .iter()
            .map(|&(title, scheme)| {
                vstack((heading(look, title), swatches(current, values, scheme))).gap(2.0)
            })
            .collect::<Vec<_>>();
        let accent = values.accent.map_or("Default".to_owned(), String::from);
        let summary = format!(
            "Theme: {:?}\nAccent: {accent}\nText weight: {:?}",
            values.appearance, values.text_weight
        );
        let name = theme.name.clone();
        let apply = move |cx: &mut Cx| {
            let message = apply(cx, &settings, &name, values);
            notice.set(cx, message);
            staged.set(cx, None);
        };
        vstack((
            text(format!("Preview of {}", theme.name)),
            vstack(colors).gap(4.0),
            text(summary).text_size(11.0),
            row((
                accented(button("Apply template"), look).on_click(move |cx, _| apply(cx)),
                button("Cancel preview")
                    .bg(tone(look, |p| p.raised))
                    .on_click(move |cx, _| staged.set(cx, None)),
            )),
        ))
        .items_stretch()
        .gap(4.0)
    })
}

/// The template controls of the appearance panel.
pub(super) fn section(settings: &Settings) -> impl View + use<> {
    let settings = settings.clone();
    component(move |cx| {
        let look = settings.look;
        let path = cx.signal(String::new());
        let name = cx.signal(String::new());
        let staged: Signal<Option<Theme>> = cx.signal(None);
        let notice = cx.signal(String::new());
        // A preview belongs to the path it was read from.
        cx.effect(move |runtime| {
            path.with(runtime, |_| ());
            crate::ui::set(runtime, staged, None);
        });

        let read = move |cx: &mut Cx| {
            let result = path.with_untracked(cx, |text| resolve(text).and_then(|p| import(&p)));
            let (theme, message) = match result {
                Ok(theme) => (Some(theme), String::new()),
                Err(error) => (None, format!("Not imported: {error:#}")),
            };
            staged.set(cx, theme);
            notice.set(cx, message);
        };
        let write = {
            let settings = settings.clone();
            move |cx: &mut Cx| {
                let theme = Theme {
                    name: name.with_untracked(cx, |name| match name.trim() {
                        "" => DEFAULT_NAME.to_owned(),
                        name => name.to_owned(),
                    }),
                    values: settings.current(cx, Values::of),
                };
                let result = path
                    .with_untracked(cx, |text| resolve(text))
                    .and_then(|path| export(&path, &theme));
                let message = match result {
                    Ok(()) => format!("Exported {}", theme.name),
                    Err(error) => format!("Not exported: {error:#}"),
                };
                notice.set(cx, message);
            }
        };
        let undo = {
            let settings = settings.clone();
            move |cx: &mut Cx| {
                if let Some(Undo { before, .. }) = settings.undo.with_untracked(cx, |u| *u) {
                    settings.change(cx, |p| before.write(p));
                    settings.undo.set(cx, None);
                    notice.set(cx, "Template undone".to_owned());
                }
            }
        };
        // Offered only while nothing else has changed the theme since.
        let undoable = {
            let settings = settings.clone();
            move |rt: &mut Runtime| {
                let applied = settings.undo.get(rt).map(|undo| undo.after);
                applied == Some(settings.watched(rt, Values::of))
            }
        };

        let library = library::section(&settings, name, notice);
        let shown = keyed(
            move |rt| staged.get(rt),
            move |_, theme| match theme {
                Some(theme) => preview(&settings, staged, notice, theme).boxed(),
                None => vstack(()).display_none().boxed(),
            },
        );
        vstack((
            heading(look, "Theme templates"),
            text_field(path, "~/theme.json")
                .label("Theme file path")
                .min_w(0.0),
            text_field(name, DEFAULT_NAME)
                .label("Theme name")
                .min_w(0.0),
            row((
                button("Preview import")
                    .flex_1()
                    .bg(tone(look, |p| p.raised))
                    .on_click(move |cx, _| read(cx)),
                button("Export theme")
                    .flex_1()
                    .bg(tone(look, |p| p.raised))
                    .on_click(move |cx, _| write(cx)),
            )),
            shown,
            button("Undo template")
                .bg(tone(look, |p| p.raised))
                .disabled(bind(move |rt| !undoable(rt)))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| undo(cx)),
            text(bind(move |rt| notice.get(rt)))
                .text_size(11.0)
                .text_color(tone(look, |p| p.muted)),
            library,
        ))
        .items_stretch()
        .gap(4.0)
    })
}

#[cfg(test)]
mod tests {
    use anyhow::bail;
    use crownui::ext::Ui;
    use semantics::{Role, SemanticId, UiAction};
    use view::{TaskExecutor, TaskFuture, TaskId};

    use super::*;
    use crate::ui::{Store, root_with_preferences};

    const VALID: &str = r##"{"format":"rexcode-theme","version":1,"name":"Dusk",
        "appearance":"dark","accent":"#123456","text_weight":"heavier"}"##;

    fn dusk() -> Theme {
        Theme {
            name: "Dusk".to_owned(),
            values: Values {
                appearance: Appearance::Dark,
                accent: Accent::parse("#123456"),
                text_weight: TextWeight::Heavier,
            },
        }
    }

    #[test]
    fn only_bounded_well_formed_themes_are_read() -> anyhow::Result<()> {
        assert_eq!(parse(VALID.as_bytes())?, dusk());
        for bad in [
            VALID.replace("rexcode-theme", "other"),
            VALID.replace("\"version\":1", "\"version\":2"),
            VALID.replace("\"version\":1", "\"version\":1,\"script\":\"x\""),
            VALID.replace("#123456", "url(x)"),
            VALID.replace("Dusk", " "),
            VALID.replace("Dusk", &"a".repeat(MAX_NAME_CHARS + 1)),
            VALID.replace("Dusk", "a\\u202eb"),
            format!("{VALID}{}", " ".repeat(MAX_BYTES)),
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn export_round_trips_and_never_replaces_a_file() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("dusk.json");
        export(&path, &dusk())?;
        assert_eq!(import(&path)?, dusk());
        let mut other = dusk();
        other.name = "Other".to_owned();
        assert!(export(&path, &other).is_err());
        assert_eq!(import(&path)?, dusk());
        assert!(import(directory.path()).is_err());
        assert!(resolve("relative.json").is_err());
        Ok(())
    }

    struct Idle;

    impl TaskExecutor for Idle {
        fn spawn(&mut self, _id: TaskId, _future: TaskFuture) {}
        fn cancel(&mut self, _id: TaskId) {}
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

    #[test]
    fn the_previewed_values_are_applied_and_can_be_undone() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("dusk.json");
        fs::write(&file, VALID)?;
        let state = directory.path().join("appearance.json");
        let start = Preferences {
            hide_emails: true,
            ..Preferences::default()
        };
        Store::at(&state).save(&start)?;

        let mut ui = Ui::new(root_with_preferences(|| bail!("unused"), Store::at(&state)));
        ui.set_task_executor(Box::new(Idle));
        ui.set_viewport(Size::new(1100.0, 760.0));
        click(&mut ui, "Appearance")?;
        let field = find(&mut ui, Role::TextField, "Theme file path")?;
        let text = file.display().to_string();
        ui.perform(field, &UiAction::TypeText { text })?;
        click(&mut ui, "Preview import")?;
        assert_eq!(Store::at(&state).load()?, start);

        // Changing the file after the preview changes nothing.
        fs::write(&file, VALID.replace("#123456", "#654321"))?;
        click(&mut ui, "Apply template")?;
        let applied = Store::at(&state).load()?;
        assert_eq!(Values::of(&applied), dusk().values);
        assert!(applied.hide_emails);

        click(&mut ui, "Undo template")?;
        assert_eq!(Store::at(&state).load()?, start);
        Ok(())
    }
}
