//! Local projects: named folders kept on this desktop, one of which the Files
//! view reads.
//!
//! The list is a file beside the chat list. Nothing here touches the folders
//! themselves, the working directory, builds or the daemon.

mod color;
mod controls;
mod reveal;

use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use crownui::ext::NodeId;
use crownui::prelude::*;
use rexcode_workspace::Workspace;
use serde::{Deserialize, Serialize};

pub use self::color::Hue;
use self::controls::Panel;
use super::markdown::mounted;
use super::theme::typography::sized;
use super::theme::{Look, tone};
use super::{App, accented, set};
use crate::Controller;
use crate::index::Index;

const EXTENSION: &str = "projects";
const MAX_PROJECTS: usize = 64;
const MAX_NAME: usize = 64;
/// Enough for one emoji, including the joined ones.
const MAX_ICON: usize = 8;
const ICONS: [&str; 6] = ["📁", "🚀", "🦀", "🌐", "🔧", "📚"];
const AFFECTS: &str = "The open project is what Files, Git changes, GitHub, @ file mentions and \
    file links in chats read. It does not change the terminal, agents, the daemon, builds or \
    the working directory. The default project opens when Rexcode starts.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: u64,
    pub name: String,
    pub root: PathBuf,
    /// Empty for the default: the first letter of the name.
    #[serde(default)]
    pub icon: String,
    /// `None` for the default: a color that follows from the folder.
    #[serde(
        default,
        deserialize_with = "color::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub color: Option<Hue>,
}

impl Project {
    pub fn hue(&self) -> Hue {
        self.color.unwrap_or_else(|| Hue::for_root(&self.root))
    }

    /// Whether a search for `query` finds this project, by name or folder.
    pub fn matches(&self, query: &str) -> bool {
        self.haystack().contains(&query.trim().to_lowercase())
    }

    /// What a search looks through. The separator cannot be typed.
    fn haystack(&self) -> String {
        format!("{}\n{}", self.name, self.root.display()).to_lowercase()
    }

    pub fn shown_icon(&self) -> String {
        if self.icon.is_empty() {
            self.name
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect()
        } else {
            self.icon.clone()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Registry {
    pub projects: Vec<Project>,
    /// The project opened at startup.
    pub default: Option<u64>,
    /// The last ID given out, so that none is used twice.
    last: u64,
}

impl Registry {
    pub fn get(&self, id: u64) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn default_project(&self) -> Option<&Project> {
        self.default.and_then(|id| self.get(id))
    }

    fn get_mut(&mut self, id: u64) -> anyhow::Result<&mut Project> {
        self.projects
            .iter_mut()
            .find(|project| project.id == id)
            .context("That project is no longer in the list.")
    }

    /// Adds the folder at `path`. An empty name takes the folder's. A folder
    /// that is a project already is left as it is, and `false` returned.
    pub fn add(&mut self, path: &str, name: &str) -> anyhow::Result<(u64, bool)> {
        let root = check_root(&expand_home(path.trim()))?;
        if let Some(known) = self.projects.iter().find(|project| project.root == root) {
            return Ok((known.id, false));
        }
        ensure!(
            self.projects.len() < MAX_PROJECTS,
            "No more than {MAX_PROJECTS} projects can be kept."
        );
        let name = if name.trim().is_empty() {
            let folder = root
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Project");
            folder
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NAME)
                .collect()
        } else {
            check_name(name)?
        };
        self.last += 1;
        self.projects.push(Project {
            id: self.last,
            name,
            root,
            icon: String::new(),
            color: None,
        });
        Ok((self.last, true))
    }

    pub fn rename(&mut self, id: u64, name: &str) -> anyhow::Result<()> {
        let name = check_name(name)?;
        self.get_mut(id)?.name = name;
        Ok(())
    }

    /// `None` returns to the default color.
    pub fn set_color(&mut self, id: u64, color: Option<Hue>) -> anyhow::Result<()> {
        self.get_mut(id)?.color = color;
        Ok(())
    }

    /// Renames a project and sets its icon. An empty icon is the default one.
    pub fn edit(&mut self, id: u64, name: &str, icon: &str) -> anyhow::Result<()> {
        let name = check_name(name)?;
        let icon = icon.trim();
        ensure!(
            icon.chars().count() <= MAX_ICON && !icon.chars().any(char::is_control),
            "An icon is a single emoji or a few characters."
        );
        let project = self.get_mut(id)?;
        project.name = name;
        icon.clone_into(&mut project.icon);
        Ok(())
    }

    /// Forgets a project. Its folder is not touched.
    pub fn remove(&mut self, id: u64) {
        self.projects.retain(|project| project.id != id);
        self.default.take_if(|default| *default == id);
    }

    pub fn set_default(&mut self, id: Option<u64>) -> anyhow::Result<()> {
        if let Some(id) = id {
            check_root(&self.get_mut(id)?.root)?;
        }
        self.default = id;
        Ok(())
    }
}

fn check_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    ensure!(!name.is_empty(), "Give it a name.");
    ensure!(
        name.chars().count() <= MAX_NAME && !name.chars().any(char::is_control),
        "A name is at most {MAX_NAME} characters on one line."
    );
    Ok(name.to_owned())
}

fn expand_home(path: &str) -> PathBuf {
    let rest = match path {
        "~" => Some(""),
        _ => path.strip_prefix("~/"),
    };
    match (rest, std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// The canonical form of a folder that the Files view can open. Relative paths
/// are refused, as they would depend on where Rexcode was started.
pub(crate) fn check_root(path: &Path) -> anyhow::Result<PathBuf> {
    ensure!(
        path.is_absolute(),
        "Enter a full folder path, starting with / or ~/."
    );
    let shown = path.display();
    let root = path
        .canonicalize()
        .with_context(|| format!("No folder at {shown}"))?;
    std::fs::read_dir(&root).with_context(|| format!("Cannot read the folder {shown}"))?;
    Workspace::open(&root).with_context(|| format!("Cannot open the folder {shown}"))?;
    ensure!(root.to_str().is_some(), "The folder path is not UTF-8.");
    Ok(root)
}

pub(crate) fn load(index: &Index) -> anyhow::Result<Registry> {
    index
        .load_sidecar(EXTENSION)
        .context("cannot load the project list")
}

/// Applies `edit` to the list as it is on disk now, so that another window's
/// changes survive. A failed edit changes nothing, nor is a damaged file
/// replaced.
pub(crate) fn persist<T>(
    index: &Index,
    edit: impl FnOnce(&mut Registry) -> anyhow::Result<T>,
) -> anyhow::Result<(Registry, T)> {
    let mut outcome = None;
    index
        .update_sidecar::<Registry>(EXTENSION, |registry| {
            let mut next = registry.clone();
            outcome = Some(edit(&mut next).map(|value| {
                registry.clone_from(&next);
                (next, value)
            }));
        })
        .context("cannot save the project list")?;
    outcome.context("cannot save the project list")?
}

/// What a row draws.
#[derive(Clone, PartialEq, Eq)]
struct Item {
    id: u64,
    name: String,
    icon: String,
    root: PathBuf,
    open: bool,
    default: bool,
    hue: Hue,
    haystack: String,
}

#[derive(Clone, Copy)]
pub(super) struct Projects {
    look: Signal<Look>,
    /// Whether the list covers the files.
    pub(super) shown: Signal<bool>,
    /// Changes with the open project, so that its views are built anew.
    pub(super) generation: Signal<u64>,
    items: Signal<Vec<Item>>,
    message: Signal<String>,
    editing: Signal<Option<u64>>,
    folder: Signal<String>,
    name: Signal<String>,
    icon: Signal<String>,
    color: Signal<Option<Hue>>,
}

impl Projects {
    pub(super) fn new(cx: &mut Cx, app: &App) -> Self {
        let projects = Self {
            look: app.ui.scheme,
            shown: cx.signal(false),
            generation: cx.signal(0),
            items: cx.signal(Vec::new()),
            message: cx.signal(String::new()),
            editing: cx.signal(None),
            folder: cx.signal(String::new()),
            name: cx.signal(String::new()),
            icon: cx.signal(String::new()),
            color: cx.signal(None),
        };
        if let Some(controller) = app.controller.borrow().as_ref() {
            projects.items.set(cx, items(controller));
        }
        projects
    }

    fn refresh(self, cx: &mut Cx, app: &App) {
        let found = app.controller.borrow().as_ref().map(items);
        if let Some(found) = found {
            set(cx, self.items, found);
        }
    }

    /// Changes the list and says why if it cannot. Returns whether it did.
    fn change(
        self,
        cx: &mut Cx,
        app: &App,
        edit: impl FnOnce(&mut Registry) -> anyhow::Result<()>,
    ) -> bool {
        let result = app
            .controller
            .borrow_mut()
            .as_mut()
            .map(|controller| controller.change_projects(edit));
        let changed = self.report(cx, result).is_some();
        self.refresh(cx, app);
        changed
    }

    fn report<T>(self, cx: &mut Cx, result: Option<anyhow::Result<T>>) -> Option<T> {
        match result? {
            Ok(value) => {
                self.message.set(cx, String::new());
                Some(value)
            }
            Err(error) => {
                self.message.set(cx, format!("{error:#}"));
                None
            }
        }
    }

    fn switch(self, cx: &mut Cx, app: &App, id: u64) {
        let result =
            app.controller
                .borrow_mut()
                .as_mut()
                .map(|controller| -> anyhow::Result<bool> {
                    let project = controller.projects().get(id);
                    let root = project.context("That project is no longer in the list.")?;
                    let root = root.root.clone();
                    controller.switch_project(&root)
                });
        let Some(switched) = self.report(cx, result) else {
            return;
        };
        self.shown.set(cx, false);
        if switched {
            // The new project's versions may match the old ones.
            app.ui.files_version.set(cx, u64::MAX);
            app.ui.file_text_version.set(cx, u64::MAX);
            app.publish(cx);
            self.refresh(cx, app);
            self.generation.update(cx, |g| *g = g.wrapping_add(1));
        }
    }

    fn clear_form(self, cx: &mut Cx) {
        self.editing.set(cx, None);
        for field in [self.folder, self.name, self.icon] {
            field.set(cx, String::new());
        }
        self.color.set(cx, None);
    }

    fn submit(self, cx: &mut Cx, app: &App) {
        let editing = self.editing.with_untracked(cx, |id| *id);
        let [folder, name, icon] = [self.folder, self.name, self.icon].map(|field| field.get(cx));
        let color = self.color.with_untracked(cx, |color| *color);
        let saved = self.change(cx, app, |registry| {
            if let Some(id) = editing {
                registry.edit(id, &name, &icon)?;
                return registry.set_color(id, color);
            }
            let (id, added) = registry.add(&folder, &name)?;
            ensure!(added, "That folder is a project already.");
            let name = registry
                .get(id)
                .map_or_else(String::new, |p| p.name.clone());
            registry.edit(id, &name, &icon)?;
            registry.set_color(id, color)
        });
        if saved {
            self.clear_form(cx);
        }
    }

    /// The button that shows the list, and which project is open.
    pub(super) fn header(self) -> impl View {
        hstack((
            button(bind(move |rt| {
                if self.shown.get(rt) {
                    "Close Projects".to_owned()
                } else {
                    "Projects".to_owned()
                }
            }))
            .bg(tone(self.look, |p| p.raised))
            .on_click(move |cx, _| self.shown.update(cx, |s| *s = !*s)),
            text(bind(move |rt| {
                self.items.with(rt, |items| {
                    items.iter().find(|item| item.open).map_or_else(
                        || "Files project: the folder Rexcode started in".to_owned(),
                        |item| format!("Files project: {} {}", item.icon, item.name),
                    )
                })
            }))
            .text_size(sized(12.0))
            .truncate()
            .min_w(0.0),
        ))
        .items_center()
        .gap(8.0)
        .px(20.0)
        .shrink(0.0)
    }
}

fn items(controller: &Controller) -> Vec<Item> {
    let registry = controller.projects();
    let current = controller.files().root();
    let current = current
        .canonicalize()
        .unwrap_or_else(|_| current.to_owned());
    registry
        .projects
        .iter()
        .map(|project| Item {
            id: project.id,
            name: project.name.clone(),
            icon: project.shown_icon(),
            root: project.root.clone(),
            open: project.root == current,
            default: registry.default == Some(project.id),
            hue: project.hue(),
            haystack: project.haystack(),
        })
        .collect()
}

fn item_key(item: &Item) -> u64 {
    item.id
}

fn row(
    cx: &mut Cx,
    app: App,
    projects: Projects,
    panel: Panel,
    item: Signal<Item>,
) -> impl View + use<> {
    let look = projects.look;
    let id = item.with_untracked(cx, item_key);
    // The Rename button, which the keyboard returns to.
    let opener: Signal<Option<NodeId>> = cx.signal(None);
    let [open, default, edit] = [app.clone(), app.clone(), app.clone()];
    let named = move |action: &'static str| {
        bind(move |rt| item.with(rt, |i| format!("{action} project {}", i.name)))
    };
    let title = keyed(
        move |rt| panel.renaming.get(rt) == Some(id),
        move |_, renaming| {
            if renaming {
                let app = app.clone();
                return controls::name_editor(app, projects, panel, id, item, opener).boxed();
            }
            text(bind(move |rt| {
                item.with(rt, |i| {
                    let open = if i.open { " · Open" } else { "" };
                    let default = if i.default { " · Default" } else { "" };
                    format!("{}{open}{default}", i.name)
                })
            }))
            .font_semibold()
            .truncate()
            .boxed()
        },
    )
    .flex_col()
    .items_stretch();
    let rename = button("Rename")
        .label(named("Rename"))
        .bg(tone(look, |p| p.raised))
        .on_click(move |cx, _| {
            let name = item.with_untracked(cx, |i| i.name.clone());
            panel.start_rename(cx, id, name);
        });
    let chip = text(bind(move |rt| item.with(rt, |i| i.icon.clone())))
        .label(bind(move |rt| {
            item.with(rt, |i| format!("{} colour {}", i.name, i.hue.name()))
        }))
        .bg(bind(move |rt| item.with(rt, |i| rgb(i.hue.rgb()))))
        .text_color(rgb(0x10101a))
        .text_center()
        .rounded(8.0)
        .py(6.0)
        .w(36.0)
        .shrink(0.0);
    vstack(
        hstack((
            chip,
            vstack((
                title,
                text(bind(move |rt| {
                    item.with(rt, |i| i.root.display().to_string())
                }))
                .text_size(sized(12.0))
                .text_color(tone(look, |p| p.muted))
                .truncate(),
            ))
            .items_stretch()
            .gap(2.0)
            .flex_1()
            .min_w(0.0),
            button("Open")
                .label(named("Open"))
                .bg(tone(look, |p| p.raised))
                .disabled(bind(move |rt| item.with(rt, |i| i.open)))
                .on_click(move |cx, _| {
                    let id = item.with_untracked(cx, item_key);
                    projects.switch(cx, &open, id);
                }),
            button(bind(move |rt| {
                if item.with(rt, |i| i.default) {
                    "Clear default".to_owned()
                } else {
                    "Make default".to_owned()
                }
            }))
            .label(bind(move |rt| {
                item.with(rt, |i| {
                    let action = if i.default { "Clear" } else { "Make" };
                    format!("{action} default project {}", i.name)
                })
            }))
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| {
                let (id, was) = item.with_untracked(cx, |i| (i.id, i.default));
                projects.change(cx, &default, |r| r.set_default((!was).then_some(id)));
            }),
            mounted(rename, move |cx, node| opener.set(cx, Some(node))),
            button("Show folder")
                .label(bind(move |rt| {
                    item.with(rt, |i| format!("Show project {} in file manager", i.name))
                }))
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    let root = item.with_untracked(cx, |i| i.root.clone());
                    reveal::reveal(cx, &root, projects.message);
                }),
            button("Edit")
                .label(named("Edit"))
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    let id = item.with_untracked(cx, item_key);
                    let found = edit
                        .controller
                        .borrow()
                        .as_ref()
                        .and_then(|c| c.projects().get(id).cloned());
                    if let Some(project) = found {
                        projects.editing.set(cx, Some(id));
                        projects.name.set(cx, project.name);
                        projects.icon.set(cx, project.icon);
                        projects.color.set(cx, project.color);
                        projects.message.set(cx, String::new());
                    }
                }),
            button("Remove")
                .label(named("Remove"))
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| panel.ask_remove(cx, id)),
        ))
        .items_center()
        .gap(8.0),
    )
    .items_stretch()
    .pb(8.0)
}

fn form(app: App, projects: Projects) -> impl View {
    let look = projects.look;
    let editing = move |rt: &mut Runtime| projects.editing.get(rt).is_some();
    let field = |value: Signal<String>, placeholder: &'static str, label: &'static str| {
        let app = app.clone();
        text_field(value, placeholder)
            .label(label)
            .w_full()
            .on_submit(move |cx, _| projects.submit(cx, &app))
    };
    let preset = |label: &'static str, icon: &'static str| {
        button(label)
            .label(if icon.is_empty() {
                "Use the default icon".to_owned()
            } else {
                format!("Use icon {icon}")
            })
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| projects.icon.set(cx, icon.to_owned()))
    };
    let save = app.clone();
    let swatches = std::iter::once(None)
        .chain(Hue::ALL.map(Some))
        .map(|hue| swatch(projects, hue))
        .collect::<Vec<_>>();
    vstack((
        text(bind(move |rt| {
            if editing(rt) {
                "Edit project".to_owned()
            } else {
                "Add a project".to_owned()
            }
        }))
        .font_semibold(),
        field(
            projects.folder,
            "Folder, such as ~/code/app",
            "Project folder",
        )
        .hidden(bind(editing)),
        field(
            projects.name,
            "Name (the folder's if empty)",
            "Project name",
        ),
        field(
            projects.icon,
            "Icon (first letter if empty)",
            "Project icon",
        ),
        hstack((
            preset("Default", ""),
            preset(ICONS[0], ICONS[0]),
            preset(ICONS[1], ICONS[1]),
            preset(ICONS[2], ICONS[2]),
            preset(ICONS[3], ICONS[3]),
            preset(ICONS[4], ICONS[4]),
            preset(ICONS[5], ICONS[5]),
        ))
        .gap(4.0),
        hstack(swatches).grid().grid_cols(7).gap(4.0),
        hstack((
            accented(
                button(bind(move |rt| {
                    if editing(rt) {
                        "Save project".to_owned()
                    } else {
                        "Add project".to_owned()
                    }
                })),
                look,
            )
            .on_click(move |cx, _| projects.submit(cx, &save)),
            button("Cancel edit")
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    projects.clear_form(cx);
                    projects.message.set(cx, String::new());
                })
                .hidden(bind(move |rt| !editing(rt))),
        ))
        .gap(8.0),
    ))
    .items_stretch()
    .gap(8.0)
}

/// A choice of color in the form. `None` is the default one.
fn swatch(projects: Projects, hue: Option<Hue>) -> impl View {
    let name = hue.map_or("default", Hue::name);
    let chosen = move |rt: &mut Runtime| projects.color.get(rt) == hue;
    let swatch = button(bind(move |rt| {
        let tick = if chosen(rt) { "✓ " } else { "" };
        format!("{tick}{name}")
    }))
    .label(bind(move |rt| {
        let selected = if chosen(rt) { ", selected" } else { "" };
        format!("Use colour {name}{selected}")
    }))
    .text_size(sized(12.0))
    .on_click(move |cx, _| projects.color.set(cx, hue));
    match hue {
        Some(hue) => swatch.bg(rgb(hue.rgb())).text_color(rgb(0x10101a)),
        None => swatch.bg(tone(projects.look, |p| p.raised)),
    }
}

/// The search, the list and its form.
pub(super) fn panel(app: App, projects: Projects) -> impl View {
    component(move |cx| {
        let look = projects.look;
        let panel = Panel::new(cx, projects);
        let rows = app.clone();
        let nothing = move |rt: &mut Runtime| panel.visible.with(rt, Vec::is_empty);
        let list = scroll_view(
            vstack((
                text(AFFECTS).text_color(tone(look, |p| p.muted)),
                text_field(panel.query, "Find a project by name or folder")
                    .label("Find a project")
                    .w_full(),
                text(bind(move |rt| projects.message.get(rt)))
                    .text_color(tone(look, |p| p.on_warning))
                    .bg(tone(look, |p| p.warning))
                    .hidden(bind(move |rt| projects.message.with(rt, String::is_empty))),
                text(bind(move |rt| {
                    if projects.items.with(rt, Vec::is_empty) {
                        "No projects yet.".to_owned()
                    } else {
                        panel
                            .query
                            .with(rt, |q| format!("No projects match “{}”.", q.trim()))
                    }
                }))
                .hidden(bind(move |rt| !nothing(rt))),
                for_each(panel.visible, item_key, move |cx, item| {
                    row(cx, rows.clone(), projects, panel, item)
                })
                .flex_col()
                .items_stretch(),
                form(app.clone(), projects),
            ))
            .items_stretch()
            .gap(12.0)
            .px(20.0)
            .pb(16.0),
        )
        .flex_1()
        .min_h(0.0);
        vstack((list, controls::confirm_removal(app, projects, panel)))
            .items_stretch()
            .flex_1()
            .min_h(0.0)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use anyhow::bail;
    use rexcode_protocol::{Request, Response};

    use super::*;
    use crate::worker::Transport;

    struct Offline;

    impl Transport for Offline {
        fn send(&self, _request: &Request) -> anyhow::Result<Response> {
            bail!("daemon offline")
        }
    }

    fn controller(state: &Path) -> anyhow::Result<Controller> {
        Controller::new(Offline, Index::new(state.join("list.json")), None)
    }

    fn text(path: &Path) -> anyhow::Result<&str> {
        path.to_str().context("not UTF-8")
    }

    #[test]
    fn adds_each_folder_once_and_checks_edits() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let path = text(folder.path())?;
        let mut registry = Registry::default();
        let (id, added) = registry.add(path, "  Aurora ")?;
        assert!(added);
        assert_eq!(registry.add(&format!("{path}/."), "Other")?, (id, false));
        assert!(registry.add("relative", "").is_err());
        assert!(registry.add(&format!("{path}/gone"), "").is_err());
        assert!(registry.edit(id, "   ", "").is_err());
        assert!(registry.edit(id, "Name", "much too long").is_err());
        let shown = |r: &Registry| r.get(id).map(Project::shown_icon);
        assert_eq!(shown(&registry).as_deref(), Some("A"));
        registry.edit(id, "Borealis", "🚀")?;
        assert_eq!(shown(&registry).as_deref(), Some("🚀"));
        registry.set_default(Some(id))?;
        registry.remove(id);
        assert_eq!(
            registry,
            Registry {
                last: id,
                ..Registry::default()
            }
        );
        assert!(folder.path().is_dir());
        Ok(())
    }

    #[test]
    fn keeps_the_list_and_opens_the_default_at_startup() -> anyhow::Result<()> {
        let state = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let mut first = controller(state.path())?;
        let path = text(project.path())?;
        first.change_projects(|r| -> anyhow::Result<()> {
            let (id, _) = r.add(path, "")?;
            r.set_default(Some(id))
        })?;
        // A failed change leaves the list as it was.
        let kept = first.projects().clone();
        assert!(first.change_projects(|r| r.add("nowhere", "")).is_err());
        assert_eq!(first.projects(), &kept);
        drop(first);

        let second = controller(state.path())?;
        assert_eq!(second.projects(), &kept);
        assert_eq!(second.files().root(), project.path().canonicalize()?);
        drop(second);

        fs::remove_dir(project.path())?;
        let third = controller(state.path())?;
        assert_eq!(third.files().root(), Path::new("."));
        assert!(third.error().is_some_and(|e| e.contains("Default project")));
        Ok(())
    }

    #[test]
    fn switching_keeps_unsaved_edits_and_the_project_if_invalid() -> anyhow::Result<()> {
        let state = tempfile::tempdir()?;
        let one = tempfile::tempdir()?;
        let two = tempfile::tempdir()?;
        fs::write(one.path().join("a"), "saved")?;
        let mut controller = controller(state.path())?.with_project(one.path());
        controller.show(crate::model::Screen::Files);
        controller.files_mut().select("a");
        let deadline = Instant::now() + Duration::from_secs(5);
        while controller.files().path() != Some("a") {
            ensure!(Instant::now() < deadline, "the file never opened");
            std::thread::sleep(Duration::from_millis(2));
            controller.tick();
        }

        controller.files_mut().set_autosave(false);
        controller.files_mut().edit("mine".into());
        assert!(controller.switch_project(two.path()).is_err());
        assert_eq!(controller.files().text(), "mine");
        assert_eq!(controller.files().root(), one.path());
        // Opening the project already open loses nothing.
        assert!(!controller.switch_project(one.path())?);

        controller.files_mut().edit("saved".into());
        assert!(controller.switch_project(&two.path().join("gone")).is_err());
        assert_eq!(controller.files().path(), Some("a"));
        controller.files_mut().set_hide_dotfiles(true);
        assert!(controller.switch_project(two.path())?);
        assert_eq!(controller.files().root(), two.path().canonicalize()?);
        assert_eq!(controller.files().path(), None);
        assert!(controller.files().hide_dotfiles());
        Ok(())
    }
}
